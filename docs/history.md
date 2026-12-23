# Full history index

`alain history index` builds an optional index of the project's complete commit
and pull-request history. It does not replace the current-tree index used by
`context`. Semantic condition/field history is an additive, incremental cache
built on demand by `alain when` (see below).

```bash
# one command: current tree + full history + inferred PRs (local)
alain index --full
# authoritative GitHub PR metadata (network)
alain index --full --fetch-prs

# history only
alain history index
alain history index --fetch-prs

alain history status
alain history search "watch sources"
alain history search "src/db.ts" --limit 10 --format toon

# condition/field history (requires the history index)
alain when "amount > 100" --path src/retry.ts
alain when "retries" --path src/data.rs --format json
```

`alain index --full` builds both the current-tree index and the history index;
`--fetch-prs` adds authoritative GitHub PR metadata and implies `--full`. The
combined summary is printed at the end (use `--format json` or `--format toon`
for the typed `ProjectIndexSummary`).

`alain index` and `alain history index` stream numbered steps, counts and a live
ETA to stderr by default. The history stage reports git refs, PR discovery, the
commit count and commit progress; the tree stage reports files and reference
scanning. ETA is recalculated from the observed rate and tree/history run in
parallel, so their lines can interleave. `--no-progress` silences the step lines
without changing stdout.

The same index is readable through MCP as `history_status` and
`history_search`; building it remains an explicit CLI action.

## What is indexed

For every commit reachable from the project's references, down to every root
commit:

- full commit id and abbreviated id;
- parents, author name/email, author date and commit date;
- subject and full message body;
- changed files with git name-status (including `R` renames and old paths);
- ref labels pointing exactly at that commit.

The history index also stores:

- branches, remote branches, tags and local PR refs;
- inferred pull requests from merge/squash commit messages;
- pull requests from GitHub when `--fetch-prs` is used, including descriptions
  and bounded review/conversation comments;
- local PR refs such as `refs/pull/7/head` or
  `refs/remotes/origin/pr/7`.

Commit traversal uses explicit branch/remote/tag/PR tips, not `--all`, so
`refs/stash` and notes do not pollute project history. The current `HEAD` commit
is always included. A shallow repository is indexed as far as its objects go
and reports a warning.

The history index stores **metadata and changed file names**, not per-commit
semantic symbol graphs. For a commit's semantic changes use:

```bash
alain changed <commit>
alain context "why did this change" --rev <commit>
```

Those commands still run cdiff for the requested commit or range.

## Pull requests and network access

Without `--fetch-prs` the command is strictly local. It discovers PRs from
local PR refs and also infers them from commit messages:

- `Merge pull request #48 from owner/branch` gives number, title (merge body),
  merged state, head ref and merge-parent commits;
- a squash-style subject ending in ` (#51)` gives number, title and author.

Inferred PRs are marked `inferred-merge` or `inferred-squash`. They are local
evidence, not GitHub's authoritative state. PRs with no merge/squash commit
(including open PRs) still require `--fetch-prs` for authoritative metadata.

`--fetch-prs` explicitly opts into network access:

1. It uses the GitHub CLI (`gh`) to list all PRs (open, closed, merged) through
   the REST API.
2. It stores PR title, state, author, base/head refs and commits, URL, dates and
   description.
3. It fetches review comments and PR conversation comments, bounded to 20
   comments per PR and 2,000 characters per comment. Comments are searched and
   available to `why`.
4. It fetches only PR head objects that are not already local. If every PR head
   is already in the object database, no `git fetch` is performed.

GitHub API metadata is not available without `gh` authentication, and pull
request data is not stored in the git database itself. If `gh` is missing or
unauthenticated, use the local mode, or authenticate `gh` and retry.

Merged PRs are reported with state `merged` even though GitHub's REST API
reports them as `closed` with a non-null `merged_at`.

PR source counts are exposed as `github_pull_requests`,
`inferred_pull_requests` and `local_ref_pull_requests` in the history summary, so
inferred PRs are never mistaken for GitHub-confirmed metadata.

The history format is version 3 as of this protocol revision. `.alain/history.bin`
keeps a small header, separate commit-metadata and file-change records,
addressable path records (commit indexes plus rename edges), and a trailing
directory containing commit-metadata locations, path and PR offsets and the full
commit directory. A path query reads the directory, selected path records and
candidate metadata records without decoding unrelated commits or file-change
lists. A `.alain/history.bin` written by an older version is rejected with a
rebuild instruction; run `alain history index` again. PR bodies and comments are
GitHub records, not independent verification of the reasons and views they
contain.

