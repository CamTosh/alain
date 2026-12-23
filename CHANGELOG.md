# Changelog

## Unreleased

- `alain when` path queries read only the history bytes they need. History
  format 3 keeps a compact header, separate commit metadata and file-change
  records, addressable path records with rename edges, and a trailing directory
  of metadata locations, path/PR offsets and a lazy commit directory. A warm
  path query reads the small directory plus only the candidate metadata, path
  and PR records; it does not decode file-change lists or unrelated commits.
  `--all`, `history search` and full history loads still materialize every
  record. The format bump requires `alain history index`.

## v0.2.0 — 2026-12-23

- Added `alain when <condition|field>` and the MCP `when` tool: an incremental
  semantic history cache (`.alain/semantics.json`) records bounded per-commit
  declaration, field and condition deltas from cdiff. Path queries index only
  commits touching that file, its rename aliases and bounded cross-file move
  sources; warm queries process no commits. The cache reports rebuild,
  unavailable-commit, merge-skip and unsupported-condition-language coverage
  instead of treating absence as no change.
- `when` reports introductions and every later add/remove/modify/rename/move
  event with old/new expressions, enclosing declarations, branch paths, bounded
  hunks, commit author/date/subject, PR descriptions and review/conversation
  comments when available, ownership, and evidence labels. Condition chains
  follow cdiff control ids; field/declaration chains follow path and qualified
  name. Two same-text conditions in different branches remain separate
  histories; missing introductions, PRs and ambiguous identities are unknown.
- Merge commits are skipped semantically so merged changes are attributed to the
  branch commit once; squash commits are ordinary commits. Semantic cache reads
  are local and offline; `--fetch-prs` remains the only history network opt-in.
- Added 13 `when` tests, adversarial gates 19–30, `alain when` to the protocol
  and README, and measured scale/coverage on the large monorepo (see
  [docs/benchmarks.md](docs/benchmarks.md) and [docs/history.md](docs/history.md)).
- Added qualified names to changed symbols so field/member identity does not
  collapse same-named members in one file. The canary changed only by those
  two fields.

- Consume cdiff/sd-* 0.3.3 condition nodes. `changed` and the context summary
  now expose `conditions` (add/remove/modify/move), `condition_count` and
  `condition_coverage` with branch paths, old/new expressions, enclosing
  declarations, arms and protocol evidence labels. Add/remove/in-place changes
  are `confirmed`, moves are `inferred`, ambiguous identities and degraded
  parses are `unknown`. Unsupported languages are counted explicitly.
- Added Alain condition tests and five condition adversarial gates (14–18):
  identical conditions in different branches, insertion above, moves,
  ambiguous candidates and unsupported-language coverage. The canary gained only
  `condition_count: 0` and condition coverage; its item ranking is unchanged.
- Added the condition layer to cdiff/sd-* 0.3.3: TypeScript/JavaScript/TSX
  extraction, control-node matching, `control_changes`, `control_coverage`,
  JSON/TOON/text rendering and `schema_version` 1.5. The released crates are
  `sd-core`, `sd-lang`, `sd-git`, `sd-engine` and `sd-format` 0.3.3.

- `changed` now exposes cdiff's semantic detail instead of dropping it:
  `aspects`, `signature_before`/`signature_after`, cdiff `match_evidence`
  tokens, bounded `hunks` (old/new line ranges, removed/added lines, truncated),
  `hunks_truncated`, `breaking`, `role`, `renamed_from` and `ambiguous`. These
  fields are the same in CLI JSON, TOON, MCP and the embedded context summary.
  `confidence` remains cdiff's match confidence, not protocol evidence.
- Added semantic-detail tests for field type changes, field add/remove/rename,
  a runtime condition change inside a function, and the honest enum-variant
  limitation (cdiff reports the enclosing enum only). Added adversarial gate 13:
  condition detail is additive and no condition symbol is fabricated.
- Added a four-level evidence model across the protocol: `confirmed`, `lexical`,
  `inferred` and `unknown`. Every relationship-bearing response carries an
  `evidence` summary and legend; context reasons have parallel `reason_evidence`;
  definitions, reference sites, impact files, PRs, comments, CODEOWNERS and
  authors carry per-item strengths.
- `why` now exposes PR descriptions and bounded review/conversation comments
  from the history index, filtered to the resolved paths, plus per-item evidence
  strengths. `history search` searches discussion bodies.
- `alain history index --fetch-prs` fetches PR descriptions and bounded review
  and conversation comments; history format is now 2 and requires a rebuild.
- Added `files_degraded` and `files_skipped` to reference/impact coverage and
  evidence summaries.
- Kept evidence and relevance independent: `score`/ranking never upgrades an
  evidence label. Reference counts now exclude declaration occurrences, so an
  unused declaration is not its own consumer.
- Added 12 adversarial evidence gates in
  [docs/adversarial.md](docs/adversarial.md), covering collisions, lexical
  comment/string hits, inferred PRs, unknown coverage and absent ownership.

### Known boundaries

- Condition extraction is TypeScript/JavaScript/TSX-only. Other languages are
  reported as unsupported in `condition_coverage` and
  `coverage.condition_files_unsupported`; an empty condition list is not proof
  that no condition changed.
- Merge commits are skipped semantically, so a change introduced on a merged
  branch is attributed to the branch commit once. Squash commits are ordinary
  commits.
- Full `when --all` indexing has not been benchmarked end to end. Only
  path-scoped builds and cached no-path queries have published measurements;
  `--all` can be slow and should be run deliberately.

## v0.1.0 — 2026-12-22

