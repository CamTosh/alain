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

Full `alain when --all` semantic-history indexing was attempted at scale in
the calibration below. It did not complete, so it remains an explicit partial
measurement rather than a proved end-to-end result. The semantic-history
numbers in the preceding sections cover path-scoped builds and cached no-path
queries only; do not extrapolate `--all` from the 893 cached commits.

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

## Full semantic-history calibration

Measured on the same 157,610-commit reference monorepo on 2026-12-23 with the
release build from `main` at `5b98a1e7d67c0c946e7b67017516fa65220075aa` (Alain
0.2.0, history format 3, semantic store version 1), 10 worker threads.

Hardware and versions: Apple M1 Pro, 10 cores (8 performance, 2 efficiency),
32 GB RAM, macOS 26.5.2 (25F84), Rust 1.87.0, Git 2.98.0, cdiff (`sd-*`) 0.3.3.
The host was on battery with Low Power Mode enabled. It slept for 1,002 s during
the `--all` attempt; the recorded process wall time includes that sleep.

Before the semantic measurement the history index was rebuilt with this binary:
157,610 commits, 2,982 refs, 45,812 merges, 20,342 inferred PRs; 12.72 s wall
(57.95 s user, 7.40 s sys), 1.12 GB peak RSS, 402,938,135 B (402.9 MB)
`.alain/history.bin`.

The semantic cache was cold (`.alain/semantics.json` absent). The `--all`
command was:

```bash
TARGET=/path/to/large-monorepo
QUERY='<representative condition expression>'
/usr/bin/time -l -o /tmp/alain-when-all.time \
  ./target/release/alain --threads 10 when "$QUERY" --all --limit 0 \
  --format json --repo "$TARGET" > /tmp/alain-when-all.json \
  2> /tmp/alain-when-all.progress.log
```

The query and raw logs are private and kept outside the repository. The
`--no-progress` flag silences only the progress trace; the recorded run kept it
enabled so it could be monitored. `bench/semantic_history_calibration.sh`
wraps the same command.

### Full pass: partial, not proved

The pass did **not** complete. It processed **155,911 of 157,610** history
commits (98.9%) and then stopped making progress in its last 1,699 commits.
Sampling the live process twice (at 155,905 and 155,911 commits) showed it
inside `similar::algorithms::compact::shift_diff_ops_down`, called from
`sd_core::control::diff_control_nodes` via `sd_engine::Engine::diff_git` —
cdiff's condition-diff matcher, not git I/O. It stayed there for more than ten
minutes before the run was terminated with SIGTERM.

- process wall **3,954.55 s** (65m54.55s), including 1,002 s of host sleep; the
  process's own progress clock read 34m26s at the last completed commit;
- user **8,305.45 s**, sys **4,086.38 s**;
- peak RSS **4,105,273,344 B (4.11 GB)**;
- no `.alain/semantics.json` was written. The store is saved once after all
  commits are processed, so an interrupted pass leaves no cache to resume and a
  partial cache size cannot be reported;
- no coverage object was returned, so commits-with-deltas, condition coverage,
  unsupported-language counts, event/truncation totals and introductions for
  the full pass are unavailable. No errors or panics were printed before
  SIGTERM; the exit status was 143 and the last reported ETA (23 s) was
  invalid.

The history index itself reports 45,812 merges and 20,342 inferred PRs (0
GitHub-fetched PRs).

A path-scoped cold pass on the same target succeeded as a scale fallback. A
representative 5,437-line TypeScript file with 66 rename aliases and one
cross-file move round produced 893 semantically indexed commits (489 merge
commits skipped, 0 unavailable, 229 unsupported-language file occurrences). It
took **11.24 s** wall (72.86 s user, 13.43 s sys), **436,568,064 B** peak RSS and
wrote a **7,490,819 B** semantic cache. Its condition deltas: 8,690 exact
condition deltas (3,736 stored), 10,973 declaration/field deltas (6,563 stored),
2,386 condition add records and 2,542 symbol add records; 17 of its commits had
truncated lists; 318 condition records were ambiguous; condition language:
TypeScript only. (The 69.08 s path run in the preceding section predates this
calibration; this run followed an aborted `--all` pass with warm OS caches and
is not a like-for-like comparison.)

```bash
/usr/bin/time -l -o /tmp/alain-when-path.time \
  ./target/release/alain --threads 10 when "$QUERY" --path "$P" --limit 0 \
  --format json --repo "$TARGET" > /tmp/alain-when-path.json
```

### Warm and incremental

Three fresh-process runs against the 893-commit path-scoped cache (median):

| Query | Wall | Peak RSS | Commits processed |
|---|---:|---:|---:|
| `when "$QUERY" --path "$P"` | 0.73 s | 242 MB | 0 |
| `when "$QUERY"` (no path) | 0.08 s | 90 MB | 0 |

