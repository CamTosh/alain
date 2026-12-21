# Changelog

## v0.1.0 — 2026-12-21

Initial working repository.

- New working name: **Ocell**, replacing the working title Fovea. See
  [docs/naming.md](docs/naming.md).
- Re-vendored cdiff (`e369578`) core/language/git/engine crates; 21 supported
  languages/formats via tree-sitter adapters and document extractors.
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
