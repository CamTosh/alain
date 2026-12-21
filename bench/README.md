# Benchmarks

Two layers, because "faster" needs a denominator.

## Micro (implemented, v0.1)

`prost bench` measures after a warm index is in memory:

- cold index: parallel parse + reference scan from the working tree;
- search: 30 timed lookups by default;
- refs: 30 timed reference lookups;
- context: 30 timed task-only packs (`--rev`/`--diff` adds git and cdiff work
  and is measured separately).

Run on any repository:

```bash
cargo build --release -p prost-cli
./target/release/prost bench --repo . --iterations 30 --json
```

Generate the deterministic ~1M-line corpus:

```bash
python3 bench/generate_synthetic.py /tmp/prost-1m 1000
./target/release/prost bench --repo /tmp/prost-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json

# thread scaling
./target/release/prost --threads 4 bench --repo /tmp/prost-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

## Macro and quality (next gate, v0.2)

The product proof is an agent, not a microbenchmark. The macro harness will run
the same 20 tasks against two harness configurations:

1. baseline: `grep` + `read` + `git diff`;
2. context: the same harness with `prost` MCP tools.

It will record tool calls, prompt/completion tokens, wall-clock, files read, task
success, false negatives, noise, staleness and files-read-to-diff ratio. The
benchmark corpus, task list and runner belong in this repository and run in CI.
v0.1 ships the micro layer and a reviewed canary pack only; it does not claim
agent-level results it has not measured. The metric definitions and gates are
in [../docs/evaluation.md](../docs/evaluation.md).