## Large histories

Commit selection starts with one `git rev-list --date-order` pass. For 4,096 or
more commits, the resulting ids are split into 1,000-commit chunks and read by
parallel `git log --no-walk=unsorted --stdin` workers, one per chunk. Each chunk
is parsed independently, chunks are concatenated in list order, and the result
is reversed to the oldest-first index order. Smaller histories keep the single
streaming reader.

On a 10,000-commit sample from a 157,610-commit monorepo, with Git 2.98.0:

- one `git log` process: 4.53 s;
- ten chunk processes: 0.99 s (~4.6× faster).

The same repo was also the local PR-inference test: 29,097 merge-PR messages
and 1,083 squash-style subjects yielded 20,342 unique PR numbers, about 87% of
the 23,320 PRs reported by GitHub. The 157k-commit local history build then took
11.8 s of engine time on ten threads.

## Semantic history and `when`

`alain when <query>` reads the history index and an incremental semantic cache
at `.alain/semantics.json`, built per commit with cdiff. The cache stores bounded
deltas of changed declarations, fields and conditions (at most 100 declarations
and 100 conditions per commit, with exact counts and a truncation flag), not a
complete graph per commit. It is built only for the commits a query needs, so a
path-scoped query on a large history does not parse the whole repository.
`when` reports considered commits whose stored lists were capped as
`coverage.truncated_commits_considered`, because matching events can be missing
from those commits.

- `--path FILE` follows that file's history, its rename aliases and a bounded set
  of cross-file move sources. Missing commits are semantically diffed and saved
  incrementally; a warm query processes no commits. The path query reads the
  history directory to find candidate commits and then only those path, commit
  metadata and PR records; it does not decode unrelated commits or their
  file-change lists in `.alain/history.bin`.
- Without `--path`, the query searches only commits already in the cache.
  `--all` explicitly indexes every commit in the history index and can be slow.
  The full calibration in [benchmarks.md](benchmarks.md#full-semantic-history-calibration)
  reached 155,911 of 157,610 commits (98.9%) and did not complete; it is a
  partial measurement blocked in cdiff condition diffing, not a proved full
  pass. Prefer `--path` when you know the file.
- A history index is required. If it is missing, `when` returns an actionable
  error.
- A semantic cache that is unreadable or from an old format is reported as
  rebuilt, not silently treated as current. A commit that cannot be compared is
  recorded as `unavailable`; a merge commit is recorded as `merge_skipped` and
  its changes are attributed to the commits it merges.
- Condition chains follow cdiff condition ids; field/declaration chains follow
  path and qualified name. Introductions, later changes, moves, renames and
  removals are reported in history order. Same-text conditions in different
  branches are distinct chains. Ambiguous identities and multiple matching
  histories are explicit (`unknown` evidence or a coverage note), not merged.
- Each event carries commit author/date/subject, an optional PR with description
  and bounded review/conversation comments when available, bounded hunks, and
  the protocol evidence label. PR links inferred from subjects are `inferred`;
  GitHub metadata is `confirmed`; missing PRs or missing introductions are
  reported as missing/unknown.
- Condition extraction is TypeScript/JavaScript/TSX-only in this revision. The
  symbol/field layer follows cdiff's supported languages.
  `coverage.condition_files_unsupported` makes the condition gap explicit.
- `when` is available as the MCP tool `when`; without `path` it does not index
  new commits. Use the CLI `--path` or `--all` for explicit indexing.

## Search

`alain history search QUERY` is case-insensitive and matches across:

- commit subject and body;
- author name;
- changed file paths and old paths;
- ref labels.

Pull requests are matched on title, body, author, head/base ref and state.
An empty query lists the newest commits and PRs. `--limit` applies independently
to commits and PRs; `0` means unlimited. Every hit carries a score and the
complete commit or PR object.

Search is deterministic: score descending, then commit date descending (or PR
update date), then a stable tiebreaker. Large commit/PR sets are split into
shards with local top-K results that are merged deterministically; `--threads N`
controls the worker pool.

## Storage and privacy

The index is local at `.alain/history.bin` and is ignored via `.git/info/exclude`
(and `.gitignore` after `alain init`). It contains commit and PR metadata and
file paths, not file contents. The additive semantic cache is
`.alain/semantics.json`; it contains changed expressions and bounded changed-line
hunks, so it can contain snippets of source. Both are local. `--fetch-prs` is
the only history mode that uses network access; `when` never fetches.
