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

The server exposes twelve tools: `context`, `search`, `refs`, `changed`,
`impact`, `explain`, `why`, `owners`, `history_status`, `history_search`,
`status`, `refresh`.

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

A structured query response (`context`, `refs`, `search`, `impact`, `explain`)
is deterministic and includes its coverage ledger; index/status summaries carry
build metadata by design. The choice of encoding never changes the context
ranking, item set or reasons.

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
| `items` | Ordered `ContextItem`s: id, path, symbol (optional), line range, role, reasons, score, estimated tokens, changed/test flags, reference count, truncated flag, text |
| `stats` | files, declarations, tests, changed files/symbols |
| `changed` | revision, source (`cdiff`/`diff`/`none`), counts, semantic changes, by-type counts, warnings |
| `coverage` | exact parse/skip/reference ledger and notes |
| `omitted` | candidates not included because of `max_items` or `budget` |
| `summary` | Human-readable one-liner |

An item is present only with at least one `reasons` entry. Sources are labelled:
`cdiff` means semantic change detection; `diff` means lexical hunk overlap.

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
column, kind, is_definition, source text), `sites_truncated`, `coverage`.
Definitions can be multiple; references are lexical and may merge same-named
declarations.

## `changed`

Revision selectors; default `HEAD..worktree`. Returns `ChangedSummary` (the same
object embedded in `context`): revision, source, file count, symbol count,
bounded file/symbol lists, by-type counts, truncation flag, warnings. Semantic
source is cdiff. The file list is the full git changed-file set (modified files
included, with old/new paths for renames and moves); semantic changes may cover
fewer files.

## `impact`

Input: `symbol`. Returns definitions, `consumers` (non-test files with code refs,
sorted by count), `tests` (test files referencing the name), counts, and
`no_references`. A test file's count includes comments/strings; consumer counts
use code references only in this version.

## `explain`

Input: `symbol`. Returns definitions, counts, consumers, tests, the five most
recent commits touching the first definition's file, a summary and coverage.
History is git-backed; it is not part of the index.

## `why` and `owners`

These are the local memory tools. They do not call a model or the network.

- `why`: input `target` (an existing file/directory or declaration name),
  `limit` (recent commits per resolved path, default 10), `format`. Returns the
  resolved paths, definitions (for a symbol), recent commits with author, date,
  subject, optional body and inferred pull request, per-path `owners` evidence,
  a summary and `WhyCoverage`. History is file/path-level, not line-level blame.
  PR titles and URLs use the local history index when it exists; otherwise they
  are inferred from merge/squash commit subjects.
- `owners`: input `path` (an existing file/directory), `format`. Returns the
  CODEOWNERS file, every matching rule with its line and selected flag, the
  effective owners from the last match, historical git authors with commit
  counts and last dates, a summary and `OwnersCoverage`.

Both return actionable errors for a missing path, a path outside the repository
or an unmatched declaration. CODEOWNERS may be stale; authors are historical
evidence, not a current team roster. Reviewers, issue trackers and ADRs are not
included.

## `history_status` and `history_search`

These tools read the optional history index built by `alain history index`.
They are local reads and do not rebuild or fetch anything.

- `history_status`: no arguments beyond `format`; returns commit/ref/PR counts
  and the history index summary.
- `history_search`: `query` (empty lists the newest commits/PRs), `limit`
  (default 20, 0 = unlimited), `format`. Searches commit messages, authors,
  changed file paths, refs and PR metadata.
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
snapshot and request. Hash order is never emitted; all lists have an explicit
sort.

## Conformance checklist for v1 (draft)

- [x] context `tokens <= budget` and at least one reason per item
- [x] coverage ledger in every context/refs/impact/explain/search/why/owners response
- [x] changed source labelled (`cdiff` / `diff` / `none`)
- [x] exact-first search mode reported
- [x] local-only response path; no network or model calls in protocol operations
- [x] deterministic JSON for a fixed index and request
- [x] MCP stdio reference server
- [x] history tools read the optional full-history index
- [x] CLI JSON/TOON match protocol structs
- [x] text, JSON and TOON encodings of the same response
- [ ] HTTP/in-process bindings
- [ ] machine-readable conformance runner and JSON Schema publication
- [ ] version negotiation beyond the MCP handshake

The reference implementation is the Rust code in this repository. Third-party
bindings should reproduce the response field names and the coverage/determinism
guarantees before adding fields.
