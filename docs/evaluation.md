# Evaluation

The product claim is not "the index is fast". The hypothesis is that an agent
with Prost reads less, calls fewer tools, spends fewer tokens and succeeds at
least as often as the same agent without it. This is **not yet a measured
result**; everything below exists to test it and make regressions visible.

## Gates

### Micro gates (engine health)

Already measured by `prost bench`:

- cold index of a 1M-line repository: < 10 s (currently ~1.3 s on M1 Pro with Low Power Mode enabled);
- exact search: < 1 ms;
- refs: < 5 ms;
- context pack, task-only: < 10 ms;
- no silent skips: every unsupported, oversized, binary or degraded file is
  reported;
- memory is bounded by the current tree and index, not by history;
- deterministic response for a fixed index and request.

These are gates, not the product. A fast wrapper around a bad pack is still a
bad pack.

### Quality gates (the part that fails quietly)

1. **False-negative rate.** Of the code an agent actually needed for a task, how
   much did the pack omit? The reference set is the final patch plus the files
   the agent read, annotated by a human. This is the most important number.
2. **Noise rate.** Of the items in a pack, how many did the agent never read or
   edit? Every noisy item is budget spent on the wrong code.
3. **Determinism.** Same repository snapshot, task, budget and selectors produce
   a byte-identical pack. Ranking changes must intentionally change a canary.
4. **Staleness.** After an edit, does the pack reflect it? v0.1 is an explicit
   snapshot: the caller must refresh. Measure correctness at 0 s, 1 s, 10 s and
   after the first tool round; do not hide stale results behind a warm cache.
5. **Coverage.** Parsed, degraded, unsupported and skipped files are carried in
   every response. "No reference found" is never presented as proof.
6. **Files-read-to-diff ratio.** How many files in the pack end up in the final
   patch or are read by the agent? This catches packs that look small but send
   the agent to irrelevant code.

### Macro gate

At least 20 real tasks, run twice with the same model, prompt, harness limits
and repository commit:

- **baseline:** `grep` / `rg` + file reads + `git diff`;
- **treatment:** the same harness with Prost's MCP tools (and ordinary reads
  still available).

Measure, per task and aggregate:

- tool calls;
- input and output tokens;
- wall-clock;
- task success (the repository's tests pass, or a human-accepted patch);
- false negatives, noise and files-read-to-diff ratio;
- per-arm variance across seeds/order.

Headline target: **÷2 tool calls and ÷2 tokens, no success-rate regression.**
Report confidence intervals and per-task results, not only means. The tasks,
pinned commits, calls, patches and scores live in the repository and run in CI.

## Canary packs

A ranking change can make a pack more useful or quietly worse. Every benchmark
task therefore has a reviewed pack snapshot:

- tasks and repository slices are pinned;
- the snapshot is a deterministic projection of the pack (item ids, paths, line
  ranges, reasons, scores, tokens, omission reasons and coverage);
- `cargo test`/the eval runner fails when a snapshot moves;
- updating a snapshot is a reviewed diff, never an automatic bless.

A canary proves a pack did not change unexpectedly. It does not prove the pack is
good. Quality still comes from task success and human annotation.

## Protocol adoption gate

The protocol is a draft until a **second independent harness** implements or
consumes it. Until then:

- MCP stdio is the reference transport and the compatibility surface;
- do not freeze a specification or a conformance program from a single
  implementation;
- collect schema and semantic feedback from real integrations instead.

## Current status

| Gate | v0.1 status |
|---|---|
| Micro timings | measured; see [benchmarks.md](benchmarks.md) |
| Determinism | automated test for context packs |
| Coverage ledger | implemented and tested |
| Canonical canary pack | reviewed pack in [eval/canary/retry_billing](../eval/canary/retry_billing/expected.json), checked by `cargo test` |
| False-negative / noise rates | not measured |
| Staleness under edit | known v0.1 limitation (manual refresh) |
| Agent-level macro arm | not implemented |
| Second independent harness | not yet |

## Falsification

If a harness cannot show fewer tool calls/tokens without a success drop on real
tasks, the useful part is not yet proven. In that case the next move is to
understand the task traces, not to add another protocol surface. The repository
should make that failure as easy to see as the success.
