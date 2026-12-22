# Evaluation

Alain is not optimized for a token score. The useful question is whether an
agent can be **right** about a long-lived codebase: which code matters, why it
exists, who has touched it, and what a change will affect.

A faster context pack that misses the reason or the owner is worse than a
careful search. The evaluation therefore tests evidence and coverage before it
tests efficiency.

## What to measure

### Correctness

- **Needed evidence.** For a historical change, does `why` return the commit,
  author and pull request that explain it? Does `owners` return the CODEOWNERS
  rule and the people with real history on the path?
- **False negatives.** Did the answer omit a relevant declaration, file, commit
  or owner?
- **Provenance.** Is every claim tied to a commit, CODEOWNERS rule, source file
  or coverage note rather than an unsupported summary?
- **Evidence strength.** Are confirmed, lexical, inferred and unknown relations
  labelled per item, and does no lexical name match masquerade as resolved?
- **Coverage.** Does the answer say what was not indexed, what history is not
  available and what scope the result covers?
- **Determinism.** The same repository snapshot and request must produce the same
  answer, and a reviewed canary must move only when the change is reviewed.
- **Staleness.** `why` and `owners` read local git/CODEOWNERS state; after an
  edit or history change, the next call must not present stale notes as current.

### Efficiency, second

Tool calls and tokens matter, but they are a consequence of correctness. Alain
makes no ÷2 claim. An agent-level token comparison is useful only after the
memory answers are trustworthy. A prior small comparison did not establish a
gain and is not used as a product claim.

## Evaluating the memory layer

The useful test is offline and can run without an LLM:

1. Pick historical changes with known commits and PRs.
2. Ask `alain why <path|symbol>` and `alain owners <path>` for the parent state.
3. Check the returned commit/PR/owner evidence against the actual history and
   CODEOWNERS, plus a human annotation of what was needed.
4. Record omissions, false evidence and missing coverage.

The canary pack for the original context path remains checked by `cargo test`:

```bash
cargo test -p alain-engine --test canary
```

A canary is a regression alarm for a reviewed pack, not a quality score.

## Current status

| Gate | Status |
|---|---|
| Tree index, refs, impact and coverage | implemented and tested |
| Full local history index | implemented and tested |
| CODEOWNERS + git authors | implemented as `alain owners` |
| Why-history with commits, authors and inferred PRs | implemented as `alain why` |
| Confirmed / lexical / inferred / unknown evidence | implemented across responses |
| PR descriptions and review conversations | implemented via `alain history index --fetch-prs` |
| Adversarial evidence scenarios | 12 release gates in [adversarial.md](adversarial.md) |
| Correctness benchmark over historical changes | next |
| Agent-level token comparison | not a product claim |
| Incremental watcher | `alain watch` reparses changed files and reloads the MCP index |

The [adversarial scenarios](adversarial.md) are the evidence release gates:
same-name collisions, lexical comments/strings, high-relevance lexical items,
raw diffs, unparsed files, inferred PRs, missing history indexes, missing
CODEOWNERS, paths without history, absent symbols and declarations with no known
callers. The next evaluation work is a correctness benchmark over historical
changes, not another token-speed benchmark. Until that exists, the evidence is
the local coverage and the reviewed tests; the agent-level claims remain open.
