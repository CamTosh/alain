# External retrieval benchmarks

These adapters run public code-retrieval benchmarks against Alain's `context`
surface. They measure one thing: given an issue and a repository snapshot, are
the regions Alain ranks the ones a human or a successful repair trajectory
actually needed?

This directory is the **external reference** set. The native Alain Retrieval
Benchmark lives in [../retrieval/README.md](../retrieval/README.md); do not use
these reference scores as the product's primary retrieval result.

That is narrower than an agent benchmark. The harnesses:

- make one `alain context` call per issue with `--no-diff`;
- use no LLM, no patch generation and no issue-resolution score;
- do not build the history index or call `why`/`owners`;
- delegate every metric definition to the upstream benchmark.

Agent outcome and historical understanding are separate levels. ContextBench
and SWE-Explore are the retrieval starting points; CodeScaleBench and
SWE-ContextBench are not wired yet.

## Shared behaviour

Build the CLI once:

```bash
cargo build --release -p alain
```

Every request pins the budget, item cap and item length, and asks Alain to
exclude tests when requested. Other settings still come from a repository-local
`.alain.toml` if the benchmark checkout happens to contain one; the public
snapshots here do not. The effective values are recorded in `summary.json`. The
first context call on a snapshot also builds the tree index; that cost is
included in `mean_context_elapsed_ms_including_index`. Context packs are
deterministic, but `--threads` can change timings.

Both runners support:

- `--limit N` and `--instance ID` for smoke runs;
- `--resume` to skip instances already in `predictions.jsonl`;
- `--workers N` for parallel snapshots; calls sharing one checkout are locked;
- `--save-context` to retain the full response in `contexts.jsonl`;
- `--skip-generate` / `--skip-score` to score an existing prediction file or
  generate without scoring.

`--resume` checks `manifest.json`. A different budget, item cap, binary content
(SHA-256), dataset content/path or issue source is an error, not a silent mix of
configurations. Use a fresh `--out` directory to compare configurations.

## ContextBench

ContextBench scores files, definitions, spans and lines that a trajectory read
while solving an issue. A one-shot Alain response becomes one trajectory step.
`EditLoc` is deliberately omitted: this harness never predicts an edit, and
ContextBench would otherwise fall back to the gold patch for that metric.

### Setup

The union of the optional dependencies is in
[requirements.txt](requirements.txt); install only the parts you use.

```bash
git clone https://github.com/EuniAI/ContextBench.git /tmp/ContextBench
python3 -m venv .venv-bench
.venv-bench/bin/pip install pyarrow "tree-sitter-language-pack==0.7.2"
```

The pinned `tree-sitter-language-pack` is the version whose `get_parser` API
matches ContextBench's fallback. Newer 2.x releases removed that entry point.
On Python below 3.12 the upstream `tree-sitter-languages` requirements may be
used instead; check ContextBench's `requirements.txt` for the version you
check out. The adapter aliases ContextBench's `c_sharp` language name to the
language pack's `csharp`; without that alias, tasks whose gold or predicted
context touches a C# file fail symbol extraction even though the prediction is
valid.

### Run

```bash
.venv-bench/bin/python eval/benchmarks/contextbench.py \
  --alain target/release/alain \
  --gold /tmp/ContextBench/data/full.parquet \
  --contextbench /tmp/ContextBench \
  --cache /tmp/alain-bench/contextbench/repos \
  --out /tmp/alain-bench/contextbench/results \
  --limit 5
```

Drop `--limit` for the full 1,136 instances. `--gold` must be a ContextBench gold
file that also exposes `instance_id`, `repo_url`, `base_commit` and
`problem_statement`; the upstream checkout is used to materialise each base
commit. Prediction records are written in ContextBench's unified trajectory
format, so their `final`/`trajectory` metrics can also be reproduced by
ContextBench itself (ignore its EditLoc fallback, which assumes a predicted
patch).

Outputs under `--out`:

- `predictions.jsonl` — one unified trajectory per instance plus Alain's
  coverage/token/time metadata;
- `errors.jsonl` — checkout, empty-issue or context failures;
- `manifest.json` — the pinned configuration;
- `results.jsonl` — per-instance `final` and one-step `trajectory` metrics;
- `summary.json` — micro-average final metrics, one-step AUC, and breakdowns by
  `source` and `language`;
- `evaluate.log` — the upstream evaluator's per-instance detail;
- `contexts.jsonl` — full packs when `--save-context` is passed.

