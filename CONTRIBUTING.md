# Contributing

Prost is a local-first developer tool. Small, deterministic, well-covered
changes beat big speculative ones.

## Setup

```bash
cargo build --workspace
cargo test --workspace
```

The minimum supported Rust version is 1.87. Semantic parsing and diffing use the
cdiff crates from crates.io (`sd-core`, `sd-lang`, `sd-git`, `sd-engine`, MIT);
see [LICENSES/cdiff.txt](LICENSES/cdiff.txt).

## Checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Also run the micro benchmark if you touch indexing, ranking or reference
lookup:

```bash
cargo run --release -p prost-cli -- bench --repo . --iterations 30 --json
```

## Rules

- The default engine path must stay local: no network requests, no LLM calls,
  no embedding service and no hidden fetch for PR refs. The sole exception is
  the explicit `--fetch-prs` history path; it must stay opt-in.
- Every context item must have reasons. Every context/refs/impact/explain/search
  response must carry coverage.
- A fixed index + request must be deterministic. Do not let hash iteration order
  reach output.
- Token budgets are estimated, never silently exceeded; omitted items are
  reported.
- Reference semantics are lexical. Do not describe them as type-aware.
- Parser and semantic-diff changes belong upstream in cdiff; bump the crates.io
  dependency after the upstream release. Do not fork parser semantics here.
- Add tests for new ranking behaviour, revision resolution and coverage. Tests
  use temporary git repositories and must not require network access.

## Adding a language

1. Add or update the adapter in cdiff upstream and publish a cdiff release.
2. Bump the `sd-core`/`sd-lang` dependency versions in Prost.
3. Update the capability matrix/docs in cdiff and Prost if the disclosure changed.
4. Run the full workspace tests and a cold-index benchmark.

## Benchmarks and claims

Publish what is measured. Include corpus, hardware, command and raw JSON. Do not
mix engine-only timings with process wall-clock, and do not claim agent-level
savings until the macro harness has measured them.

Ranking changes must also keep or deliberately update the reviewed canary pack:

```bash
cargo test -p prost-engine --test canary
# only after review:
PROST_BLESS_CANARY=1 cargo test -p prost-engine --test canary
```

The next release is gated by the evaluation in
[docs/evaluation.md](docs/evaluation.md), not by feature count.

## License

By contributing you agree that your contributions are licensed under the MIT
License, the same license as the project.
