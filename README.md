# Alain

[![CI](https://github.com/CamTosh/alain/actions/workflows/ci.yml/badge.svg)](https://github.com/CamTosh/alain/actions/workflows/ci.yml)

**Alain — codebase memory for coding agents: why, owners, context.**  
*The engineer who has been here since the first year.*

Alain remembers why the code exists, who has touched it, what changed, and what a
change will touch. He was there for the refactorings, the business pivots, the
products and the hundreds of engineers who carried the same long-lived monorepo.
This tool is his memory.

Alain is local-first. Its default path makes no network calls and uses no LLM or
embedding service. `history index --fetch-prs` is the one explicit network path.
It is not an agent, model, provider or hosted service.

## Why Alain

Most tools in this space retrieve code. `grep` finds strings; Serena asks
language servers for symbols and types; CBM builds a code graph; OCE embeds a
codebase. They are good at finding code that exists now.

Alain remembers it: git history down to the roots, commits and authors,
inferred pull requests, CODEOWNERS and coverage. On a ten-year-old monorepo the
question is not only "where is this symbol?" but "why is it here, who knows it,
and what breaks if I change it?"

| | Primary surface | Answers |
|---|---|---|
| `grep` | text | Where is this string? |
| [Serena](https://github.com/oraios/serena) | language-server symbols and types | What is this symbol? |
| [CBM](https://github.com/DeusData/codebase-memory-mcp) | code graph | How is this code connected? |
| Alain | code + git memory | Why is it here, who owns it, what changed, what breaks? |

The feature table is orientation, not a benchmark. A head-to-head agent
comparison is a separate measurement.

## Numbers

Measured with the release build on an Apple M1 Pro (10 cores, 32 GB RAM),
macOS 26.5.2, with Low Power Mode enabled; these are scale numbers, not a
head-to-head benchmark.

- **1,042,003 lines / 40,001 declarations:** 1.19 s cold index.
- **9,968 files and 157,610 commits:** 14.1 s full local build (11.8 s engine),
  1.5 GB peak RSS, 20,342 PRs inferred from commit messages without a GitHub fetch.

See [docs/benchmarks.md](docs/benchmarks.md) for the raw runs and caveats.

## What it is

- **`why`** — recent commits, authors, pull request descriptions and review
  discussions (when fetched), plus ownership for a path or declaration.
- **`owners`** — matching CODEOWNERS rules plus historical git authors, with the
  evidence and its limits.
- **`context`** — ranked code, callers, tests, changed symbols, reasons and an
  explicit coverage ledger.
- **history** — commits reachable from local refs, all the way to the roots, with
  changed files, PR inference and search.
- **CLI and MCP** — the same local engine from a terminal or a coding agent.

Correctness first. The claim is not fewer tokens; it is better evidence. Every
answer states its coverage and labels each relationship as **confirmed**,
**lexical**, **inferred** or **unknown**. A lexical reference is not a type
resolution. Relevance (the ranking score) and evidence (how a relation is known)
are independent: a relevant call site can still be lexical, and a confirmed
definition can have no known callers. History is file/path-level, ownership is
declared policy plus git history, and neither pretends to be complete.

## Install

Prebuilt binaries for Linux x86_64 and macOS arm64 are attached to
[Releases](https://github.com/CamTosh/alain/releases). With Rust 1.87 or newer:

```bash
cargo install alain
```

From a checkout:

```bash
cargo install --path crates/alain
```

The command is `alain`; the workspace crates are `alain`, `alain-core` and
`alain-engine`.

## Quick start

```bash
alain init
alain index --full          # tree + full local history
alain index --full --fetch-prs  # + PR descriptions and review comments (network)
alain owners src/lib.rs     # CODEOWNERS + authors
alain why src/lib.rs        # commits, authors, PRs, owners
alain context "fix retry billing" --json
alain mcp serve
```

`alain why` and `alain owners` do not need a model. `--json` and `--format toon`
work on every data command.

### Use it from a harness (MCP)

```json
{
  "mcpServers": {
    "alain": {
      "command": "alain",
      "args": ["mcp", "serve", "--repo", "."]
    }
  }
}
```

## Commands

| Command | Purpose |
|---|---|
| `alain init` | Write `.alain.toml` and ignore `.alain/`. |
| `alain index [--full]` | Build the tree index and optional full history. |
| `alain watch` | Watch the worktree and incrementally refresh the tree index. |
| `alain why <path\|symbol>` | Why this code exists: commits, PRs, owners. |
| `alain when <condition\|field> --path <file>` | Condition/field history: introductions, later changes, PRs. |
| `alain owners <path>` | CODEOWNERS and historical authors. |
| `alain context <task>` | Ranked, budgeted context with reasons and coverage. |
| `alain changed` | Semantic changes for a revision, range, branch or PR. |
| `alain search` / `refs` / `impact` / `explain` | Declaration lookup, references and blast radius. |
| `alain history index` / `status` / `search` | Full commit/PR memory. |
| `alain mcp serve` | Stdio MCP server. |

## Correctness and limits

- References are lexical. Alain is not an LSP or a type checker.
- `changed` exposes cdiff's aspects, signature before/after, match evidence and
  bounded hunks. Runtime conditions are an additive `conditions` layer with
  branch paths, old/new expressions and `condition_coverage`. Conditions are
  extracted for TypeScript/JavaScript/TSX; other languages are counted as
  unsupported, not silently empty. cdiff `confidence` and `match_evidence` are
  matcher output, not protocol evidence strengths.
- `why` is file/path history, not line-level blame. It returns commit messages,
  PR descriptions and review/conversation comments when the history index was
  built with `--fetch-prs`. Review approvals, issue trackers and ADRs are not
  included yet.
- `owners` combines CODEOWNERS with git authors. CODEOWNERS can be stale; authors
  are historical evidence, not a current team roster.
- `alain watch` incrementally reparses changed files and rebuilds the reference
  table for correctness. Run it alongside the MCP server; the server reloads an
  updated index file, or call `refresh` without a watcher.
- `when` reads the history index and an incremental local semantic cache
  (`.alain/semantics.json`). It follows condition ids and field/declaration
  identities, reports introductions and later changes, and marks ambiguous
  identities, unsupported condition languages and missing metadata as unknown.
  Merge commits are skipped semantically so merged changes are attributed to
  the branch commit once. `--path` indexes one file's history; `--all` indexes
  the rest; the default does neither. Full `--all` indexing has not been
  benchmarked end to end and can be slow; prefer `--path` when you know the file.
- PR metadata, descriptions and review comments come from local refs, commit
  subjects and the optional history index. `--fetch-prs` is the explicit GitHub
  sync.
- The engine makes no LLM calls. Alain is not a coding agent, hosted service or
  code executor.

## Documentation

[Architecture](docs/architecture.md) · [History index](docs/history.md) ·
[Protocol](docs/protocol.md) · [Evaluation](docs/evaluation.md) ·
[Adversarial evidence](docs/adversarial.md) · [Benchmarks](docs/benchmarks.md) ·
[Security](SECURITY.md)

## License

MIT. See [LICENSE](LICENSE) and [LICENSES/cdiff.txt](LICENSES/cdiff.txt).
