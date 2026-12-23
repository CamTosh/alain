# Alain Context Protocol · v1

**Status:** draft, implemented by Alain v0.1. Do not freeze the specification
until a second independent harness consumes or implements it; MCP stdio is the
compatibility surface until then.
**Wire contract:** `alain.context/1` response structs.  
**Reference transport:** local MCP stdio (newline-delimited JSON-RPC 2.0,
MCP protocol version `2024-11-05`). CLI `--format` emits the same objects.

The protocol is intentionally narrow: ask what to read, get back the minimum
ranked set with reasons and coverage. It is not a search engine API, a model API
or a code-execution API.

## Transport

### MCP stdio

`alain mcp serve --repo <path>` reads one JSON-RPC 2.0 message per line on stdin
and writes one response per request/notification to stdout. Diagnostics go to
stderr only.

Supported methods:

- `initialize`
- `ping`
- `tools/list`
- `tools/call`

Tool calls return MCP content. The `text` is compact JSON by default; each
tool accepts `format: "json"` (default), `"toon"` (token-efficient) or `"text"`
(human-readable):

```json
{
  "content": [{ "type": "text", "text": "{...compact JSON...}" }],
  "isError": false
}
```

The server exposes thirteen tools: `context`, `search`, `refs`, `changed`,
`impact`, `explain`, `why`, `when`, `owners`, `history_status`,
`history_search`, `status`, `refresh`.

### CLI output

CLI commands default to human text. Every data command accepts
`--format text|json|toon`; `--json` remains a shorthand for `--format json`,
`agent` aliases TOON, and `human` aliases text. JSON and TOON print the same
structured response as the corresponding MCP tool. `alain context --json` is the
reference for third-party bindings. No HTTP endpoint is implemented in v0.1.

### Output formats

| Format | Surface | Meaning |
|---|---|---|
| `text` | CLI default, MCP opt-in | Human renderer. Not a stable parse target. |
| `json` | MCP default, CLI opt-in | Compact JSON of the typed response. |
| `toon` | CLI/MCP opt-in | Token-Oriented Object Notation of the same typed response, for model consumption. |

A structured query response (`context`, `refs`, `search`, `impact`, `explain`,
`why`, `owners`) is deterministic and includes its coverage ledger; index/status
summaries carry build metadata by design. The choice of encoding never changes
the context ranking, item set or reasons.

## Evidence strength

Every relation-bearing response carries an `evidence` summary:

```json
{
  "confirmed": 2,
  "lexical": 17,
  "inferred": 1,
  "unknown": 3,
  "legend": {
    "confirmed": "Direct parser, git, GitHub or CODEOWNERS record.",
    "lexical": "Identifier name match without scope or type resolution.",
    "inferred": "Heuristic link, such as a PR number parsed from a commit subject.",
    "unknown": "Not covered, unresolved or unavailable; read the coverage ledger."
  }
}
```

The four levels are deliberately distinct:

- **confirmed**: a parser declaration, git path-history record, GitHub metadata
  record or exact CODEOWNERS rule. It does not mean a code comment is true or a
  declaration is currently used.
- **lexical**: an identifier occurrence matched by name. References, callers and
  tests are lexical because Alain has no type or scope resolver. The same name
  in two modules can merge.
- **inferred**: a heuristic such as a PR number parsed from a merge/squash
  subject, a task match or a path-based link.
- **unknown**: not covered, not parsed, not resolved or not available. Read the
  coverage ledger and its skipped examples; an empty reference list is not proof.

Per-item labels: `DefinitionView.evidence`,
`RefView.evidence`, `ImpactFile.evidence`, `ContextItem.reason_evidence`
(parallel to `reasons`), `ChangedConditionSummary.evidence`,
`WhyCommit.evidence`, `WhyPullRequest.evidence`, `CodeOwnerMatch.evidence`,
`AuthorSummary.evidence` and `HistoryDiscussion.evidence`. `unknown` counts also include skipped/degraded
files where the response reports them. The four strength labels are additive to
the v1 response fields; consumers should preserve them.

