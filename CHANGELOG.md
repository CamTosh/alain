# Changelog

## Unreleased

- Renamed the project and command to **Prost** (previously the Ocell working
  name). Crates are `prost-core`, `prost-engine` and `prost-cli`; the binary is
  `prost`; on-disk paths are `.prost.toml` and `.prost/`; the protocol string is
  `prost.context/1`. Naming constraints are in [docs/naming.md](docs/naming.md).
- Added a reviewed canary pack at
  [eval/canary/retry_billing](eval/canary/retry_billing/expected.json) and a
  regression test. Blessing a changed pack is an explicit, reviewed action.
- Added [docs/evaluation.md](docs/evaluation.md): false-negative, noise,
  staleness, files-read-to-diff and agent-level gates. The roadmap now makes
  evaluation the v0.2 gate; history stays lazy and the protocol spec waits for a
  second independent harness.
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
- Added the full history index: `prost history index [--fetch-prs]`,
  `prost history status`, and `prost history search`. It indexes every commit
  reachable from local branches, remotes, tags and PR refs down to every root,
  with changed files and ref labels. `--fetch-prs` uses GitHub CLI metadata and
  fetches only missing PR head objects. Commit/file/PR metadata is stored in
  `.prost/history.bin`; stashes and notes are excluded, and semantic symbol
  diffs remain on demand through cdiff.
- Added MCP `history_status` and `history_search` tools (read the history index;
  building it stays an explicit CLI action).
- Added explicit thread control (`--threads N`) and sharded query work:
  declaration task matching and history search use fixed-size shards with
  deterministic local top-K merges. File-level parse and reference scans remain
  parallel. On the 1M-line corpus, cold indexing scales from ~7.9 s on one
  thread to ~1.23 s on ten.
- Added `prost index --full [--fetch-prs]`: one command builds the current-tree
  and history indexes and prints a combined `ProjectIndexSummary` with files,
  lines, symbols, refs, commits, PRs, refs, timings, throughput and disk usage.
  `--fetch-prs` implies `--full`; JSON and TOON output are supported.

## v0.1.0 — 2026-12-21

Initial working repository under the Ocell working title.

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
