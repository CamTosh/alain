# Benchmarks

See [bench/README.md](../bench/README.md) for commands and the corpus
generator. This page records the v0.1 baseline.

## Environment

- Apple M1 Pro, 10 cores, 32 GB RAM, macOS 26.5.2.
- macOS Low Power Mode enabled; absolute timings are conservative.
- Release build (`cargo build --release -p alain`).
- Warm in-memory index for the query rows.
- 2026-12-22.

## Synthetic corpus

`bench/generate_synthetic.py /tmp/alain-1m 1000`:

- 1,000 TypeScript modules plus a shared module;
- 1,042,003 lines;
- 40,001 declarations;
- 81,001 indexed identifier sites;
- every function calls a shared `cacheGet`.

| Measurement | Result |
|---|---:|
| Cold index build (no cache write) | 1,191 ms |
| Search, exact name | 0.001 ms p50 |
| Refs | 0.152 ms p50 |
| Context, task-only | 1.25 ms p50 |
| Context, task-only | 1.31 ms p95 |

The engine targets were index 1M LOC < 10 s, search < 1 ms, refs < 5 ms and
context < 10 ms. The task-only micro numbers meet them on this corpus. A
diff-aware context request adds git + cdiff work and is not represented by this
row; do not quote it as the diff-aware number.

## Thread scaling

Measured with `alain --threads N bench --repo /tmp/alain-1m ...`, one run per
thread count on the M1 Pro. Cold indexing and task-only context are p50 of the
timed context samples.

| Threads | Cold index | Context p50 |
|---:|---:|---:|
| 1 | 7,749 ms | 7.99 ms |
| 2 | 4,239 ms | 4.17 ms |
| 4 | 2,358 ms | 2.16 ms |
| 8 | 1,188 ms | 1.29 ms |
| 10 | 1,166 ms | 1.22 ms |

Indexing is file-sharded: each worker reads and parses a file, then a second
parallel pass scans identifiers against the global name table. Context task
matching and history search use fixed-size shards and local top-K merges; the
merge is deterministic. Above ten threads the machine has no more cores to give.

## Alain repository

At v0.1 (50 files, 1,148 declarations, 14,822 references):

| Measurement | Result |
|---|---:|
| Cold index | 43 ms |
| Search, exact name | 0.014 ms p50 |
| Refs | 0.819 ms p50 |
| Context, task-only | 0.62 ms p50 |

## Reproduce

```bash
cargo build --release -p alain
./target/release/alain bench --repo . --iterations 30 --json

python3 bench/generate_synthetic.py /tmp/alain-1m 1000
./target/release/alain bench --repo /tmp/alain-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

CI runs the repository benchmark on every push and uploads its JSON as an
artifact. CI timings are a smoke signal, not the baseline above.

## What is not measured yet

The agent-level harness (tool calls, prompt/completion tokens, wall-clock,
success and false negatives on 20 real tasks) is not implemented. The
`bench/README.md` describes the planned design. Until then, Alain makes no
agent-level token or latency claim.

Full `alain when --all` semantic-history indexing has not been benchmarked end
to end. The semantic-history numbers below cover path-scoped builds and cached
no-path queries only; do not extrapolate `--all` from the 893 cached commits.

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

## Large-history calibration

One large production monorepo. History reader measurements use Git 2.98.0.

- 94,976 commits on `HEAD`; **157,610 unique commits** across 2,982 refs
  (275 branches, 1,987 remotes, 721 tags, 0 local PR refs);
- **23,320 GitHub PRs**;
- current tree: 10,049 candidates → 9,968 indexed, 76,901 symbols, 2,120,423
  references, 1,575 ms, 103 MB index;
- local PR inference found 20,342 unique PR numbers from commit messages
  (from 29,097 merge-PR subjects and 1,083 squash-style subjects), about 87% of
  the GitHub PR count. The remaining PRs, including open ones, require
  `--fetch-prs`;
- history chunking on a 10,000-commit sample:

| Reader | Time |
|---|---:|
| one `git log --name-status -M` process | 4.53 s |
| ten `git log --no-walk=unsorted --stdin` chunks | 0.99 s |

The single process is the baseline; ten chunk processes use the 10-core machine
and run the same diff work. Chunking is applied at 4,096+ commits.

The full local build (`alain index --full --threads 10`, no GitHub fetch) then
completed in:

- tree: 2,646 ms (9,968 indexed files, 76,901 symbols, 2,120,423 references,
  1,228,502 lines; 102.8 MB index);
- history: 11,784 ms for 157,610 commits (347.6 MB history index, 20,342 inferred
  PRs, 79,666 changed files);
- total engine time: 11,792 ms; process wall 14.06 s;
- 10 threads, 1.5 GB peak RSS.

The tree/history overlap and the dedicated history pool matter here: with the
history chunks competing for the same Rayon pool, the tree phase stretched to
9.5 s and reported a misleading reference-scan ETA. Giving the history chunks
their own pool brought the tree phase back to 2.6 s and the total to 11.8 s.

## Semantic-history calibration

The same 157,610-commit monorepo was used for the incremental `when` cache.
Numbers below are anonymized aggregates; no project or file names are included.

- history index rebuild: 157,610 commits across 2,982 refs; engine summary
  10,512 ms, 17.73 s process wall (63.0 s user, 7.3 s sys), 348 MB
  `.alain/history.bin`; 20,342 inferred PRs;
- first path-scoped semantic query on a high-churn 5,437-line TypeScript file
  with 384 direct commits: 69.08 s process wall (488.7 s user, 17.1 s sys);
  893 commits semantically indexed after following 66 rename path aliases and
  one cross-file move round, with 489 merge commits skipped and 229 changed
  file occurrences in languages without condition extraction; the resulting
  `.alain/semantics.json` was 7.1 MB; 5 condition events and 2 introductions
  matched;
- warm query for the same path before history format 3: 5.58 s process wall,
  0 commits processed;
- cached no-path query before history format 3: 4.25 s process wall, 893 of
  157,610 history commits searched and the partial scope stated in coverage.

Before format 3, the warm cost was dominated by decoding the 348 MB history
index. Format 3 keeps a compact header, separate commit metadata and file-change
records, addressable path records with rename edges, and a trailing directory.
A warm path query reads only the directory, selected path records and candidate
metadata/PR records; full history searches and `--all` still load every record.
Semantic history is incremental and does not reparse commits already in the
cache. Merge commits are skipped semantically so a change from a merged branch
is attributed to the branch commit once. Cross-file move expansion has a
path/round cap and reports when it stops. These numbers are indexing and query
cost only, not a token-savings claim.

### Lazy history reads

Measured on the same 10-core M1 Pro and the same 157,610-commit reference clone
on 2026-12-23. The clone had no working-tree checkout; the semantic cache was
warm with 1,227 cached commits for one path. Values are medians of three
process-wall runs.

| History binary | File size | Directory | Warm `when` | Full `history status` |
|---|---:|---:|---:|---:|
| v0.2.0 (format 2) | 364 MB | — | 0.757 s | 1.75 s |
| format 3, final | 402 MB | 9.9 MB | 0.054 s | 1.88 s |

The warm query output was identical between the runs. Full `history status`
still materializes every record, so its time is expected to remain roughly flat.
The earlier 5.58 s warm figure was recorded on the release high-churn path; it is
not a direct same-run comparison to this remeasurement.
