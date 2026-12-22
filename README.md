# Prost

[![CI](https://github.com/CamTosh/prost/actions/workflows/ci.yml/badge.svg)](https://github.com/CamTosh/prost/actions/workflows/ci.yml)

**A local context engine for coding agents.**  
*A local reference index and context pack — not a harness, model, provider or SaaS.*

A coding agent often discovers code with `grep` → `read` → `grep` → `read`. That
can be slow, noisy and leave no coverage record. Prost answers the question
underneath those calls:

> **Which code should this agent read for this task or change, why, and what was not covered?**

It returns a ranked, token-budgeted context pack from a local index. The design
goal is to reduce reading and tool calls and make the evidence explicit; that
goal is not yet proven end-to-end. The v0.2 evaluation is the measurement gate
(see [docs/evaluation.md](docs/evaluation.md)).

Prost is local-first: no Prost account, API key, telemetry, LLM or embedding
service. The only network path is the explicit `--fetch-prs` history path
(`prost history index --fetch-prs` or `prost index --full --fetch-prs`), which
uses an authenticated `gh` CLI. See [What it is](#what-it-is) and
[What it isn't](#what-it-isnt).

**Prost** is short, friendly and easy to type. It is unrelated to the established
Rust protobuf crate of the same name: the command is `prost`, while the packages
are `prost-core`, `prost-engine` and `prost-cli`. See
[docs/naming.md](docs/naming.md) for the namespace decision and naming history.

## What it is

- A local index of a repository's current tree and, optionally, its git history.
- A context planner that returns ranked declarations, callers, tests, changed
  files, reasons and an explicit coverage ledger.
- A CLI and a stdio MCP server usable from different harnesses and models.
- Deterministic for a fixed index and request, with lexical (not type-aware)
  references.
- MIT-licensed source. No Prost account, API key, telemetry, LLM or embedding
  service is needed.

## What it isn't

- **Not a coding agent, harness, chat UI, model or provider.** It gives another
  agent evidence; it does not run the agent loop.
- **Not an LSP or type checker.** Same-named declarations share references;
  inference, overload resolution and types are out of scope for v0.1.
- **Not a code executor or hosted service.** It runs no repository code and has
  no hosted server, account or multi-tenant backend.
- **Not fully offline when you opt into PR metadata.**
  `prost history index --fetch-prs` (and `prost index --full --fetch-prs`) uses
  an authenticated GitHub CLI. No other command fetches.
- **Not an incremental watcher yet.** The index is a snapshot; use `prost index`
  or MCP `refresh` after edits.
- **Not a general full-text search engine.** Search is exact-first over
  declarations and file paths, with a lexical fallback. It is not a text search
  product.
- **Not yet proven to reduce agent tool calls or tokens end-to-end.** Micro
  benchmarks are measured; the agent-level evaluation in
  [docs/evaluation.md](docs/evaluation.md) is the next gate.
- **Not published to crates.io or npm yet.** Install from this checkout or the
  public git repository.

## The intended loop (illustrative)

Without Prost:

```text
grep → read → grep → read → git diff → read → read …
```

With Prost:

```text
context(task="fix retry billing", budget=8000)
  → changed symbol retryPayment
  → 7 call sites, 2 consumer files, 2 tests
  → 4 files, 12 declarations
  → 7,840 / 8,000 estimated tokens
  → coverage: 1,244 parsed, 2 unsupported, 0 changed files unparsed
```

The fields and shape in this example are real protocol fields; the counts are
illustrative, not an agent-level benchmark. The hypothesis is that replacing a
chain of searches with one reasoned pack reduces tool calls and tokens without
losing success. The v0.2 evaluation exists to test that claim.

## Quick start

Install the command (Rust 1.87+). From the public repository:

```bash
cargo install --git https://github.com/CamTosh/prost --locked prost-cli
```

Or, from a local checkout:

```bash
cargo install --path crates/prost-cli
```

If the build directory is already in your `PATH` and you only want a global
copy of the release binary:

```bash
cargo build --release -p prost-cli
install -m 755 target/release/prost ~/.local/bin/prost
```

Then:

```bash
prost init
prost index --full
prost context "fix retry billing"
```

To run from the checkout without installing:

```bash
cargo build --release -p prost-cli
export PATH="$PWD/target/release:$PATH"
```

If `prost` was installed into `~/.local/bin` but your current shell still says
"command not found", open a new terminal or run `hash -r`; that directory must
be on `PATH`.

`prost index --full` builds the current-tree index plus every commit and
infers PRs from merge/squash commit messages, then prints one combined summary.
`--fetch-prs` adds authoritative GitHub PR metadata and implies `--full`.

The first `index` is a cold snapshot. `prost init` writes `.prost.toml` and
ignores the local cache in `.gitignore`; even without `init`, the engine adds
`.prost/` to `.git/info/exclude` so the cache never appears in a diff.

### Use it from a harness (MCP)

```json
{
  "mcpServers": {
    "prost": {
      "command": "prost",
      "args": ["mcp", "serve", "--repo", "."]
    }
  }
}
```

Tools: `context`, `search`, `refs`, `changed`, `impact`, `explain`,
`history_status`, `history_search`, `status` and `refresh`. Every tool accepts
`format: "json"` (default), `"toon"` for token-efficient output, or `"text"` for
the human renderer. The server holds a warm index in memory. The worst-case
first call builds the index once; **call `refresh` after editing files** so the
warm index is current. History tools require a `prost history index` run. See
[examples/mcp-config.json](examples/mcp-config.json).

## Commands

| Command | What it does |
|---|---|
| `prost init` | Write `.prost.toml`, ignore `.prost/` |
| `prost index` | Parse the tree, build symbols/refs/coverage, persist the index |
| `prost index --full` | Index current tree, every commit and inferred PRs, then print one summary |
| `prost index --full --fetch-prs` | Same, plus authoritative GitHub PR metadata (network) |
| `prost context [task]` | Build the ranked, budgeted context pack |
| `prost search <query>` | Fast declaration/path lookup |
| `prost refs <symbol>` | Lexical references, classified code/comment/string/doc |
| `prost changed [rev]` | Semantic changes via cdiff; compact summary |
| `prost impact <symbol>` | Consumer files and test files |
| `prost explain <symbol>` | Definitions, counts, consumers, recent commits |
| `prost status` | Index counts and parse coverage |
| `prost bench` | Micro-benchmark the engine on this repo |
| `prost history index` | Index every commit and inferred PRs from all refs; `--fetch-prs` adds authoritative GitHub PRs |
| `prost history status` | Commit, ref and PR counts for the history index |
| `prost history search <q>` | Search commit messages, authors, files, refs and PRs |
| `prost mcp serve` | MCP over stdio for any harness |

### Output: text, JSON or TOON

CLI commands default to human text; MCP tools default to JSON. Every data
command accepts `--format text|json|toon` and keeps `--json` as a shorthand for
`--format json`. `agent` is an alias for TOON and `human` is an alias for text.

```bash
prost context "fix retry billing"                 # human text
prost context "fix retry billing" --format json   # same object as MCP
prost context "fix retry billing" --format toon   # fewer tokens
prost refs retryPayment --json                    # shorthand
```

TOON is the Token-Oriented Object Notation used by cdiff's agent outputs. It is
the same structured response as JSON, encoded for model consumption:

```text
query: retryPayment
mode: exact
total: 1
hits[1]{id,kind,path,symbol{name,kind,signature,uid,is_public},line,role,score}:
  ...
```

Text output is for people and is not intended to be parsed; JSON and TOON are
the machine surfaces. Structured formats include the coverage ledger.

### Whole project in one command

```bash
prost index --full
# authoritative GitHub metadata (network, potentially slow):
prost index --full --fetch-prs
```

`--full` is local-first: current tree, every reachable commit, and PRs inferred
from merge/squash commit messages such as `Merge pull request #48 from ...` and
`subject (#51)`. `--fetch-prs` opts into `gh` for authoritative metadata,
including open PRs; on a repository with tens of thousands of PRs that can add
minutes. `--fetch-prs` implies `--full`.

The command streams step progress and a live ETA to stderr, then prints one
final summary: current files, lines, declarations and references; commits,
roots, merges, refs and PRs; per-index wall time, total time, worker threads,
throughput and disk footprint. Tree and history run in parallel, so steps 2 and
3 can interleave; each ETA is recomputed from the observed rate. Use
`--no-progress` to silence the step lines. The excerpt below is the
`--fetch-prs` path; local inference skips the GitHub request and reports the
inferred PR count after commit parsing.

```text
step 1/4 · analyzing repository
  repo /path/to/project
  workers 10
step 2/4 · indexing working tree (parallel)
step 3/4 · indexing history (parallel)
[step 2/4] files found: 615
[step 3/4] git refs found: 31
[step 3/4] grabbing GitHub pull requests…
[step 2/4] files 615/615 · 100% · 1,393/s · elapsed 0.2s · ETA 0s
[step 2/4] scanning references: 580 files
[step 2/4] reference files 580/580 · 100% · 29,507/s · elapsed <0.1s · ETA 0s
[step 3/4] pull requests found: 19
[step 3/4] counting commits…
[step 3/4] commits found: 468
[step 3/4] commits 344/468 · 74% · 32,957/s · elapsed 0.5s · ETA <0.1s
[step 3/4] commits 468/468 · 100% · 25,232/s · elapsed 0.7s · ETA 0s
step 4/4 · writing summary
```

On the reference project the final summary looks like:

```text
indexed project /path/to/project
head    f269119a5d8e9460a3bc8aadafce3ff6d98c203e
tree    580 files · 580 parsed · 0 degraded · 33 unsupported · 7,641 symbols · 160,636 refs
        138,725 lines indexed · 35 skipped files
history 468 commits · 19 pull requests · 31 refs · 7,273 changed files
        1 roots · 21 merges · 16 branches · 15 remotes · 0 tags · 0 PR refs
prs     19 GitHub
        span 2025-12-26T22:23:26Z → 2026-12-18T16:19:06+01:00
time    tree 244 ms · history 1499 ms · total 1507 ms · 10 threads
perf    2,377 files/s · 31,316 symbols/s · 658,344 refs/s · 312 commits/s
disk    10.3 MB tree index · 1.3 MB history index
```

`--format json` or `--format toon` emits the same structure as a
`ProjectIndexSummary`; progress lines stay on stderr, so stdout remains valid
machine output.

### Full history: every commit and PR

`prost history index` walks every commit reachable from every branch, remote
branch, tag and local PR ref, all the way to the root commits. It stores commit
metadata, changed files and PR metadata in `.prost/history.bin`, then exposes
search over it.

```bash
prost history index             # local: commits + inferred PRs, no network
prost history index --fetch-prs # authoritative GitHub metadata (network)
prost history status
prost history search "watch sources"
prost history search "src/db.ts" --limit 10 --format toon
```

Without `--fetch-prs`, the history index discovers local PR refs and infers PR
numbers, titles, merged state and head refs from merge/squash commit messages.
`--fetch-prs` uses GitHub CLI to attach authoritative titles, states, authors,
URLs, base/head commits and open PRs. PR head objects are fetched only if they
are not already local. The history index records metadata and file paths, not
file contents; semantic changes for a specific commit still come from
`prost changed <commit>` or `prost context --rev <commit>`. Stashes and notes
are excluded from project history. Full details: [docs/history.md](docs/history.md).

### Revisions: commits, ranges, branches, PRs, dates

```bash
prost changed                 # HEAD..worktree
prost changed HEAD~1          # single commit
prost changed main...HEAD     # merge-base range
prost changed --from main --to HEAD
prost context "review billing" --branch feature/retry
prost context "review billing" --pr 142
prost context "what changed this week" --since "7 days ago" --until now
prost context "retry" --diff change.patch
```

`--pr` uses an existing local ref (`refs/pull/N/head` or
`refs/remotes/origin/pr/N`). Prost **never fetches**; fetch the PR ref with git
first and it works offline. Date windows are resolved with `git rev-list
--since/--until` and compare the first selected commit's parent with the last
selected commit. A single commit compares with its first parent; a root commit
compares with the empty tree.

Passing a raw unified diff is supported as **lexical** evidence and is labelled
`changed.source = "diff"`. For cdiff's semantic change detection, pass a git
revision.

## What a pack gives you

- **Changed declarations first**: cdiff semantic changes, resolved against the
  index.
- **Callers and tests**: code references to changed declarations, grouped into
  enclosing declarations, with test files separated.
- **Task matches**: declaration names and paths matching the task terms.
- **File-level snippets** for changed files with no changed declaration.
- **Moves and renames**: git rename detection and cdiff's file moves are kept.
  A renamed file with unchanged declarations is still surfaced as a changed
  file, with `old_path` → `path` and reason `changed file (rename)`.
- **Reasons** on every item and an **estimated token cost** on every item.
- **Determinism**: for a fixed index, task, revision, diff and budget, the
  response is byte-for-byte stable (no timestamps in responses).
- **Budget discipline**: snippet text plus item metadata stay within the budget;
  items that do not fit are listed in `omitted`.
- **Honest coverage**: parsed, degraded, unsupported and skipped files; changed
  files not in the index; every changed declaration with no reference found.

Search is **exact-first**: an exact declaration name or qualified name is
resolved from a hash map in microseconds (`mode: "exact"`). If no declaration
matches exactly, Prost falls back to a token/substring scan over names and file
paths (`mode: "substring"`). The fallback is still deterministic, but a query
that matches 40,000 names is not a microsecond operation.

### Illustrative pack shape

```json
{
  "protocol": "prost.context/1",
  "task": "fix retry billing",
  "budget": 8000,
  "tokens": 7840,
  "summary": "4 files · 12 symbols · 3 tests · 7,840 / 8,000 estimated tokens · 2 changed symbols",
  "items": [
    {
      "path": "src/retry.ts",
      "start_line": 12,
      "end_line": 38,
      "symbol": { "name": "retryPayment", "kind": "function", "qualified_name": "retryPayment" },
      "reasons": ["changed: modify function", "call site of retryPayment"],
      "score": 1000,
      "tokens": 812,
      "is_changed": true,
      "is_test": false,
      "references": 7,
      "truncated": false,
      "text": "export function retryPayment(...) {\n  ...\n}"
    }
  ],
  "changed": {
    "source": "cdiff",
    "file_count": 1,
    "symbol_count": 2,
    "by_type": { "modify": 2 }
  },
  "coverage": {
    "reference_semantics": "lexical-identifier-index/v1",
    "files_indexed": 1244,
    "files_parsed": 1241,
    "files_degraded": 0,
    "files_unsupported": 3,
    "files_skipped": 4,
    "changed_files_in_index": 1,
    "changed_files_unparsed": 0,
    "no_reference_symbols": [],
    "unparsed_changed_files": [],
    "notes": [
      "References are lexical, not type-resolved; same-named declarations share sites."
    ]
  },
  "omitted": []
}
```

The snippet values are illustrative; the fields and meanings are the real
protocol. See [docs/protocol.md](docs/protocol.md).

## Performance

Measured with the release binary on an Apple M1 Pro (10 cores, 32 GB RAM),
macOS 26.5.2, on 2026-12-22. The machine has macOS **Low Power Mode enabled**,
so these are conservative absolute timings; they may improve with it off.
`prost bench` reports p50 after a warm in-memory index. The "context" row below
is the **task-only** pack; a `--rev` or `--diff` query additionally runs git and
cdiff.

| Corpus | Cold index build | Search (exact) | Refs | Context (task-only) |
|---|---:|---:|---:|---:|
| 1,000 generated TS files · 1,042,003 lines · 40,001 symbols · 81,001 refs | **1,260 ms** | **0.001 ms** | **0.136 ms** | **1.25 ms** |
| Prost's own repo at v0.1 (207 files · 3,623 symbols · 51,379 refs) | **106 ms** | **0.014 ms** | **0.957 ms** | **1.14 ms** |

The cold index measurement includes parallel parsing, declaration extraction and
the global identifier scan; `prost index` adds the cache write on top of that.
`--threads N` selects the worker pool; the default is all available cores.
The 1M-line corpus is generated by
[bench/generate_synthetic.py](bench/generate_synthetic.py); the numbers are
reproducible with [bench/README.md](bench/README.md). These are micro numbers.
The agent-level benchmark is deliberately **not claimed** until it is built and
measured.

Task matching and history search are sharded internally (fixed-size shards with
deterministic top-K merges). On the 1M-line corpus, `--threads 1` takes ~7.9 s
to index and `--threads 10` takes ~1.23 s; the scaling table is in
[docs/benchmarks.md](docs/benchmarks.md).

A real 615-file project: current-tree index in 244 ms (580 parsed files, 138,725
lines, 7,641 declarations, 160,636 references), full history in 1.50 s (468
project commits across 31 refs, 19 PRs, 7,273 changed file paths) including
GitHub PR metadata; 1.51 s engine total, with tree and history overlapping, on
10 worker threads. Stashes are excluded from project history; details and the
CPU-utilization note are in [docs/benchmarks.md](docs/benchmarks.md).

A much larger local case: 157,610 commits, 9,968 files, 2,120,423 references and
2,982 refs completed `prost index --full` without a network fetch in 14.1 s
process wall / 11.8 s engine time (10 threads, 1.5 GB peak RSS), with 20,342 PRs
inferred from commit messages. Its history index is 347.6 MB. Details and the
Git 2.98.0 comparison are in [docs/benchmarks.md](docs/benchmarks.md).

## Architecture

```text
worktree / git refs
        │  git ls-files · git rev-list · git diff
        ▼
  parallel read ──► cdiff tree-sitter parsers ──► declarations
        │                                                │
        │                                                ▼
        └──────────────► identifier scan ────────► reference index
                                                         │
                                                         ▼
                                             .prost/index.bin (warm)
                       all refs ──► .prost/history.bin (commits + PRs)
                                                         │
                       git revisions ──► cdiff semantic diff
                                                         │
                                                         ▼
                                       rank → explain → budget → pack
                                                         │
                                    CLI ── JSON ── MCP stdio ── harnesses
```

- **Rust workspace**: `prost-core` (model, token estimation, protocol types),
  `prost-engine` (indexer, git resolution, cdiff integration, ranking),
  `prost-cli` (CLI and MCP server; the binary is `prost`).
- **Local**: cache under `.prost/`; the default data path is offline. The one
  explicit network opt-in is the `--fetch-prs` history path, which uses `gh` and
  may fetch missing PR head objects.
- **Cross-language**: reuses cdiff's tree-sitter adapters for TypeScript,
  JavaScript, TSX, Python, Go, Rust, PHP, C, C++, Zig, Java, C#, Swift, Ruby,
  Bash plus JSON, YAML, TOML, SQL, Markdown and Prisma documents.
- **Reuses cdiff** at commit `e369578` (MIT). Four crates are vendored under
  `vendor/` with package names changed; see [vendor/README.md](vendor/README.md).
- **Protocol**: `prost.context/1` packages. The reference transport is MCP
  stdio (`2024-11-05`); CLI `--format json` or `--format toon` emits the same structures. A separate
  JSON-RPC/HTTP binding is future work.

More detail: [docs/architecture.md](docs/architecture.md) and
[docs/protocol.md](docs/protocol.md).

## Honesty and limits (v0.1)

- **Lexical references, not type resolution.** Same-named declarations share
  sites. LSP-grade precision is future optional enhancement, never a promise of
  the core. A missing reference is a bounded search result, not proof.
- **Current-tree context, optional full history.** `context` indexes the
  current tree; commits/ranges/PRs/branches/dates are resolved through git and
  cdiff on demand. `prost history index` is the explicit full-history index
  (metadata, changed files, PRs); semantic symbol diffs still come from cdiff
  when asked for a commit or range.
- **No watch/incremental mode yet.** Re-index after edits (`prost index`) or call
  the MCP `refresh` tool. The 1M-line cold index is already ~1.3 s; incremental
  indexing and a debounced watcher are next.
- **No HTTP binding.** Local stdio MCP and local JSON only. The sole network
  opt-in is `history index --fetch-prs`; PR-scoped `changed --pr` itself still
  uses local refs only.
- **No agent-level benchmark yet.** That is the next gate, not a later feature.
  Until it is measured, the repository reports only micro numbers.
- **PR-scoped commands use local refs.** `changed --pr` and `context --pr` never
  fetch. Fetch the PR ref with git first, or use `history index --fetch-prs` to
  collect GitHub PR metadata for the history index.
- **No LLM, no embeddings, no code execution.** Parsing is structural.

## The gate for v0.2

The next release is not a feature release. It is an **evaluation** release.
Before adding ranking tricks, bindings or a frozen specification, the project
has to show on real tasks that a harness using Prost spends fewer tool calls and
fewer tokens, at no worse success rate:

- at least 20 real tasks; baseline `grep + read + git diff` versus the same
  harness with Prost;
- headline target: **÷2 tool calls and ÷2 tokens, no success regression**;
- report the things that are hard: false negatives (needed code the pack
  omitted), noise (items the agent never read), staleness, and how many pack
  files end up in the final patch;
- freeze a reviewed **canary pack** for each task so a ranking change cannot
  silently move agent behaviour; changing a canary pack must be a reviewed diff;
- the benchmark lives in this repository and runs in CI.

If that evaluation does not show a real gain, more engine surface is not the
answer. The eval plan and metric definitions are in
[docs/evaluation.md](docs/evaluation.md).

## Roadmap

- **v0.1 (this repo)**: index, search, refs, context, changed, impact, explain,
  MCP, revision/PR/branch/date resolution, full commit/PR history index, micro
  benchmarks, tests, CI.
- **v0.2**: agent-level evaluation harness, frozen canary packs, false-negative
  and noise metrics, then incremental updates and a debounced watcher.
- **v0.3**: impact-based test selection, harness adapters, dogfooding reports,
  and the HTTP JSON-RPC binding if the eval demonstrates demand.
- **v0.4**: protocol specification and conformance suite **after a second
  independent harness adopts the work**; TS/Python bindings.
- **v1.0**: stable protocol, more languages, community integrations.

The default context path remains HEAD-first and lazy. Full commit/PR history
is available through the explicit history index; semantic changes for any
commit or range still come from cdiff on demand.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p prost-cli -- bench --repo . --iterations 30
```

Rules of the house:

- no network on the default engine path; the sole exception is the explicit
  `--fetch-prs` history path, and no LLM or embedding service is ever used;
- every response must state its coverage;
- every item must state its reason;
- a fixed index + task + budget must produce the same pack;
- additions to parsing semantics go through cdiff's adapters, not silent forks.

See [CONTRIBUTING.md](CONTRIBUTING.md), [AGENTS.md](AGENTS.md) and
[SECURITY.md](SECURITY.md).

## License

MIT. The vendored cdiff crates are MIT, copyright CamTosh; their license is
preserved at [vendor/LICENSE.cdiff](vendor/LICENSE.cdiff). The full license is
[LICENSE](LICENSE).
