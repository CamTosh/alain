# Evaluation

Two objectives, kept separate:

- **Alain Retrieval Benchmark** — is the context Alain returns relevant,
  complete, provenanced and affordable? This is offline and deterministic, with
  no LLM. The first pilot lives in [retrieval/README.md](retrieval/README.md).
- **Alain Agent Benchmark** — does Alain make a coding agent better at resolving
  tasks while using fewer tokens, tool calls and wall-clock time? This is not
  implemented yet.

External references stay external:

- [benchmarks/README.md](benchmarks/README.md) contains the ContextBench and
  SWE-Explore adapters. They keep their own methodology and limits and are not
  the product benchmark.
- [canary/README.md](canary/README.md) is the reviewed context-pack regression
  alarm, not a quality score.
