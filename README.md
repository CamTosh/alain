# Ocell

**The local context engine for coding agents.**  
*The LSP of context — an open protocol and a reference engine, not a harness, model, provider or SaaS.*

A coding agent discovers code with `grep` → `read` → `grep` → `read`. That is
slow, noisy, expensive, non-deterministic and has no coverage ledger. Ocell
answers the question underneath every one of those calls:

> **Which code should this agent read for this task or change, why, and what was not covered?**

It returns a minimal, ranked, token-budgeted context pack. The agent reads less,
answers faster and costs less. No account, key, network, telemetry, LLM or
embedding service is involved.

**Ocell** is named after the ocellus: a simple eye. Many small sensors, local
signals, no central brain. Agents do the thinking; Ocell is the eyes. See
[docs/naming.md](docs/naming.md) for why the working title *Fovea* was retired.

## The loop

Without Ocell:

```text
grep → read → grep → read → git diff → read → read …
```

With Ocell:

```text
context(task="fix retry billing", budget=8000)
  → changed symbol retryPayment
  → 7 call sites, 2 consumer files, 2 tests
  → 4 files, 12 declarations
  → 7,840 / 8,000 estimated tokens
  → coverage: 1,244 parsed, 2 unsupported, 0 changed files unparsed
```

One call instead of six. Four files instead of forty. A reason for every item,
and an honest ledger for everything that was **not** covered.

## Quick start

Build from source (Rust 1.87+):

```bash
cargo build --release -p ocell
export PATH="$PWD/target/release:$PATH"

ocell init
ocell index
ocell context "fix retry billing"
```

Or install the binary:

```bash
cargo install --path crates/ocell
```

The first `index` is a cold snapshot. `ocell init` writes `.ocell.toml` and
ignores the local cache in `.gitignore`; even without `init`, the engine adds
`.ocell/` to `.git/info/exclude` so the cache never appears in a diff.

### Use it from a harness (MCP)

```json
{
  "mcpServers": {
    "ocell": {
      "command": "ocell",
      "args": ["mcp", "serve", "--repo", "."]
    }
  }
}
```

Tools: `context`, `search`, `refs`, `changed`, `impact`, `explain`, `status` and
`refresh`. The server holds a warm index in memory. The worst-case first call
builds the index once; **call `refresh` after editing files** so the warm index
is current. See [examples/mcp-config.json](examples/mcp-config.json).

## Commands

| Command | What it does |
|---|---|
| `ocell init` | Write `.ocell.toml`, ignore `.ocell/` |
| `ocell index` | Parse the tree, build symbols/refs/coverage, persist the index |
| `ocell context [task]` | Build the ranked, budgeted context pack |
| `ocell search <query>` | Fast declaration/path lookup |
| `ocell refs <symbol>` | Lexical references, classified code/comment/string/doc |
| `ocell changed [rev]` | Semantic changes via cdiff; compact summary |
| `ocell impact <symbol>` | Consumer files and test files |
| `ocell explain <symbol>` | Definitions, counts, consumers, recent commits |
| `ocell status` | Index counts and parse coverage |
| `ocell bench` | Micro-benchmark the engine on this repo |
| `ocell mcp serve` | MCP over stdio for any harness |

### Revisions: commits, ranges, branches, PRs, dates

```bash
ocell changed                 # HEAD..worktree
ocell changed HEAD~1          # single commit
ocell changed main...HEAD     # merge-base range
ocell changed --from main --to HEAD
ocell context "review billing" --branch feature/retry
ocell context "review billing" --pr 142
ocell context "what changed this week" --since "7 days ago" --until now
ocell context "retry" --diff change.patch
```

`--pr` uses an existing local ref (`refs/pull/N/head` or
`refs/remotes/origin/pr/N`). Ocell **never fetches**; fetch the PR ref with git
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
- **File-level snippets** for changed files with no parsed declaration.
- **Reasons** on every item and an **estimated token cost** on every item.
- **Determinism**: for a fixed index, task, revision, diff and budget, the
  response is byte-for-byte stable (no timestamps in responses).
- **Budget discipline**: snippet text plus item metadata stay within the budget;
  items that do not fit are listed in `omitted`.
- **Honest coverage**: parsed, degraded, unsupported and skipped files; changed
  files not in the index; every changed declaration with no reference found.

