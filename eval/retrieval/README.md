# Alain Retrieval Benchmark

This is the native retrieval evaluation. It measures Alain's own context
surface: quality, relevance, coverage and cost. It is separate from the external
ContextBench and SWE-Explore references in
[../benchmarks/README.md](../benchmarks/README.md).

It answers two questions on real merged pull requests:

- **Code context** — given an issue, does `alain context` retrieve the source
  files the merged PR changed?
- **History search** — given the issue title, does `alain history search`
  surface the merged PR, its merge commit and its author?

The first pilot uses **Excalidraw** at a pinned revision: 13 merged PRs and 26
tasks (one code task and one history task per PR).

## Pilot data

`meta.json` pins:

- repository: `excalidraw/excalidraw`;
- revision: `ef83808fcbf0824361c656df229b41ba2d5bb9a4`;
- 13 selected issue/PR pairs;
- selection rules (merged PR linked to the issue, no gold file name in the
  issue text, 1–8 changed source files, non-trivial issue body).

`tasks/excalidraw_pilot.jsonl` is the self-contained task set. Each record has:

```json
{
  "instance_id": "excalidraw__9664__code",
  "kind": "code_context",
  "issue": {"number": 9664, "title": "...", "url": "..."},
  "pr": {"number": 12882, "merge_commit": "...", "author": "David Luzar"},
  "queries": {"title": "...", "full": "<issue title>\n\n<issue body>"},
  "default_query": "full",
  "gold": {"files": ["packages/..." ]},
  "rationale": "<PR body>"
}
```

History records use `kind: "history_search"` and `default_query: "title"`; their
gold is the PR number, merge commit and author identities.

## Metrics

**Code context**

- file recall / precision / F1 against the PR changed TypeScript/JavaScript
  source files;
- any-hit rate and the rank of the first gold file;
- returned items, estimated tokens, elapsed time;
- indexed/parsed coverage from Alain's response.

Tests, snapshots, styles and other non-code files are recorded but not scored.

**History search**

- PR hit@1 / @5 / @10 / @20 and MRR;
- merge-commit hit@1 / @5 / @10 / @20 and MRR;
- author match (GitHub display name or login);
- returned totals, response bytes and an approximate response-token count.

The pilot records cost because history responses are large: a single top-20
history search can return hundreds of kilobytes.

## Run the pilot

Check out the pinned revision and use a clean working tree:

```bash
git clone https://github.com/excalidraw/excalidraw.git /tmp/alain-retrieval/excalidraw
git -C /tmp/alain-retrieval/excalidraw checkout \
  ef83808fcbf0824361c656df229b41ba2d5bb9a4
```

Build Alain, then run:

```bash
cargo build --release -p alain

python3 eval/retrieval/run.py \
  --repo /tmp/alain-retrieval/excalidraw \
  --alain target/release/alain \
  --out /tmp/alain-retrieval/excalidraw-pilot \
  --threads 2
```

The runner verifies the revision and a clean working tree, builds the tree and
history index unless `--no-prepare-index` is passed, and writes:

- `results.jsonl` — one row per task;
- `errors.jsonl` — task failures;
- `summary.json` — aggregate metrics plus manifest and config;
- `contexts.jsonl` — full responses when `--save-context` is passed.

The default query is `auto`: full issue text for code context, issue title for
history search. To run the query-understanding diagnostic, use separate output
directories:

```bash
python3 eval/retrieval/run.py --repo ... --alain ... \
  --out /tmp/alain-retrieval/excalidraw-pilot-title --query-variant title
python3 eval/retrieval/run.py --repo ... --alain ... \
  --out /tmp/alain-retrieval/excalidraw-pilot-full --query-variant full
```

`--resume` reuses completed task rows only when the manifest (task file, metadata,
query configuration, binary hash and index mode) matches.

## Limitations of this pilot

- Gold is the PR changed source files, not a recorded read trajectory. A file an
  agent also needed but did not change is not in the gold.
- All tasks are evaluated at one pinned revision, not at each PR's base commit.
- PR metadata comes from the repository history as indexed by Alain. Excalidraw
  merge commits include PR titles and bodies; this is not the same as fetching
  authoritative GitHub review discussions (`alain history index --fetch-prs`).
- No negative/unknown tasks yet. The target is 20–30 pilot tasks first; the
  unknown-answer contract will be added before expanding to 100 tasks.
- No LLM and no agent outcome. The agent benchmark is a separate objective.

## Next

1. Add negative/unknown tasks and an explicit "no evidence" scoring rule.
2. Add line-level gold from the PR diffs and per-PR base snapshots.
3. Expand to React and go-ethereum after the pilot protocol is stable.
4. Build the separate agent benchmark with with/without Alain arms.