Because there is one step, ContextBench's trajectory AUC equals final coverage
and its redundancy is zero. Read those fields as a restatement of the pack, not
as evidence about an exploration process.

## SWE-Explore

SWE-Explore expects a ranked list of `(path, start, end)` regions for an issue.
That is the closest public interface to Alain's item list. The adapter emits
Alain's items in score order and evaluates at `--top-k` (default `5,10,20`);
the item cap is set to the largest requested `top_k`, while the token budget
still applies.

The public benchmark file does not include issue text or a base commit, so the
first step resolves both from the upstream SWE-bench datasets:

```bash
python3 -m venv .venv-bench
.venv-bench/bin/pip install datasets

# Optional smoke fetch; --bench is downloaded when omitted.
HF_HOME=/tmp/alain-bench/hf \
.venv-bench/bin/python eval/benchmarks/prepare_swe_explore.py \
  --out /tmp/alain-bench/swe-explore \
  --fetch-repos --instance pydata__xarray-4629 --limit 1
```

This writes `bench.final.public.jsonl` (when `--bench` is omitted),
`issue_map.json`, `commit_map.json`, `repo_map.json`, and with `--fetch-repos`
the snapshots under `repos/<instance_id>`. The helper resolves the 848 public
instances from SWE-bench Verified, SWE-bench Pro's `default`/`v1` configs and
SWE-bench Multilingual. Downloading every archive is large; start with one
instance or a small batch.

Clone SWE-Explore for its `eval.py`:

```bash
git clone https://github.com/Qiushao-E/SWE-Explore-Bench.git /tmp/SWE-Explore-Bench
```

Then run:

```bash
.venv-bench/bin/python eval/benchmarks/swe_explore.py \
  --alain target/release/alain \
  --bench /tmp/alain-bench/swe-explore/bench.final.public.jsonl \
  --swe-explore /tmp/SWE-Explore-Bench \
  --repos /tmp/alain-bench/swe-explore/repos \
  --issue-map /tmp/alain-bench/swe-explore/issue_map.json \
  --out /tmp/alain-bench/swe-explore/results
```

The issue text is passed verbatim; this harness does not strip HTML comments or
issue-template boilerplate. The snapshots are GitHub archives without `.git`;
the runner adds an empty git repository in each snapshot so Alain can resolve a
repository root, but no history is available and no history index is built.
Archive extraction skips unsafe members such as an absolute symlink (Jekyll has
one pointing at `/etc/passwd` in a test fixture) while keeping the rest of the
snapshot, instead of failing the whole repository.

Outputs under `--out`:

- `predictions.jsonl` — ranked regions plus Alain metadata;
- `errors.jsonl` — missing snapshot, missing issue or context failures;
- `manifest.json` — the pinned configuration and dataset locations;
- `results/alain/top<k>.jsonl` — rows in SWE-Explore's result format;
- `summary.json` — mean metrics per `top_k` and a breakdown by benchmark
  `dataset` (`verified`, `pro`, `multilingual`);
- `score_errors.jsonl` — instances the upstream evaluator could not score;
- `contexts.jsonl` — full packs when `--save-context` is passed.

SWE-Explore's line-level metrics score the lines in each emitted region. A
region truncated by Alain's item length cap or omitted by the token budget is
not credited.

## Tests

The harness units do not need benchmark data, a model or network access:

```bash
python3 -m unittest discover -s eval/benchmarks/tests -v
```

They cover the command contract (including `--no-diff` and explicit budgets),
region/trajectory conversion, manifest enforcement, row selection and snapshot
handling.

## Interpreting runs

- Do not compare runs across different budgets, item caps or model versions;
  the manifest exists for that reason.
- Publish per-category results. ContextBench has human annotations, so
  source/language breakdowns matter. SWE-Explore labels come from successful
  repair trajectories and carry dataset/model provenance in the benchmark row.
- A retrieval score is not an agent score. These adapters make no claim about
  issue resolution, tool calls or end-to-end latency.
- No benchmark results are published as a product claim yet. These harnesses
  make the measurement reproducible first.

## Next level

The remaining gaps are explicit:

1. **Historical understanding** — evaluate `why`, `owners` and history search on
   known commits and PRs, including whether provenance is cited and unknowns are
   declared.
2. **Agent outcome** — run the same tasks with and without Alain, same model and
   harness, and publish resolution rate, tokens, tool calls and false claims by
   category.
3. **CodeScaleBench / SWE-ContextBench** — adapters for enterprise-scale and
   cross-PR memory tasks after the retrieval baseline is stable.