The no-path response says explicitly that only 893 of 157,610 history commits
were searched. A `history status` fresh process took 1.56 s and 1.20 GB peak
RSS to load the 402.9 MB format-3 history index. Every `when` invocation is a
fresh process, so these numbers include loading the 7.5 MB semantic store (and,
for `--path`, the path directory records). The warm commands were:

```bash
/usr/bin/time -l -o /tmp/alain-when-path-warm.time \
  ./target/release/alain --threads 10 when "$QUERY" --path "$P" --limit 0 \
  --no-progress --format json --repo "$TARGET" > /tmp/alain-when-path-warm.json
/usr/bin/time -l -o /tmp/alain-when-nopath-warm.time \
  ./target/release/alain --threads 10 when "$QUERY" --limit 0 --no-progress \
  --format json --repo "$TARGET" > /tmp/alain-when-nopath-warm.json
```

For the incremental check a temporary commit added one new file/condition,
`alain history index` rebuilt the index (10.10 s wall, 1.13 GB peak RSS,
157,611 commits) and the path query processed exactly that one commit: 0.72 s
wall, 231 MB peak RSS, `commits_processed=1`, 894 semantically indexed commits,
cache saved. The next run processed 0 commits (0.67 s). HEAD, branch, history
index and semantic cache were restored afterwards.

### Correctness sample

Six condition histories were checked against `git log -S`, `git show`/`git diff`
and `alain changed` (cdiff): 59 events, 25 introduction records and 28 distinct
commits. The five main queries covered long histories, removals and moves,
same-text conditions in different branches, inferred squash PRs, and a
rename/move path with 66 aliases. The sixth is a merged-branch attribution
case.

- 59/59 events matched a condition record in `alain changed <commit>` with the
  same change and old/new expression; the expression was on the expected side
  of the git diff in all 59.
- For each of the five main queries, the first commit from `git log -S <expr>`
  was one of the report's introduction commits. Three introductions in the long
  history were ambiguous and therefore `unknown` evidence, not confirmed
  introductions.
- Rename/move: the path query resolved 66 path aliases, followed one cross-file
  move round, hit the documented path/move cap, and said so in coverage; the
  rendered conditions kept their chains across the moves.
- PR evidence: 12 events carried an inferred-squash PR, all matching the
  `(#N)` in the commit subject and carrying the squash body as description.
  The index was built without `--fetch-prs` (0 GitHub PRs), so no review
  comments exist in this measurement.
- Merge attribution: the merge commit's `changed` output contains the condition
  add, and the branch commit is an ancestor only of its second parent. `when`
  reports the branch commit's introduction once, skips the merge, and its
  coverage notes the 27 skipped merges for that path.
- Ambiguity: 7 of 59 sampled events were `ambiguous` with `unknown` evidence
  (`duplicate_signature` / `multiple_move_candidates`); one query reported
  three same-text histories separately rather than merging them.
- Unsupported language: a SQL `WHERE` condition with four `git log -S` commit
  hits returned `not_found` and 0 events, while coverage reported 9
  unsupported-language file occurrences across 16 considered commits. The
  condition is visibly uncovered, not presented as absent.
- False negative found: comparing each query with `git log -S` found five
  removal events in two commits that `when` did not return (four of the five
  sample queries). Those commits have 1,039 and 764 condition changes; the
  cache stores at most 100 and sets `lists_truncated`. `when` previously
  reported only its response event cap (`events_truncated=false`) and did not
  expose this per-commit truncation. We added
  `coverage.truncated_commits_considered` plus a note; on this 893-commit
  cache it reports 17 commits. The missing events remain: the cap is unchanged.
  The adversarial suite covers the coverage flag.

### What this does and does not prove

The 10-year-monorepo case is **partially proved**. The history index builds at
this scale in 12.72 s, a path-scoped cold semantic pass completes in 11.24 s,
and warm path/no-path queries over its 893-commit cache answer in under a
second with explicit coverage. The full `when --all` promise is **blocked** by
the cdiff condition-diff cost on a small tail of commits: the cold pass reached
98.9% and never returned, and because the cache is saved only at the end, no
partial semantic cache exists. Its full-run duration, cache size and coverage
are unknown and are not extrapolated from the path-scoped cache.

Known limits that remain: condition extraction is TypeScript/JavaScript/TSX-only
(229 unsupported-language file occurrences in the path-scoped scope, made
visible in coverage); merge commits are skipped semantically and attributed to
the merged branch commit; the local index has 20,342 inferred PRs and no
authoritative GitHub PR descriptions or review comments; path/move expansion is
capped at 64 paths and 8 rounds and reports when it stops; per-commit lists are
capped at 100 conditions and 100 declarations (17 considered commits in the
893-commit cache are truncated, causing the measured false negatives above);
shallow history was not exercised on this full clone (the adversarial test
keeps the `unknown` introduction behaviour); and every fresh `when` process
loads the whole semantic JSON, so a successful full cache would also need a
measurement of that load cost. Nothing here is a token-savings claim.