Search is **exact-first**: an exact declaration name or qualified name is
resolved from a hash map in microseconds (`mode: "exact"`). If no declaration
matches exactly, Ocell falls back to a token/substring scan over names and file
paths (`mode: "substring"`). The fallback is still deterministic, but a query
that matches 40,000 names is not a microsecond operation.

### Illustrative pack shape

```json
{
  "protocol": "ocell.context/1",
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

Measured with the release binary on an Apple M1 Pro (10 cores, 32 GB), 2026-12-21.
`ocell bench` reports p50 after a warm in-memory index. The "context" row below is
the **task-only** pack; a `--rev` or `--diff` query additionally runs git and
cdiff.

| Corpus | Cold index | Search (exact) | Refs | Context (task-only) |
|---|---:|---:|---:|---:|
| 1,000 generated TS files · 1,042,003 lines · 40,001 symbols · 81,001 refs | **1,138 ms** | **0.001 ms** | **0.138 ms** | **7.87 ms** |
| Ocell's own repo at v0.1 (190 files · 3,279 symbols · 43,743 refs) | **87 ms** | **0.013 ms** | **0.766 ms** | **0.99 ms** |

The full cold index path includes parallel parsing, declaration extraction, a
global identifier scan and persistence. The 1M-line corpus is generated by
[bench/generate_synthetic.py](bench/generate_synthetic.py); the numbers are
reproducible with [bench/README.md](bench/README.md). These are micro numbers.
The agent-level benchmark is deliberately **not claimed** until it is built and
measured.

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
                                             .ocell/index.bin (warm)
                                                         │
                       git revisions ──► cdiff semantic diff
                                                         │
                                                         ▼
                                       rank → explain → budget → pack
                                                         │
                                    CLI ── JSON ── MCP stdio ── harnesses
```

- **Rust workspace**: `ocell-core` (model, token estimation, protocol types),
  `ocell-engine` (indexer, git resolution, cdiff integration, ranking),
  `ocell` (CLI and MCP server).
- **Local**: index cache under `.ocell/`; no network calls from the engine.
- **Cross-language**: reuses cdiff's tree-sitter adapters for TypeScript,
  JavaScript, TSX, Python, Go, Rust, PHP, C, C++, Zig, Java, C#, Swift, Ruby,
  Bash plus JSON, YAML, TOML, SQL, Markdown and Prisma documents.
- **Reuses cdiff** at commit `e369578` (MIT). Four crates are vendored under
  `vendor/` with package names changed; see [vendor/README.md](vendor/README.md).
- **Protocol**: `ocell.context/1` packages. The reference transport is MCP
  stdio (`2024-11-05`); CLI `--json` emits the same structures. A separate
  JSON-RPC/HTTP binding is future work.

More detail: [docs/architecture.md](docs/architecture.md) and
[docs/protocol.md](docs/protocol.md).

## Honesty and limits (v0.1)

- **Lexical references, not type resolution.** Same-named declarations share
  sites. LSP-grade precision is future optional enhancement, never a promise of
  the core. A missing reference is a bounded search result, not proof.
- **Current-tree index, git-powered history.** v0.1 indexes the working tree;
  commits/ranges/PRs/branches/dates are resolved through git and cdiff on
  demand. A persisted incremental history index is v0.2 work.
- **No watch/incremental mode yet.** Re-index after edits (`ocell index`) or call
  the MCP `refresh` tool. The 1M-line cold index is already ~1.1 s; incremental
  indexing and a debounced watcher are next.
- **No HTTP binding or remote fetching.** Local stdio MCP and local JSON only.
- **No agent-level benchmark yet.** The macro harness is planned in v0.3; until
  then the repository reports only what it has measured.
- **PR refs must exist locally.** Ocell does not authenticate, fetch or call
  GitHub.
- **No LLM, no embeddings, no code execution.** Parsing is structural.

## Roadmap

- **v0.1 (this repo)**: index, search, refs, context, changed, impact, explain,
  MCP, revision/PR/branch/date resolution, micro benchmarks, tests, CI.
- **v0.2**: incremental updates and a debounced watcher, warm server auto-refresh,
  persisted history index, deeper context ranking, HTTP JSON-RPC binding.
- **v0.3**: agent-level benchmark harness, impact-based test selection, harness
  adapters and dogfooding reports.
- **v0.4**: protocol spec + conformance suite, TS/Python bindings, adapters.
- **v1.0**: stable protocol, more languages, community integrations.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run --release -p ocell -- bench --repo . --iterations 30
```

Rules of the house:

- no network, no LLM, no embedding service in the engine;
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