- Removed the in-tree `vendor/` tree; semantic parsing and diffing now use the
  published cdiff crates (`sd-core`, `sd-lang`, `sd-git`, `sd-engine` 0.3.2)
  from crates.io.
- Renamed the project and command to **Alain** (previously Ocell and Prost).
  Crates are `alain-core`, `alain-engine` and `alain`; the binary is `alain`;
  on-disk paths are `.alain.toml` and `.alain/`; the protocol string is
  `alain.context/1`.
- Added `alain watch`: a debounced filesystem watcher that reparses changed
  files, reuses unchanged files, rebuilds references, and lets a running MCP
  server reload the updated index.
- Added the first codebase-memory commands: `alain owners` resolves CODEOWNERS
  and historical git authors for a path; `alain why` returns recent commits,
  authors, inferred pull requests and ownership for a path or declaration. Both
  expose coverage, and both are available as MCP tools.
- Reframed the project around correctness before efficiency: the token-count
  claim is not a product promise, and `docs/evaluation.md` now describes
  correctness, provenance and coverage evaluation.
- Added a reviewed canary pack at
  [eval/canary/retry_billing](eval/canary/retry_billing/expected.json) and a
  regression test. Blessing a changed pack is an explicit, reviewed action.
- Added [docs/evaluation.md](docs/evaluation.md): correctness, provenance,
  coverage, staleness and canary gates. Token savings are not claimed.
- Removed noisy file-level consumer snippets from non-test files that already
  expose a parsed caller.
- Added `--format text|json|toon` to every CLI data command and a per-tool
  `format` argument to MCP. `--json` remains the shorthand for JSON; `agent` and
  `human` are aliases. MCP defaults to JSON and CLI defaults to text.
- Fixed changed-file accounting for ordinary edits: the changed summary and
  coverage now list every file from git's `--name-status`, not only cdiff's
  add/delete/rename rows. A one-file modification now reports one file.
- File moves and renames are preserved through the change summary and context
  pack, including a moved file whose declarations did not change. Added a test
  for the rename path and corrected its changed-file reason.
- Added the full history index: `alain history index [--fetch-prs]`,
  `alain history status`, and `alain history search`. It indexes every commit
  reachable from local branches, remotes, tags and PR refs down to every root,
  with changed files and ref labels. `--fetch-prs` uses GitHub CLI metadata and
  fetches only missing PR head objects. Commit/file/PR metadata is stored in
  `.alain/history.bin`; stashes and notes are excluded, and semantic symbol
  diffs remain on demand through cdiff.
- Added MCP `history_status` and `history_search` tools (read the history index;
  building it stays an explicit CLI action).
- Added explicit thread control (`--threads N`) and sharded query work:
  declaration task matching and history search use fixed-size shards with
  deterministic local top-K merges. File-level parse and reference scans remain
  parallel. On the 1M-line corpus, cold indexing scales from ~7.9 s on one
  thread to ~1.23 s on ten.
- Added `alain index --full [--fetch-prs]`: one command builds the current-tree
  and history indexes and prints a combined `ProjectIndexSummary` with files,
  lines, symbols, refs, commits, PRs, refs, timings, throughput and disk usage.
  `--fetch-prs` implies `--full`; JSON and TOON output are supported.
- Local history builds now infer pull requests from merge commits
  (`Merge pull request #N from ...`) and squash-style subjects (`(#N)`). The
  history summary reports GitHub, inferred and local-ref PR counts separately.
  Inferred PRs include title, merged state, URL and available refs/commits;
  open PRs and authoritative fields still require `--fetch-prs`.
- Large histories now use `git rev-list --date-order` plus parallel
  `git log --no-walk=unsorted --stdin` chunks of 1,000 commits instead of one
  git process. A 10,000-commit sample went from 4.53 s to 0.99 s on ten workers
  with Git 2.98.0.
- Added live step progress and ETA on stderr for `index` and `history index`:
  candidate files, parsed files, reference scans, git refs, PR discovery, commit
  count and commit processing. ETAs are recomputed from observed throughput;
  `--no-progress` silences the stream. When progress is enabled, history log
  output is streamed and the index order is restored afterward.
- The full build overlaps the Rayon-parallel tree index with the history
  build, derives the GitHub slug from the git remote instead of an extra `gh`
  call, and batch-checks PR head/base objects in one `git cat-file` process.
  A full run on the reference project dropped from ~3.28 s to ~2.16 s engine
  time (3.04 s process wall); history remains git/network-bound and is not
  CPU-saturating.

### Initial working series

Initial working repository under the Ocell working title.

- Added 21 supported languages/formats via the cdiff (`sd-*`) tree-sitter
  adapters and document extractors.
- Local index: files, declarations, imports, global identifier references with
  code/comment/string/doc classification, skip and parse coverage.
- CLI: `init`, `index`, `search`, `refs`, `context`, `changed`, `impact`,
  `explain`, `status`, `bench`, `mcp serve`.
- Exact-first search with a hash-map fast path and reported `mode`.
- Context packs: changed declarations from cdiff, callers, tests, task matches,
  raw-diff fallback, deterministic scoring, line snippets, token budget,
  omission list, coverage ledger.
- Revision resolution: single commits, `A..B`, `A...B`, explicit ranges,
  branches with merge-base comparison, local PR refs, date windows, worktree.
- MCP stdio server with `context`, `search`, `refs`, `changed`, `impact`,
  `explain`, `status`, `refresh`.
- Tests on temporary git repositories, including determinism and budget checks.
- Micro benchmark and deterministic 1M-line synthetic corpus generator.
- CI for fmt/clippy/test and a benchmark artifact.
- MIT license; cdiff attribution preserved.
