# Architecture

Alain is three workspace crates plus four cdiff crates from crates.io. The
boundaries are deliberate: the core has no I/O, the engine has no UI, the binary
has no ranking logic.

```text
crates/alain-core     model, protocol types, token estimation, pure helpers
crates/alain-engine   git, index, parsing, ranking, coverage, semantic history, cdiff bridge
crates/alain          CLI, human rendering, MCP stdio server
sd-core/sd-lang/sd-git/sd-engine  cdiff semantic crates from crates.io (MIT)
```

## Index

`.alain/index.bin` is a bincode snapshot of `Index`:

- **files**: path, language, role (source/test/docs/config/migration/generated),
  parse state, size, line count, blake3 hash, imports, parser warnings, source
  text and mtime;
- **symbols**: file id, stable `uid`, name, qualified name, kind, range,
  signature, public flag;
- **refs**: file id, name id, line, column and kind (code/comment/string/doc);
- **names**: the sorted global declaration-name table referenced by `refs`;
- **skipped**: a bounded-example coverage ledger with a machine-readable
  `SkipKind` (generated, unsupported, binary, too large, symlink, excluded,
  unreadable, missing);
- **build metadata**: root, HEAD, build time and index version.

Source text is stored so a warm process can slice declarations without touching
disk. Derived maps are rebuilt after deserialize and never serialized:
`file_by_path`, `symbols_by_file`, `symbols_by_name`, `symbols_by_exact`,
`refs_by_name`, `refs_by_file`, `name_by_id`, `id_by_name`.

### Cold build

1. `git ls-files -z --cached --others --exclude-standard` enumerates tracked
   and untracked, non-ignored files. Results are sorted.
2. Files are filtered (include/exclude globs, generated paths, extension,
   symlink, size) and read in parallel.
3. cdiff's language adapter parses each file into declarations; parse quality,
   imports and warnings are retained.
4. Every declaration name is collected and sorted into the name table.
5. Each file is scanned once for identifier occurrences, filtered against the
   global name table and classified as code/comment/string/doc. Documents have
   no syntax and use the doc kind.
6. Files, symbols, refs and skipped files are ordered deterministically, then
   persisted atomically.

The indexer is parallel over files. The 1,042,003-line synthetic corpus cold
indexes in ~1.1 s on an M1 Pro.

### Incremental refresh

`alain watch` uses filesystem notifications with a debounce. Changed and new
files are reparsed; unchanged parsed files are reused from their mtime/size and
stored symbols. Removed files drop out. The name table and references are then
rebuilt across the current files, because a declaration change can alter
references in any file. Config changes (`.alain.toml`) force a full build.

The MCP server checks the index file's mtime before a query and reloads an index
written by a watcher. The `.alain/` cache is always excluded via
`.git/info/exclude`, so the engine's own files never become a working-tree
change.

## Git and revisions

- `rev-parse` resolves commits and the index's HEAD.
- `rev-list --reverse --since/--until HEAD` resolves a date window; the first
  selected commit's parent (or the empty tree for a root) and the last selected
  commit become the diff ends.
- `refs/pull/N/head` / `refs/remotes/origin/pr/N` resolve local PR refs. Alain
  never fetches.
- Single commits diff against their first parent.
- Branches and PRs diff against their merge base with `--base`, defaulting to
  `origin/HEAD`, `main`, `master` or `trunk`.

`git diff` never runs in an Alain-authored snapshot. Diff parsing and semantic
change detection are delegated to cdiff; cdiff handles `WORKTREE`, `INDEX`,
rename detection and the semantic matcher. The engine adds only compact
summaries and the context-facing `ChangedSummary`.

## References

References are **lexical identifier occurrences** filtered to names declared in
the repository. The scanner is syntax-aware enough to separate comments, string
literals and code; it is not a resolver. Therefore:

- references with the same spelling in different modules are merged;
- a definition site is marked by a `(file, line, name)` match;
- comments/strings/docs are reported with separate counts and lower weight;
- "no reference" means no indexed declaration name matched, not "this symbol is
  unused";
- Markdown/document mentions are indexed as `doc`, not as code calls.

Every refs/context response includes `reference_semantics:
"lexical-identifier-index/v1"` and notes saying this explicitly.

## Evidence strength