`ChangedSymbolSummary.confidence`, `ChangedSymbolSummary.match_evidence`,
`ChangedConditionSummary.confidence` and `ChangedConditionSummary.match_evidence`
are cdiff matcher output, not protocol evidence strengths. `confidence` is a
match confidence (0–1); `match_evidence` is a list of cdiff evidence tokens. A
high match confidence never upgrades an evidence label.

Condition deltas carry a protocol evidence label of their own: add/remove and an
in-place expression change are `confirmed` parser facts; a cross-scope move is
`inferred`; an ambiguous identity or a degraded parse is `unknown`.

Evidence and relevance are independent dimensions. `score`, rank order, limits
and reference counts are relevance. Evidence strength is reliability. The engine
never upgrades a lexical match because it scores well, and never ranks a
confirmed declaration higher merely because it is confirmed. A lexical call site
can be the most relevant item; a confirmed definition can have zero references or
be omitted. Relevance should be tuned without changing what any evidence label
means.

Reference counts exclude declaration occurrences. `sites` still includes
declaration sites with `is_definition: true`; `counts.definitions` is separate.
This keeps a declaration from looking like a consumer of itself.

## Revision selectors

All revision-bearing tools accept exactly one of these forms:

| Form | Comparison |
|---|---|
| `--rev <rev>` / `rev` | commit against first parent; `A..B` normal range; `A...B` merge-base range |
| `--from A --to B` / `from`, `to` | explicit range; `to` may be `WORKTREE` or `INDEX` |
| `--branch name [--base ref]` / `branch`, `base` | branch against merge base with base branch (default: `origin/HEAD`, `main`, `master`, `trunk`) |
| `--pr N [--base ref]` / `pr`, `base` | local PR ref (`refs/pull/N/head`, `refs/remotes/origin/pr/N`, ...) against merge base with base branch |
| `--since D --until D` / `since`, `until` | date window via `git rev-list --since/--until`; compare first commit's parent with last commit |
| none | MCP/CLI default for context and changed: `HEAD..worktree` (unless `no_diff`/`--diff`) |

Alain never fetches a PR. Missing local PR refs return an actionable error.
Dates are passed to git's date parser; an empty selection is an error, not an
empty pack. A raw unified diff (`--diff file|string`) is accepted as lexical
evidence and labelled `changed.source = "diff"`.

## `context`

Request (`ContextRequest`):

| Field | Type | Default | Meaning |
|---|---|---|---|
| `task` | string | `""` | Natural-language task; task boilerplate is dropped for ranking |
| `budget` | integer | 8000 | Estimated token ceiling for included items |
| `max_items` | integer | 24 | Maximum items; 0 means unlimited (budget still applies) |
| `include_tests` | boolean | true | Include tests referencing changed/matched declarations |
| `max_snippet_lines` | integer | 80 | Maximum lines from one item |
| `revision` | object / null | null | Revision selector; null means no diff unless transport default applies |
| `diff` | string / null | null | Unified diff for lexical change evidence |

Response (`ContextResponse`):

| Field | Meaning |
|---|---|
| `protocol` | `alain.context/1` |
| `task`, `budget`, `tokens` | Echo and estimated total of included items |
| `items` | Ordered `ContextItem`s: id, path, symbol (optional), line range, role, reasons, parallel `reason_evidence`, score, estimated tokens, changed/test flags, reference count, truncated flag, text |
| `stats` | files, declarations, tests, changed files/symbols |
| `changed` | revision, source (`cdiff`/`diff`/`none`), counts, semantic changes, by-type counts, warnings |
| `evidence` | counts and legend for confirmed/lexical/inferred/unknown |
| `coverage` | exact parse/skip/reference ledger and notes |
| `omitted` | candidates not included because of `max_items` or `budget` |
| `summary` | Human-readable one-liner |

