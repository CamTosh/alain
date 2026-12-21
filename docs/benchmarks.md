# Benchmarks

See [bench/README.md](../bench/README.md) for commands and the corpus
generator. This page records the v0.1 baseline.

## Environment

- Apple M1 Pro, 10 cores, 32 GB, macOS 26.5.2.
- Release build (`cargo build --release -p prost-cli`).
- Warm in-memory index for the query rows.
- 2026-12-22.

## Synthetic corpus

`bench/generate_synthetic.py /tmp/prost-1m 1000`:

- 1,000 TypeScript modules plus a shared module;
- 1,042,003 lines;
- 40,001 declarations;
- 81,001 indexed identifier sites;
- every function calls a shared `cacheGet`.

| Measurement | Result |
|---|---:|
| Cold index build (no cache write) | 1,260 ms |
| Search, exact name | 0.001 ms p50 |
| Refs | 0.136 ms p50 |
| Context, task-only | 1.25 ms p50 |
| Context, task-only | 3.08 ms p95 |

The engine targets were index 1M LOC < 10 s, search < 1 ms, refs < 5 ms and
context < 10 ms. The task-only micro numbers meet them on this corpus. A
diff-aware context request adds git + cdiff work and is not represented by this
row; do not quote it as the diff-aware number.

## Thread scaling

Measured with `prost --threads N bench --repo /tmp/prost-1m ...`, one run per
thread count on the M1 Pro. Cold indexing and task-only context are p50 of the
timed context samples.

| Threads | Cold index | Context p50 |
|---:|---:|---:|
| 1 | 7,897 ms | 8.06 ms |
| 2 | 4,557 ms | 4.04 ms |
| 4 | 2,414 ms | 2.27 ms |
| 8 | 1,521 ms | 1.28 ms |
| 10 | 1,225 ms | 1.33 ms |

Indexing is file-sharded: each worker reads and parses a file, then a second
parallel pass scans identifiers against the global name table. Context task
matching and history search use fixed-size shards and local top-K merges; the
merge is deterministic. Above ten threads the machine has no more cores to give.

## Prost repository

At v0.1 (206 files, 3,597 declarations, 50,411 references):

| Measurement | Result |
|---|---:|
| Cold index | 89 ms |
| Search, exact name | 0.014 ms p50 |
| Refs | 0.867 ms p50 |
| Context, task-only | 1.11 ms p50 |

## Reproduce

```bash
cargo build --release -p prost-cli
./target/release/prost bench --repo . --iterations 30 --json

python3 bench/generate_synthetic.py /tmp/prost-1m 1000
./target/release/prost bench --repo /tmp/prost-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

CI runs the repository benchmark on every push and uploads its JSON as an
artifact. CI timings are a smoke signal, not the baseline above.

## What is not measured yet

The agent-level harness (tool calls, prompt/completion tokens, wall-clock,
success and false negatives on 20 real tasks) is not implemented. The
`bench/README.md` describes the planned design. Until then, Prost makes no
agent-level token or latency claim.

## Real-project trial

One real production repository, run in place on 2026-12-22:

- 615 tracked files; 580 parsed, 33 unsupported, 35 skipped;
- 138,725 lines, 7,641 declarations and 160,636 indexed references;
- current-tree index: 244 ms;
- project history: 468 commits across branches and remotes (1 root, 21 merges,
  31 refs, 7,273 distinct changed file paths; stash-only commits excluded);
- 19 GitHub pull requests attached through `gh` metadata;
- full command with live progress: 2.38 s process wall on 10 worker threads;
  engine summary 1.51 s (tree 244 ms + history 1,499 ms, overlapping). Measured
  1.92 s user + 0.25 s sys, i.e. about 0.91 CPU cores on average. The history
  phase is one `git log` process plus GitHub API and does not saturate the pool.
  All PR head and base objects were already local, so no `git fetch` was needed;
- context on the latest commit: 2 changed files, 2 changed declarations, 18
  files and 19 symbols in a 2,215 / 8,000-token pack, with 1 changed file
  reported as unparsed (generated `package-lock.json`).

The project name is omitted from this page; the repository owner has the command
and output.