The protocol keeps four levels separate: `confirmed` (direct parser, git, GitHub
or CODEOWNERS record), `lexical` (name occurrence without scope/type
resolution), `inferred` (heuristic such as a PR number from a commit subject) and
`unknown` (not covered or not resolvable). Relationship-bearing responses carry
an `evidence` summary and legend; fields and context reasons carry individual
strengths. `unknown` is backed by the coverage ledger, not guessed.

Evidence is not the ranking score. `score`, ordering and counts express
relevance; evidence labels express how a relation is known. The two dimensions
are never merged, so relevance can evolve without changing protocol reliability.

## Semantic history

`alain when` extends the optional history index with a local incremental cache
at `.alain/semantics.json`. It stores bounded per-commit deltas (changed
declarations, fields and conditions) produced by cdiff, keyed by commit id. The
history index keeps a compact directory, addressable path records and separate
commit metadata/file-change records, so a path query reads only the candidate
metadata, path and PR records it needs instead of decoding the whole index. A
path query computes only missing commits touching
that file, its rename aliases and a bounded set of cross-file move sources.
Condition identity follows cdiff control ids; field/declaration identity follows
path and qualified name. The
query merges matching chains into an introduction plus later events, attaches
commit/PR/ownership evidence and reports ambiguous identities, skipped merge
commits, unavailable commits and unsupported condition languages explicitly.
The cache is not a complete graph per commit and is never fetched from the
network.

## Ranking and packing

Given an index, task, optional revision and optional diff:

1. Resolve the revision (or use the task/diff only).
2. If a git revision is present, run cdiff and project semantic changes into
   candidate declarations. cdiff's additive condition deltas are projected into
   the changed summary too; they are not declarations and do not become context
   items in this revision. If a raw diff is present, parse hunks and label the
   evidence as lexical.
3. Add changed declarations (score 1000), raw-diff overlaps (900), changed
   files without declarations (700), and consumer/test candidates. Changed
   consumers score 320; their test-file declarations score 600.
4. Add task matches. Source declarations are preferred over test declarations
   for primary task matching (tests are down-weighted and used as a fallback
   only when too few source matches exist). The top task matches get a lower
   band of their own consumers/tests.
5. Sort by score, path, line and stable id. No hash iteration order reaches
   output.
6. For each candidate, make a line-bounded snippet, estimate
   `header + text + fixed metadata` tokens, trim from the end if necessary, and
   include it only if it fits. Over-capacity items go to `omitted` with
   `max_items` or `budget`.
7. Compute exact item/file/test counts and the coverage ledger.

### Token budget

`ContextRequest.budget` is an estimate ceiling, not a tokenizer call. An item's
`tokens` is the sum of its header/reason/signature estimate and its snippet
estimate, with a small fixed metadata overhead. The response envelope is not
counted. Snippets are line-oriented; an item may be truncated from the end to
fit. The protocol deliberately exposes this as an estimate so callers do not
mistake it for a model-specific tokenizer.

### Determinism

Responses contain no timestamps or build timings. For a fixed index, task,
revision, diff, include_tests setting and budget, the JSON is byte-for-byte
reproducible. The index itself is reproducible apart from `built_unix_ms`,
`build_ms` and source mtime, which are metadata.

## Concurrency and shards

- **Index build:** files are independent work items. Reading, tree-sitter
  parsing and reference scanning run in Rayon thread pools; results are sorted
  by file id, so thread scheduling cannot change the index. The global name
  table is built between the parse pass and the reference pass.
- **Task matching:** declarations are cut into 1,024-symbol shards. Each shard
  emits only its local top-K source and fallback test matches; the union is
  sorted globally. The local top-K property makes the merge exact.
- **History search:** commits and PRs are processed in 1,024-item shards with
  local top-K and match counts, then merged deterministically.
- **History reading:** `git rev-list --date-order` materializes the commit ids.
  Histories of 4,096+ commits are split into 1,000-commit chunks read by
  parallel `git log --no-walk=unsorted --stdin` workers. Chunk order is
  preserved, then reversed to oldest-first. Smaller histories use one streaming
  `git log` reader.
- **Local PR inference:** without `--fetch-prs`, merge messages
  (`Merge pull request #N from ...`) and squash suffixes (`(#N)`) are parsed
  after commit reading to infer PR number, title, merged state and available
  refs/commits. Source counts are kept separate from GitHub-confirmed PRs.
