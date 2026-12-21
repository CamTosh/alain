# Full history index

`prost history index` builds an optional index of the project's complete commit
and pull-request history. It does not replace the current-tree index used by
`context`; semantic change detection remains on demand through cdiff.

```bash
# one command: current tree + full history + one combined summary
prost index --full --fetch-prs

# history only
prost history index
prost history index --fetch-prs

prost history status
prost history search "watch sources"
prost history search "src/db.ts" --limit 10 --format toon
```

`prost index --full` builds both the current-tree index and the history index;
`--fetch-prs` adds GitHub PR metadata and implies `--full`. The combined summary
is printed at the end (use `--format json` or `--format toon` for the typed
`ProjectIndexSummary`).

`prost index` and `prost history index` stream numbered steps, counts and a live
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
- pull requests from GitHub when `--fetch-prs` is used;
- local PR refs such as `refs/pull/7/head` or
  `refs/remotes/origin/pr/7`.

Commit traversal uses explicit branch/remote/tag/PR tips, not `--all`, so
`refs/stash` and notes do not pollute project history. The current `HEAD` commit
is always included. A shallow repository is indexed as far as its objects go
and reports a warning.

The history index stores **metadata and changed file names**, not per-commit
semantic symbol graphs. For a commit's semantic changes use:

```bash
prost changed <commit>
prost context "why did this change" --rev <commit>
```

Those commands still run cdiff for the requested commit or range.

## Pull requests and network access

Without `--fetch-prs` the command is strictly local. It discovers PRs from
local PR refs and stores number and head commit, with title/state/author left
unknown if they are not available locally.

`--fetch-prs` explicitly opts into network access:

1. It uses the GitHub CLI (`gh`) to list all PRs (open, closed, merged) through
   the REST API.
2. It stores PR title, state, author, base/head refs and commits, URL and dates.
3. It fetches only PR head objects that are not already local. If every PR head
   is already in the object database, no `git fetch` is performed.

GitHub API metadata is not available without `gh` authentication, and pull
request data is not stored in the git database itself. If `gh` is missing or
unauthenticated, use the local mode, or authenticate `gh` and retry.

Merged PRs are reported with state `merged` even though GitHub's REST API
reports them as `closed` with a non-null `merged_at`.

## Search

`prost history search QUERY` is case-insensitive and matches across:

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

The index is local at `.prost/history.bin` and is ignored via `.git/info/exclude`
(and `.gitignore` after `prost init`). It contains commit and PR metadata and
file paths, not file contents. `--fetch-prs` is the only history mode that uses
network access.
