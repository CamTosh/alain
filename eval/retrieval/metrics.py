"""Pure metric helpers for the Alain retrieval benchmark."""

from __future__ import annotations

from typing import Any, Mapping, Sequence

HISTORY_KS = (1, 5, 10, 20)


def choose_query(task: Mapping[str, Any], requested: str) -> tuple[str, str]:
    """Resolve the query variant for one task."""

    if requested not in {"auto", "title", "full"}:
        raise ValueError(f"unknown query variant: {requested}")
    if requested == "auto":
        variant = str(task.get("default_query") or "full")
    else:
        variant = requested
    queries = task.get("queries") or {}
    if not isinstance(queries, Mapping):
        raise ValueError("task queries must be an object")
    query = queries.get(variant)
    if not isinstance(query, str) or not query.strip():
        raise ValueError(f"task has no '{variant}' query")
    return variant, query


def predicted_files(response: Mapping[str, Any]) -> list[str]:
    """Unique predicted file paths in item order."""

    files: list[str] = []
    seen: set[str] = set()
    for item in response.get("items") or []:
        if not isinstance(item, Mapping):
            continue
        path = item.get("path")
        if not path:
            continue
        path = str(path)
        if path not in seen:
            seen.add(path)
            files.append(path)
    return files


def code_metrics(
    response: Mapping[str, Any],
    gold_files: Sequence[str],
) -> dict[str, Any]:
    """File-level retrieval metrics for a context pack."""

    gold = set(gold_files)
    files = predicted_files(response)
    hits = [path for path in files if path in gold]
    precision = len(hits) / len(files) if files else 0.0
    recall = len(hits) / len(gold) if gold else 0.0
    f1 = 2.0 * precision * recall / (precision + recall) if precision + recall else 0.0
    first_gold_rank = next(
        (index for index, path in enumerate(files, start=1) if path in gold),
        None,
    )
    return {
        "file_recall": recall,
        "file_precision": precision,
        "file_f1": f1,
        "any_hit": bool(hits),
        "hit_file_count": len(hits),
        "gold_file_count": len(gold),
        "predicted_file_count": len(files),
        "first_gold_rank": first_gold_rank,
        "items": len(response.get("items") or []),
        "tokens": response.get("tokens"),
    }


def _rank(values: Sequence[Any], target: Any) -> int | None:
    try:
        return values.index(target) + 1
    except ValueError:
        return None


def history_metrics(
    response: Mapping[str, Any],
    gold: Mapping[str, Any],
    limit: int,
) -> dict[str, Any]:
    """PR and commit ranking metrics for a history search."""

    prs = response.get("prs") or []
    commits = response.get("commits") or []
    pr_entries: list[dict[str, Any]] = [
        entry["pr"]
        for entry in prs
        if isinstance(entry, Mapping) and isinstance(entry.get("pr"), Mapping)
    ]
    commit_entries: list[dict[str, Any]] = [
        entry["commit"]
        for entry in commits
        if isinstance(entry, Mapping) and isinstance(entry.get("commit"), Mapping)
    ]
    pr_numbers = [entry.get("number") for entry in pr_entries]
    commit_oids = [entry.get("oid") for entry in commit_entries]

    gold_pr = gold.get("pr")
    try:
        gold_pr_number = int(gold_pr) if gold_pr is not None else None
    except (TypeError, ValueError):
        gold_pr_number = None
    gold_commit = str(gold.get("merge_commit") or "") or None
    raw_authors = gold.get("authors")
    if isinstance(raw_authors, list):
        gold_authors = {
            str(author).strip().lower() for author in raw_authors if str(author).strip()
        }
    else:
        author = str(gold.get("author") or "").strip().lower()
        gold_authors = {author} if author else set()

    pr_rank = _rank(pr_numbers, gold_pr_number) if gold_pr_number is not None else None
    commit_rank = _rank(commit_oids, gold_commit) if gold_commit else None

    pr_author = ""
    if gold_pr_number is not None:
        for entry in pr_entries:
            if entry.get("number") == gold_pr_number:
                pr_author = str(entry.get("author") or "").strip().lower()
                break
    author_match = bool(pr_author and pr_author in gold_authors)

    metrics: dict[str, Any] = {
        "pr_rank": pr_rank,
        "commit_rank": commit_rank,
        "pr_mrr": 1.0 / pr_rank if pr_rank else 0.0,
        "commit_mrr": 1.0 / commit_rank if commit_rank else 0.0,
        "author_match": author_match,
        "total_prs": response.get("total_prs"),
        "total_commits": response.get("total_commits"),
        "hits_truncated": bool(response.get("hits_truncated")),
    }
    for k in HISTORY_KS:
        metrics[f"pr_hit_at_{k}"] = (
            None if k > limit else bool(pr_rank is not None and pr_rank <= k)
        )
        metrics[f"commit_hit_at_{k}"] = (
            None if k > limit else bool(commit_rank is not None and commit_rank <= k)
        )
    return metrics


def history_evidence(
    response: Mapping[str, Any],
    top_n: int = 5,
) -> dict[str, Any]:
    """Compact first results, suitable for a JSONL result row."""

    prs: list[dict[str, Any]] = []
    for entry in (response.get("prs") or [])[:top_n]:
        if not isinstance(entry, Mapping):
            continue
        pr = entry.get("pr")
        if not isinstance(pr, Mapping):
            continue
        prs.append(
            {
                "number": pr.get("number"),
                "title": pr.get("title"),
                "author": pr.get("author"),
                "score": entry.get("score"),
            }
        )
    commits: list[dict[str, Any]] = []
    for entry in (response.get("commits") or [])[:top_n]:
        if not isinstance(entry, Mapping):
            continue
        commit = entry.get("commit")
        if not isinstance(commit, Mapping):
            continue
        commits.append(
            {
                "oid": commit.get("oid"),
                "short": commit.get("short"),
                "subject": commit.get("subject"),
                "score": entry.get("score"),
            }
        )
    return {
        "prs": prs,
        "commits": commits,
        "total_prs": response.get("total_prs"),
        "total_commits": response.get("total_commits"),
        "hits_truncated": bool(response.get("hits_truncated")),
    }