An item is present only with at least one `reasons` entry. `reason_evidence` is
parallel to `reasons`: changed-declaration/file reasons are confirmed,
references and diff hunks are lexical, task matches are inferred. Sources are
labelled: `cdiff` means semantic change detection; `diff` means lexical hunk
overlap.

## `search`

Inputs: `query` (required), `limit` (default 20, 0 = unlimited).

Response:

- `mode`: `"exact"` when the query matches a declaration name or qualified name
  exactly (case-insensitive) and the hash-map fast path is used; otherwise
  `"substring"` for the fallback token/path scan.
- `hits`: `symbol` hits (id, kind, path, line, role, score, declaration view) and
  `file` hits (id, path, is file, score). In exact mode only exact declarations
  are returned.
- `total`, `hits_truncated`: count before and after the limit.
- `coverage`: reference semantics, index counts and notes.

Exact-first is a contract, not an optimisation detail. Callers that need path or
partial-name matching should use a query with no exact declaration or call the
fallback mode explicitly in a future protocol revision.

## `refs`

Inputs: `symbol` (required), `limit` (default 100, 0 = unlimited).

Response: `definitions`, `counts` by kind plus definitions, `sites` (path, line,
column, kind, is_definition, source text, evidence), `sites_truncated`,
`evidence`, `coverage`. Definitions can be multiple; references are lexical and
may merge same-named declarations. `counts` excludes declaration occurrences;
`sites` still includes them with `is_definition: true`.

## `changed`

Revision selectors; default `HEAD..worktree`. Returns `ChangedSummary` (the same
object embedded in `context`): revision, source, file count, symbol count,
condition count, bounded file/symbol/condition lists, by-type counts, truncation
flag, warnings. Semantic source is cdiff. The file list is the full git changed-file set (modified files
included, with old/new paths for renames and moves); semantic changes may cover
fewer files.

Each `ChangedSymbolSummary` exposes cdiff's detail without inventing more:

- `aspects`: semantic aspects, such as `signature`, `body`, `metadata`, `branch`
  or `origin`. `body` means the declaration body changed, not that a specific
  condition entity changed.
- `signature_before` / `signature_after`: the declaration signature when cdiff
  reports a signature aspect.
- `match_evidence`: cdiff match-evidence tokens (`new_symbol`, `removed_symbol`,
  `signature_changed`, `same_name`, ...). Alain appends `body_changed`,
  `metadata_changed` or `branch_changed` when cdiff reports the aspect without
  an equivalent token. These are matcher facts, not protocol evidence labels.
- `hunks`: at most four hunks per change, each with at most four changed lines
  per side. A hunk carries `old`/`new` inclusive line ranges, `removed` and
  `added` lines (without diff prefixes), and `truncated` when the snippet was
  clipped. `hunks_truncated` marks omitted hunks. Line ranges always describe
  the full hunk.
- `breaking`, `role`, `renamed_from`, `ambiguous`: additional cdiff attributes
  when present.

`confidence` remains cdiff's match confidence, not protocol evidence strength.
Field add, remove and rename changes appear as `field` symbols. A field type
change appears as `field modify` with `signature` before/after.
`signature_before`/`signature_after` are the parser's text; they are not a
compiler type check.

Condition changes are now an additive second layer. cdiff 0.3.3 extracts
runtime conditions for TypeScript/JavaScript/TSX (and reports other languages as
unsupported), and Alain projects them into `ChangedSummary.conditions`:

- `condition_count` is the exact delta count before the list cap;
- each `ChangedConditionSummary` has `id`, `change` (`add`/`remove`/`modify`/
  `move`), `condition_kind` (`if`, `guard`, `switch`, `switch_arm`, `loop`,
  `ternary`, ...), `language`, `expression`, old/new `ConditionLocation`
  (expression, token hash, enclosing declaration/container, source range,
  branch path, arm label), cdiff match `confidence`, `match_evidence`,
  `ambiguous`, optional `ambiguous_reason` and the protocol `evidence` label;
