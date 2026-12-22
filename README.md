# Alain

[![CI](https://github.com/CamTosh/alain/actions/workflows/ci.yml/badge.svg)](https://github.com/CamTosh/alain/actions/workflows/ci.yml)

**The engineer who has been here since the first year.**  
*Local codebase memory for coding agents — not an agent, model, provider or SaaS.*

Alain remembers why the code exists, who has touched it, what changed, and what a
change will touch. He was there for the refactorings, the business pivots, the
products and the hundreds of engineers who carried the same long-lived monorepo.
This tool is his memory.

Alain is local-first. Its default path makes no network calls and uses no LLM or
embedding service. `history index --fetch-prs` is the one explicit network path.

## What it is

- **`why`** — recent commits, authors, inferred pull requests and ownership for a
  path or declaration.
- **`owners`** — matching CODEOWNERS rules plus historical git authors, with the
  evidence and its limits.
- **`context`** — ranked code, callers, tests, changed symbols, reasons and an
  explicit coverage ledger.
- **history** — commits reachable from local refs, all the way to the roots, with
  changed files, PR inference and search.
- **CLI and MCP** — the same local engine from a terminal or a coding agent.

Correctness first. The claim is not fewer tokens; it is better evidence. Every
answer states its coverage. History is file/path-level, ownership is declared
policy plus git history, and neither pretends to be complete.

## Install

Rust 1.87 or newer.

```bash
cargo install --git https://github.com/CamTosh/alain --locked alain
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
| `alain why <path\|symbol>` | Why this code exists: commits, PRs, owners. |
| `alain owners <path>` | CODEOWNERS and historical authors. |
| `alain context <task>` | Ranked, budgeted context with reasons and coverage. |
| `alain changed` | Semantic changes for a revision, range, branch or PR. |
| `alain search` / `refs` / `impact` / `explain` | Declaration lookup, references and blast radius. |
| `alain history index` / `status` / `search` | Full commit/PR memory. |
| `alain mcp serve` | Stdio MCP server. |

## Correctness and limits

- References are lexical. Alain is not an LSP or a type checker.
- `why` is file/path history, not line-level blame. It returns commit messages and
  inferred PRs; it does not read review comments or issue trackers.
- `owners` combines CODEOWNERS with git authors. CODEOWNERS can be stale; authors
  are historical evidence, not a current team roster.
- There is no incremental watcher yet. Re-run `alain index` or call the MCP
  `refresh` tool after edits.
- PR metadata comes from local refs, commit subjects and the optional history
  index. `--fetch-prs` is the explicit GitHub sync.
- The engine makes no LLM calls. Alain is not a coding agent, hosted service or
  code executor.

## Documentation

[Architecture](docs/architecture.md) · [History index](docs/history.md) ·
[Protocol](docs/protocol.md) · [Evaluation](docs/evaluation.md) ·
[Naming](docs/naming.md) · [Security](SECURITY.md)

## License

MIT. See [LICENSE](LICENSE) and [LICENSES/cdiff.txt](LICENSES/cdiff.txt).
