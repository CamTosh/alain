# Benchmarks

Two layers, because "faster" needs a denominator.

## Micro (implemented, v0.1)

`alain bench` measures after a warm index is in memory:

- cold index: parallel parse + reference scan from the working tree;
- search: 30 timed lookups by default;
- refs: 30 timed reference lookups;
- context: 30 timed task-only packs (`--rev`/`--diff` adds git and cdiff work
  and is measured separately).

Run on any repository:

```bash
cargo build --release -p alain
./target/release/alain bench --repo . --iterations 30 --json
```

Generate the deterministic ~1M-line corpus:

```bash
python3 bench/generate_synthetic.py /tmp/alain-1m 1000
./target/release/alain bench --repo /tmp/alain-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json

# thread scaling
./target/release/alain --threads 4 bench --repo /tmp/alain-1m --iterations 10 \
  --query computeScore_500_1 --task "update computeScore_500_1" --json
```

## Full semantic-history calibration (implemented)

`alain when --all` is measured as a cold full pass, not extrapolated from a
path-scoped cache. Start from a format-3 history index and no
`.alain/semantics.json`, then run:

```bash
cargo build --release -p alain
./bench/semantic_history_calibration.sh <monorepo> "<representative condition>" \
  /tmp/alain-semantic-calibration
```

The query and repository path are arguments; they are never written to the
repository. The script records the JSON response, the rate-limited progress
trace and `/usr/bin/time -l` (macOS; `-v` on Linux) into the output directory
outside the repository. `--all --limit 0` is deliberate: every history commit
is indexed and no event list is capped by the query limit. See
[../docs/benchmarks.md](../docs/benchmarks.md#full-semantic-history-calibration)
for the measured numbers and the warm and incremental commands.

## Macro and quality (next gate, v0.2)

The product proof is an agent, not a microbenchmark. The macro harness will run
the same 20 tasks against two harness configurations:

1. baseline: `grep` + `read` + `git diff`;
2. context: the same harness with `alain` MCP tools.

It will record tool calls, prompt/completion tokens, wall-clock, files read, task
success, false negatives, noise, staleness and files-read-to-diff ratio. The
benchmark corpus, task list and runner belong in this repository and run in CI.
v0.1 ships the micro layer and a reviewed canary pack only; it does not claim
agent-level results it has not measured. The metric definitions and gates are
in [../docs/evaluation.md](../docs/evaluation.md).