- `condition_coverage` has `supported_languages`, `nodes_old`, `nodes_new` and
  `files_unsupported`. It is present for cdiff-backed comparisons and absent for
  raw lexical diffs that did not attempt semantic condition extraction.

Identity policy: conditions are grouped by file, enclosing declaration,
container, branch path and kind family; unchanged expressions anchor the group;
in-place expression changes are `modify`; unique same-expression moves are
`move`; duplicate gaps and multiple move candidates are explicit `ambiguous`
remove/add with `unknown` evidence; a moved-and-changed condition is remove +
add. Two identical conditions in different branches have different branch paths
and are not merged. Inserting a condition above distinct conditions does not
relabel later ones. An `if` without an `else` whose then-body is one
`return`/`throw`/`continue`/`break` is classified as `guard` (a syntactic
classification, not a semantic claim).

When a changed parsed file is in a language without a condition extractor,
`condition_coverage.files_unsupported` counts it, the context coverage notes say
the file was not scanned for conditions, and evidence counts it as unknown. An
empty `conditions` list is therefore not proof that no condition changed.
Unsupported languages are explicit unknown coverage, not a silent omission.

Condition symbols are not fabricated in `symbols`. The enclosing function/type
may still appear as a symbol `modify` with its own aspects and hunk. Enum variant
changes remain reported only as the enclosing enum `modify` with a hunk; the
variant is not a separate symbol.

Hunks are bounded, not a complete patch. The `changed` lists are also bounded
(`files`, `symbols`, `conditions`); `file_count`, `symbol_count` and
`condition_count` stay exact and `lists_truncated` says when a list was clipped.

## `impact`

Input: `symbol`. Returns definitions, `consumers` (non-test files with code refs,
sorted by count), `tests` (test files referencing the name), counts,
`no_references`, and an evidence summary. A test file's count includes
comments/strings; consumer counts use non-definition code references only in
this version. `no_references` means no non-definition code reference was found.
The relationship is lexical: a same-named declaration in another module can be
merged.

## `explain`

Input: `symbol`. Returns definitions, counts, consumers, tests, the five most
recent commits touching the first definition's file, an evidence summary, a
summary and coverage. History is git-backed; it is not part of the index.

## `why` and `owners`

These are the local memory tools. They do not call a model or the network.

- `why`: input `target` (an existing file/directory or declaration name),
  `limit` (recent commits per resolved path, default 10), `format`. Returns the
  resolved paths, definitions (for a symbol), recent commits with author, date,
  subject, optional body and pull request, per-path `owners` evidence, a summary
  and `WhyCoverage`. History is file/path-level, not line-level blame. A PR
  carries its description plus bounded review and conversation comments when
  the history index was built with `--fetch-prs`; otherwise PR links are
  inferred from merge/squash commit subjects. Comments are filtered to the
  resolved paths; conversation comments are always included. The PR fields are
  `number`, `title`, `url`, `body`, `body_truncated`, `discussions`,
  `discussions_truncated`, `evidence` and `source`.
- `owners`: input `path` (an existing file/directory), `format`. Returns the
  CODEOWNERS file, every matching rule with its line and selected flag, the
  effective owners from the last match, historical git authors with commit
  counts and last dates, a summary and `OwnersCoverage`.

Both return actionable errors for a missing path, a path outside the repository
or an unmatched declaration. CODEOWNERS may be stale; authors are historical
evidence, not a current team roster. PR descriptions and review comments are
GitHub records, not independent proof of intent. Review approvals, issue
trackers and ADRs are not included yet.

## `when`

`when` answers "when did this condition or field change, and why?" from the
local history index plus an incremental semantic cache. It is local-only and
deterministic for a fixed history/index snapshot.

