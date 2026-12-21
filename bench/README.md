# Benchmarks

Two layers, because "faster" needs a denominator.

## Micro (implemented, v0.1)

`ocell bench` measures after a warm index is in memory:

- cold index: parallel parse + reference scan from the working tree;
- search: 30 timed lookups by default;
- refs: 30 timed reference lookups;
- context: 30 timed task-only packs (`--rev`/`--diff` adds git and cdiff work
  and is measured separately).

Run on any repository:

```bash
cargo build --release -p ocell
./target/release/ocell bench --repo . --iterations 30 --json
```

Generate the deterministic ~1M-line corpus:

```bash
python3 bench/generate_synthetic.py /tmp/ocell-1m 1000
./target/release/ocell bench --repo /tmp/ocell-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

## Macro (planned, v0.3)

The product proof is an agent, not a microbenchmark. The macro harness will run
the same 20 tasks against two harness configurations:

1. baseline: `grep` + `read` + `git diff`;
2. context: the same harness with `ocell` MCP tools.

It will record tool calls, prompt/completion tokens, wall-clock, files read, task
success and false negatives. The benchmark corpus, task list and runner belong
in this repository and run in CI. v0.1 ships the micro layer only and does not
claim agent-level results it has not measured.