- **Threads:** `--threads N` sets a global Rayon pool before any query work.
  The default is the available thread count. Exact declaration search remains a
  hash-map lookup and is not sharded.
- **Persistence:** the current-tree and history indexes are each one local
  bincode file. Sharding is computational, not distributed across machines or
  files.
- **MCP:** the stdio request loop is sequential, while each request's parsing,
  ranking and sharded query work uses the same worker pool. A request is never
  allowed to observe a half-updated current-tree index.

## Progress and streaming

- `alain index` and `alain history index` send numbered steps, counts and live
  ETA to **stderr**; stdout remains the normal text/JSON/TOON output. Use
  `--no-progress` to suppress the step stream.
- Tree workers report file parsing and reference scanning progress. The history
  worker reports git refs, optional GitHub PR discovery, commit count, commit
  parsing and the final inferred PR count.
- History always uses the `git rev-list` id list, so large histories can be read
  in parallel chunks and the index order is restored by reversing the newest-
  first list. Progress adds commit-count and chunk/commit events; it does not
  change the selected commits.
- ETA is derived at each sample from the observed rate. File and reference
  phases use a smoothed recent rate; the commit phase uses a cumulative average
  and suppresses a numeric ETA until 5% of commits are processed. Tree and
  history overlap, so the display shows per-phase ETAs rather than a misleading
  sum.
- Progress callbacks are optional. Engine callers that pass `None` skip the
  event stream but still use the same chunked reader for large histories.

## Protocol surfaces

- **CLI** (`alain ... --format text|json|toon`) and **MCP** (`alain mcp serve`)
  share the same Rust structs and human renderers. MCP adds JSON-RPC framing and
  tool schemas, not a second engine. Text is the CLI default; JSON is the MCP
  default; TOON is an opt-in token-efficient encoding.
- **History** is a separate, optional index: `.alain/history.bin` stores every
  commit reachable from branches/remotes/tags/PR refs plus PR metadata and
  changed files. The current-tree context path never requires it. See
  [history.md](history.md).
- Protocol string: `alain.context/1`.
- MCP protocol version: `2024-11-05`.
- The MCP server caches the index in memory. `refresh` rebuilds it; `status`
  reports counts. There is no HTTP listener in v0.1.

See [protocol.md](protocol.md) for the field contract and conformance checklist.

## Memory evidence

`why`, `owners` and the history index extend the current-tree engine with local
repository memory:

- `owners` parses CODEOWNERS (`.github/CODEOWNERS`, `CODEOWNERS`,
  `docs/CODEOWNERS`, `.gitlab/CODEOWNERS`) and runs `git log --no-merges` for
  authorship. CODEOWNERS is declarative policy and can be stale; authors are
  historical evidence, not a current team roster.
- `why` runs `git log` for a resolved file or directory, adds author and message
  evidence, and links PR numbers from merge/squash subjects or the local history
  index. With `--fetch-prs`, the history index also carries PR descriptions and
  bounded review/conversation comments; `why` filters review comments to the
  resolved paths. Review approvals, issue bodies and ADRs are still outside.
- Both responses carry coverage and notes. History is file/path-level, not
  line-level blame. Neither makes a network call.
- The memory paths do not replace the current-tree index: `why` resolves symbols
  through the index, then uses git history for the resolved paths.

## Local boundary

- The default data path makes no network calls and needs no auth, telemetry or
  model provider. The explicit `--fetch-prs` history path is the sole network
  exception and requires an authenticated GitHub CLI.
- Subprocesses are limited to `git`, `gh` for the explicit `--fetch-prs` path, and the empty-tree hash computation.
- Files larger than `index.max_file_bytes` (default 2 MiB), symlinks and binary
  files are skipped and reported.
- The cache directory is local, ignored in git, and never committed.

## Known limits

- cdiff's parser quality is reported as `degraded`; Alain does not hide it.
- Type resolution/LSP precision is not promised.
- The default context path resolves history lazily through git. The explicit full-history index stores commit/file/PR metadata, not per-commit semantic graphs.
- No background service or HTTP protocol; `alain watch` is an explicit foreground process.
- `why` history is file/path-level; `owners` combines CODEOWNERS and git
  authors. PR descriptions and review comments require `--fetch-prs`; review
  approvals, issue trackers and ADRs are not included.
- Token savings are not claimed. The evaluation focus is correctness and
  evidence; see [evaluation.md](evaluation.md).
