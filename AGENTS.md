# Alain for coding agents

If you are an agent working in a repository with Alain available, use it before
reading code.

## Before you edit

Call `context` with the task, a revision or an inline diff. MCP tools default
to JSON; pass `format: "toon"` when token cost matters, or `format: "text"` for
the human renderer.

On first use of a repository, `alain index --full` builds the current tree and
full commit history, infers PRs from merge/squash commit messages, and prints
one combined summary. Add `--fetch-prs` only when authoritative GitHub PR
metadata is needed; it is network-bound and slow on PR-heavy repositories. Index
commands print live steps and ETA on stderr; add `--no-progress` when capturing
logs or structured stdout.

```json
{"task": "fix retry billing", "budget": 8000, "rev": "HEAD"}
```

or, from a shell:

```bash
alain context "fix retry billing" --json
```

Read the returned declarations first. Use `refs` or `impact` before changing a
signature. The `reasons` array is the evidence: changed declaration, call site,
test, task match or diff hunk. Every reason has a parallel `reason_evidence`
strength; item and response evidence labels are **confirmed**, **lexical**,
**inferred** or **unknown**. A lexical reference is a name match, not a
resolved declaration.

## While you work

- `search` is exact-first. Query a declaration name or qualified name for a
  hash-map lookup; use a partial query only when exact lookup has no result.
- Do not treat a missing reference as proof. Read `coverage` and the warning
  that references are lexical.
- If a changed file appears in `coverage.unparsed_changed_files`, do not claim
  the pack covers it.
- After editing files, call the MCP `refresh` tool (or `alain index`) before the
  next context call. If `alain watch` is running it incrementally updates the
  index file, and the MCP server reloads it on the next call.
- `changed` and the context summary carry an additive `conditions` layer with
  old/new expressions, branch paths and `condition_coverage`. Condition
  extraction is TypeScript/JavaScript/TSX-only; read
  `condition_coverage.files_unsupported` and never treat an empty list as proof
  that no condition changed.
- For prior art, use `alain history search "<terms>"` after a history index has
  been built. `alain history index --fetch-prs` is the explicit network opt-in.
- For condition/field evolution, build the history index and use
  `alain when "<expression>" --path <file>` (or the MCP `when` tool). It reports
  introductions, later changes, commits, PR links and coverage. Without `path`
  only cached semantic commits are searched; `--all` indexes the rest. Merge
  commits are skipped semantically; ambiguous identities and unsupported
  condition languages are explicit unknown/coverage, not guesses.
- For rationale and ownership, use `alain why <path|symbol>` and
  `alain owners <path>`. History is file/path-level; owners are CODEOWNERS plus
  historical git authors, not a current team roster. Report their coverage.
- If PR memory matters, build the history index with `--fetch-prs`; it fetches
  PR descriptions and review/conversation comments. Never present inferred PR
  links or commit messages as reviewed rationale.

## Working on Alain itself

- Run `cargo test --workspace`, `cargo fmt --all --check` and
  `cargo clippy --workspace --all-targets -- -D warnings`.
- No network, LLM or embedding calls on the default engine path; the explicit
  `--fetch-prs` history path is the only network exception.
- Every response needs coverage; every context item needs reasons with evidence
  strengths.
- Never label a lexical name match as confirmed resolution.
- Keep evidence and relevance separate: `score` and ranking are relevance;
  evidence strength is reliability. Do not use evidence as a ranking score or
  ranking as evidence.
- Parser/diff behaviour belongs to the cdiff crates (`sd-*` from crates.io). Do
  not silently fork parser semantics; change cdiff upstream and bump the
  dependency.
- Correctness comes before efficiency. Do not add token-savings claims without
  evidence; the product claim is evidence, coverage and memory.
- Ranking changes must update or justify the reviewed canary pack in
  `eval/canary/retry_billing/`. Blessing a new canary is a reviewed diff, not a
  rubber stamp.
