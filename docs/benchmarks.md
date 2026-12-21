# Benchmarks

See [bench/README.md](../bench/README.md) for commands and the corpus
generator. This page records the v0.1 baseline.

## Environment

- Apple M1 Pro, 10 cores, 32 GB, macOS 26.5.2.
- Release build (`cargo build --release -p ocell`).
- Warm in-memory index for the query rows.
- 2026-12-21.

## Synthetic corpus

`bench/generate_synthetic.py /tmp/ocell-1m 1000`:

- 1,000 TypeScript modules plus a shared module;
- 1,042,003 lines;
- 40,001 declarations;
- 81,001 indexed identifier sites;
- every function calls a shared `cacheGet`.

| Measurement | Result |
|---|---:|
| Cold index + persist | 1,138 ms |
| Search, exact name | 0.001 ms p50 |
| Refs | 0.138 ms p50 |
| Context, task-only | 7.87 ms p50 |
| Context, task-only | 7.94 ms p95 |

The engine targets were index 1M LOC < 10 s, search < 1 ms, refs < 5 ms and
context < 10 ms. The task-only micro numbers meet them on this corpus. A
diff-aware context request adds git + cdiff work and is not represented by this
row; do not quote it as the diff-aware number.

## Ocell repository

At v0.1 (190 files, 3,279 declarations, 43,743 references):

| Measurement | Result |
|---|---:|
| Cold index | 87 ms |
| Search, exact name | 0.013 ms p50 |
| Refs | 0.766 ms p50 |
| Context, task-only | 0.99 ms p50 |

## Reproduce

```bash
cargo build --release -p ocell
./target/release/ocell bench --repo . --iterations 30 --json

python3 bench/generate_synthetic.py /tmp/ocell-1m 1000
./target/release/ocell bench --repo /tmp/ocell-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

CI runs the repository benchmark on every push and uploads its JSON as an
artifact. CI timings are a smoke signal, not the baseline above.

## What is not measured yet

The agent-level harness (tool calls, prompt/completion tokens, wall-clock,
success and false negatives on 20 real tasks) is not implemented. The
`bench/README.md` describes the planned design. Until then, Ocell makes no
agent-level token or latency claim.