Request: `query` (required: condition expression or declaration/field name),
`path` (optional file), `limit` (default 100, 0 means unlimited), `all`
(CLI only; index every history commit instead of only cached commits), and
`format`. With `path`, the command computes missing semantic deltas for commits
touching that file, its rename aliases and a bounded set of cross-file move
sources. Without `path`, it searches only commits already in the cache unless
`--all` is passed. A history index is required; if it is missing the tool
returns an actionable error to run `alain history index`.

Response (`WhenResponse`):

- `query`, `path`, `paths`: the request and the historical path aliases
  considered (renames and move expansion);
- `kind` (`condition`, `symbol`, `mixed`, `not_found`) and `match_mode`
  (`exact`, `substring`, `none`): exact matches win over substring matches;
- `introductions`: the earliest `add` event for each matched identity chain;
- `events`: every event in the matched chains, in history order. Each event has
  `event` (`introduced`/`changed`/`removed`), `change`
  (`add`/`remove`/`modify`/`rename`/`move`), `entity`
  (`condition`/`symbol`), condition/symbol kind, name/qualified name, old/new
  expression, old/new path and enclosing declaration, branch paths, ranges,
  bounded `hunks` plus `hunk_source`, `chain_id`, `introduced`, commit metadata
  (`oid`, `short`, author, date, subject, bounded body, refs) and an optional
  PR with description and bounded review/conversation comments;
- `owners`: CODEOWNERS and historical authors for the current path when it
  exists;
- `evidence`: counts for the event and ownership labels;
- `coverage` (`WhenCoverage`): whether the history/semantic cache was used,
  whether it was rebuilt and saved, history/semantic/considered/processed
  counts, unavailable commits, skipped merge commits, commits without PR
  metadata, shallow-history flag, observed condition languages, unsupported
  condition files, event limit/truncation, `truncated_commits_considered`
  (considered commits whose cached lists hit the 100-condition/100-declaration
  cap, with a note that events may be missing) and notes. A shallow history marks
  introduction evidence `unknown` at the shallow edge instead of claiming a
  certain introduction. Missing history index is an error; missing
  semantic cache is built for the queried commits; a cache that exists but is
  unreadable/old is reported as rebuilt, never silently current.

Identity: condition chains follow cdiff condition ids through add/modify/move
deltas; field and declaration chains follow path and qualified name through
add/modify/rename/move deltas. A condition moved to another function/file keeps
its chain; a moved-and-changed condition is remove + add. Two same-text
conditions in different branches are separate chains and are not merged.
Inserting a condition above distinct conditions does not relabel later ones.
Ambiguous cdiff identities are `ambiguous` and their evidence is `unknown`; a
missing introduction in the indexed history is counted as unknown coverage, not
invented.

Merge commits are recorded as `merge_skipped`: cdiff never diffs them against
their first parent for `when`, so a change merged from a branch is attributed to
the branch commit once. Squash commits are ordinary commits. Commits that cannot
be compared are stored explicitly as unavailable and counted as unknown.

Evidence: condition add/remove/in-place changes are `confirmed`; cross-scope
condition moves are `inferred`; ambiguous condition identities and degraded
parses are `unknown`; field/declaration changes are `confirmed`, moves are
`inferred`, and ambiguous/degraded matches are `unknown`. PR metadata is
`confirmed` only when it came from GitHub; subject-inferred PRs are `inferred`.
Missing PRs, history/index, introduction or ownership are reported as missing or
unknown, not invented.

Condition extraction is TypeScript/JavaScript/TSX-only in this revision.
`coverage.condition_files_unsupported` counts changed parsed file occurrences
that were not scanned for conditions; `condition_languages` lists languages that
were scanned. The symbol/field layer comes from cdiff and covers its supported
languages. Event `hunks` are bounded: they are the overlapping enclosing-symbol
hunks when available, otherwise a bounded expression hunk labelled
`hunk_source: "expression"`.

The semantic cache is local at `.alain/semantics.json`, keyed by commit id and
built incrementally. Each record stores at most 100 changed declarations and 100
changed conditions with exact counts, a truncation flag and any condition
coverage; it stores deltas and bounded hunks, not a complete graph per commit.
The cache can contain source snippets from those hunks.

## `history_status` and `history_search`

These tools read the optional history index built by `alain history index`.
They are local reads and do not rebuild or fetch anything.

- `history_status`: no arguments beyond `format`; returns commit/ref/PR counts
  and the history index summary.
- `history_search`: `query` (empty lists the newest commits/PRs), `limit`
  (default 20, 0 = unlimited), `format`. Searches commit messages, authors,
  changed file paths, refs and PR metadata including descriptions and review
  comments.
- If no history index exists, both return an actionable tool error.

The history index itself is CLI-only: `alain history index [--fetch-prs]`.
`--fetch-prs` is the only network opt-in in the product.

## `status` and `refresh`

`status` returns `IndexSummary` (index version, root, HEAD, build metadata, file
parse/skip counts, symbols, refs, names). `refresh` rebuilds the index from the
current tree, replaces the MCP server's warm copy and returns its summary.

## Coverage ledger

`ContextCoverage` is mandatory:

- `reference_semantics`: currently `lexical-identifier-index/v1`;
- `files_indexed`, `files_parsed`, `files_degraded`, `files_unsupported`,
  `files_skipped`;
- `symbols_indexed`, `refs_indexed`;
- `changed_files`, `changed_files_in_index`, `changed_files_unparsed`;
- `no_reference_symbols`: changed declarations with zero code references found;
- `unparsed_changed_files`: changed paths absent from the index;
- `skipped_examples`: bounded examples with machine-readable `SkipKind`;
- `notes`: fixed semantic caveats plus response-specific notes.

The ledger is evidence for absence, not a semantic proof of completeness. A
missing reference means the indexed declaration-name table did not contain a
matching occurrence.

## Budget semantics

`tokens` is an estimate, not a model tokenizer. Item cost is roughly

```text
estimate(header: path, range, symbol signature, reasons)
+ estimate(snippet text)
+ fixed metadata overhead
```

Rows are added in rank order until the budget would be exceeded. Snippets are
trimmed from the end if necessary. `tokens <= budget` is a conformance check.
The response envelope and coverage object are outside the item budget.

## Determinism

For a fixed index, task, revision, diff, include_tests and budget, `context`,
`search`, `refs`, `impact` and `explain` responses are stable and contain no
run timestamps. `why` and `owners` are deterministic for a fixed git/CODEOWNERS
snapshot and request. `when` is deterministic for a fixed history index,
semantic cache and request; building missing cache entries is deterministic for
a fixed repository snapshot. Hash order is never emitted; all lists have an
explicit sort.

## Conformance checklist for v1 (draft)

- [x] context `tokens <= budget` and at least one reason per item
- [x] every relationship carries confirmed/lexical/inferred/unknown evidence
- [x] coverage ledger in every context/refs/impact/explain/search/why/owners response
- [x] changed source labelled (`cdiff` / `diff` / `none`)
- [x] exact-first search mode reported
- [x] local-only response path; no network or model calls in protocol operations
- [x] deterministic JSON for a fixed index and request
- [x] MCP stdio reference server
- [x] history tools read the optional full-history index
- [x] `when` reports condition/field history with explicit unknown/ambiguous coverage
- [x] CLI JSON/TOON match protocol structs
- [x] text, JSON and TOON encodings of the same response
- [ ] HTTP/in-process bindings
- [ ] machine-readable conformance runner and JSON Schema publication
- [ ] version negotiation beyond the MCP handshake

The reference implementation is the Rust code in this repository. Third-party
bindings should reproduce the response field names and the coverage/determinism
guarantees before adding fields.
