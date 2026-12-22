#!/usr/bin/env python3
"""Run the native Alain Retrieval Benchmark pilot.

The pilot is intentionally separate from the external ContextBench/SWE-Explore
adapters. It asks two questions for each pinned Excalidraw PR:

- code_context: given the issue text, does Alain retrieve the source files the
  PR changed?
- history_search: given the issue title, does history search surface the PR,
  its merge commit and its author?

The upstream benchmark scripts are reference points; this suite measures the
native retrieval surface and records cost and coverage next to quality.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Mapping, Sequence

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parent / "benchmarks"))

from alain_adapter import (  # noqa: E402
    AlainQuery,
    ManifestError,
    alain_version,
    binary_sha256,
    ensure_manifest,
    file_sha256,
    load_jsonl,
    response_metadata,
    run_context,
)
from metrics import (  # noqa: E402
    choose_query,
    code_metrics,
    history_evidence,
    history_metrics,
    predicted_files,
)

DEFAULT_TASKS = ROOT / "tasks" / "excalidraw_pilot.jsonl"
DEFAULT_META = ROOT / "meta.json"
DEFAULT_OUT = ROOT / "results" / "excalidraw_pilot"
VALID_KINDS = {"code_context", "history_search"}


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run the native Alain Retrieval Benchmark pilot (Excalidraw).",
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument("--tasks", type=Path, default=DEFAULT_TASKS, help="Task JSONL")
    parser.add_argument("--meta", type=Path, default=DEFAULT_META, help="Pilot metadata JSON")
    parser.add_argument("--repo", type=Path, required=True, help="Excalidraw checkout at the pinned revision")
    parser.add_argument("--alain", default="alain", help="Path to the alain binary")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output directory")
    parser.add_argument("--budget", type=int, default=8000, help="Context token budget")
    parser.add_argument("--max-items", type=int, default=24, help="Maximum context items")
    parser.add_argument("--max-lines", type=int, default=80, help="Maximum lines per item")
    parser.add_argument(
        "--history-limit",
        type=int,
        default=20,
        help="Maximum commits and PRs returned by history search",
    )
    parser.add_argument(
        "--query-variant",
        choices=("auto", "title", "full"),
        default="auto",
        help="auto uses the per-task default (full for code, title for history)",
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=None,
        help="Worker threads passed to alain",
    )
    parser.add_argument(
        "--no-tests",
        action="store_true",
        help="Exclude test declarations from context packs",
    )
    parser.add_argument(
        "--no-prepare-index",
        action="store_true",
        help="Do not rebuild the tree/history index before the run",
    )
    parser.add_argument("--limit", type=int, default=0, help="Only run the first N selected tasks")
    parser.add_argument(
        "--instance",
        action="append",
        default=[],
        help="Restrict to an instance id (repeatable)",
    )
    parser.add_argument("--resume", action="store_true", help="Skip tasks already in results.jsonl")
    parser.add_argument(
        "--save-context",
        action="store_true",
        help="Persist full responses to contexts.jsonl",
    )
    args = parser.parse_args(argv)
    if args.budget < 1 or args.max_items < 1 or args.max_lines < 1 or args.history_limit < 1:
        parser.error("--budget, --max-items, --max-lines and --history-limit must be >= 1")
    if args.limit < 0:
        parser.error("--limit must be >= 0")
    if args.threads is not None and args.threads < 1:
        parser.error("--threads must be >= 1")
    for name in ("tasks", "meta", "repo", "out"):
        setattr(args, name, getattr(args, name).resolve())
    return args


def load_meta(path: Path) -> dict[str, Any]:
    if not path.is_file():
        raise SystemExit(f"pilot metadata not found: {path}")
    data = json.loads(path.read_text(encoding="utf-8"))
    for key in ("name", "revision"):
        if not data.get(key):
            raise SystemExit(f"{path} is missing {key!r}")
    return data


def git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if check and result.returncode != 0:
        raise SystemExit(
            f"git {' '.join(args)} failed in {repo}: {result.stderr.strip() or result.stdout.strip()}"
        )
    return result


def verify_snapshot(repo: Path, meta: Mapping[str, Any]) -> None:
    if not repo.is_dir():
        raise SystemExit(f"repository checkout not found: {repo}")
    head = git(repo, "rev-parse", "HEAD").stdout.strip()
    if head != meta["revision"]:
        raise SystemExit(
            f"repository HEAD is {head}, expected {meta['revision']} "
            f"for {meta['name']}; check out the pinned revision"
        )
    dirty = git(repo, "status", "--porcelain").stdout.strip()
    if dirty:
        raise SystemExit(
            f"repository working tree has uncommitted changes: {dirty.splitlines()[0]}"
        )


def _relative_code_file(repo: Path, value: str) -> Path:
    path = Path(value)
    if path.is_absolute() or ".." in path.parts:
        raise ValueError(f"gold file must be a repo-relative path: {value!r}")
    target = repo / path
    if not target.is_file():
        raise ValueError(f"gold file does not exist at {repo}: {value}")
    return target


def validate_tasks(tasks: Sequence[Mapping[str, Any]], meta: Mapping[str, Any], repo: Path) -> None:
    expected = meta.get("task_count")
    if isinstance(expected, int) and expected != len(tasks):
        raise SystemExit(f"{len(tasks)} tasks loaded, metadata expects {expected}")

    seen: set[str] = set()
    commit_status: dict[str, bool] = {}
    for task in tasks:
        instance_id = str(task.get("instance_id") or "")
        if not instance_id:
            raise SystemExit("task has no instance_id")
        if instance_id in seen:
            raise SystemExit(f"duplicate instance_id: {instance_id}")
        seen.add(instance_id)

        kind = task.get("kind")
        if kind not in VALID_KINDS:
            raise SystemExit(f"{instance_id}: unknown kind {kind!r}")
        queries = task.get("queries")
        if not isinstance(queries, Mapping):
            raise SystemExit(f"{instance_id}: queries must be an object")
        for variant in ("title", "full"):
            if not isinstance(queries.get(variant), str) or not queries[variant].strip():
                raise SystemExit(f"{instance_id}: missing {variant} query")
        if task.get("default_query") not in {"title", "full"}:
            raise SystemExit(f"{instance_id}: default_query must be title or full")
        if task.get("revision") != meta["revision"]:
            raise SystemExit(f"{instance_id}: revision does not match the pilot metadata")

        if kind == "code_context":
            gold = task.get("gold") or {}
            files = gold.get("files") if isinstance(gold, Mapping) else None
            if not isinstance(files, list) or not files:
                raise SystemExit(f"{instance_id}: code task needs gold.files")
            for value in files:
                try:
                    _relative_code_file(repo, str(value))
                except ValueError as exc:
                    raise SystemExit(f"{instance_id}: {exc}") from exc
        else:
            gold = task.get("gold") or {}
            if not isinstance(gold, Mapping):
                raise SystemExit(f"{instance_id}: history task needs gold")
            if gold.get("pr") is None or not gold.get("merge_commit"):
                raise SystemExit(f"{instance_id}: history task needs gold.pr and gold.merge_commit")
            commit = str(gold["merge_commit"])
            if commit not in commit_status:
                exists = git(repo, "cat-file", "-e", f"{commit}^{{commit}}", check=False).returncode == 0
                if not exists:
                    commit_status[commit] = False
                else:
                    ancestor = (
                        git(repo, "merge-base", "--is-ancestor", commit, "HEAD", check=False).returncode
                        == 0
                    )
                    commit_status[commit] = ancestor
            if not commit_status[commit]:
                raise SystemExit(
                    f"{instance_id}: gold merge commit {commit} is not in this checkout's history"
                )


def select_tasks(
    tasks: Sequence[Mapping[str, Any]],
    instances: Sequence[str],
    limit: int,
) -> list[Mapping[str, Any]]:
    selected = list(tasks)
    if instances:
        wanted = {str(value) for value in instances}
        selected = [task for task in selected if str(task.get("instance_id")) in wanted]
    if limit:
        selected = selected[:limit]
    return selected


def prepare_index(binary: str, repo: Path, threads: int | None) -> dict[str, Any] | None:
    if threads is None:
        command = [str(binary), "index", "--full", "--repo", str(repo), "--json", "--no-progress"]
    else:
        command = [
            str(binary),
            "--threads",
            str(threads),
            "index",
            "--full",
            "--repo",
            str(repo),
            "--json",
            "--no-progress",
        ]
    started = time.perf_counter()
    completed = subprocess.run(
        command,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if completed.returncode != 0:
        detail = (completed.stderr or completed.stdout or "").strip()
        raise RuntimeError(f"alain index failed with exit code {completed.returncode}: {detail[-2000:]}")
    try:
        summary: Any = json.loads(completed.stdout)
    except json.JSONDecodeError:
        summary = {"raw": completed.stdout}
    return {"elapsed_ms": round(elapsed_ms, 3), "summary": summary}


def run_history_search(
    binary: str,
    repo: Path,
    query: str,
    limit: int,
    threads: int | None,
) -> tuple[dict[str, Any], float, int]:
    command = [str(binary)]
    if threads is not None:
        command.extend(["--threads", str(threads)])
    command.extend(
        [
            "history",
            "search",
            "--repo",
            str(repo),
            "--json",
            "--limit",
            str(limit),
            "--",
            query,
        ]
    )
    started = time.perf_counter()
    completed = subprocess.run(
        command,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if completed.returncode != 0:
        detail = (completed.stderr or completed.stdout or "").strip()
        raise RuntimeError(
            f"alain history search failed with exit code {completed.returncode}: {detail[-2000:]}"
        )
    try:
        response = json.loads(completed.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"alain history search returned invalid JSON: {completed.stdout.strip()[:500]}"
        ) from exc
    if not isinstance(response, dict):
        raise RuntimeError("alain history search returned a non-object JSON response")
    return response, elapsed_ms, len(completed.stdout.encode("utf-8"))


def _mean(values: Sequence[Any]) -> float | None:
    numbers = [float(value) for value in values if isinstance(value, (int, float))]
    if not numbers:
        return None
    return round(sum(numbers) / len(numbers), 6)


def _metric_mean(rows: Sequence[Mapping[str, Any]], key: str) -> float | None:
    return _mean([(row.get("metrics") or {}).get(key) for row in rows])


def _parse_fraction(row: Mapping[str, Any]) -> float | None:
    coverage = ((row.get("alain") or {}).get("coverage") or {})
    indexed = coverage.get("files_indexed")
    parsed = coverage.get("files_parsed")
    if isinstance(indexed, (int, float)) and isinstance(parsed, (int, float)) and indexed:
        return round(float(parsed) / float(indexed), 6)
    return None


def summarize_results(
    results: Sequence[Mapping[str, Any]],
    meta: Mapping[str, Any],
    args: argparse.Namespace,
    manifest: Mapping[str, Any],
    index_summary: Mapping[str, Any] | None,
    selected_count: int,
    existing_count: int,
    error_count: int,
) -> dict[str, Any]:
    code = [row for row in results if row.get("kind") == "code_context"]
    history = [row for row in results if row.get("kind") == "history_search"]
    code_metrics_summary = {
        "file_recall": _metric_mean(code, "file_recall"),
        "file_precision": _metric_mean(code, "file_precision"),
        "file_f1": _metric_mean(code, "file_f1"),
        "any_hit_rate": _metric_mean(code, "any_hit"),
        "mean_first_gold_rank_when_hit": _mean(
            [(row.get("metrics") or {}).get("first_gold_rank") for row in code]
        ),
        "mean_tokens": _metric_mean(code, "tokens"),
        "mean_items": _metric_mean(code, "items"),
        "mean_elapsed_ms": _mean(
            [((row.get("alain") or {}).get("elapsed_ms")) for row in code]
        ),
        "mean_files_indexed": _mean(
            [
                ((row.get("alain") or {}).get("coverage") or {}).get("files_indexed")
                for row in code
            ]
        ),
        "mean_parse_fraction": _mean([_parse_fraction(row) for row in code]),
    }
    history_metrics_summary: dict[str, Any] = {
        "pr_hit_at_1": _metric_mean(history, "pr_hit_at_1"),
        "pr_hit_at_5": _metric_mean(history, "pr_hit_at_5"),
        "pr_hit_at_10": _metric_mean(history, "pr_hit_at_10"),
        "pr_hit_at_20": _metric_mean(history, "pr_hit_at_20"),
        "pr_mrr": _metric_mean(history, "pr_mrr"),
        "commit_hit_at_1": _metric_mean(history, "commit_hit_at_1"),
        "commit_hit_at_5": _metric_mean(history, "commit_hit_at_5"),
        "commit_hit_at_10": _metric_mean(history, "commit_hit_at_10"),
        "commit_hit_at_20": _metric_mean(history, "commit_hit_at_20"),
        "commit_mrr": _metric_mean(history, "commit_mrr"),
        "author_match_rate": _metric_mean(history, "author_match"),
        "mean_elapsed_ms": _mean(
            [((row.get("alain") or {}).get("elapsed_ms")) for row in history]
        ),
        "mean_response_bytes": _mean(
            [((row.get("alain") or {}).get("response_bytes")) for row in history]
        ),
        "mean_approx_response_tokens": _mean(
            [((row.get("alain") or {}).get("approx_response_tokens")) for row in history]
        ),
        "mean_total_prs": _metric_mean(history, "total_prs"),
        "mean_total_commits": _metric_mean(history, "total_commits"),
    }
    code_hits = sum(1 for row in code if (row.get("metrics") or {}).get("any_hit"))
    return {
        "benchmark": "alain-retrieval-pilot",
        "pilot": meta.get("name"),
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "manifest": dict(manifest),
        "config": {
            "repo": meta.get("repo"),
            "revision": meta.get("revision"),
            "query_variant_requested": args.query_variant,
            "budget": args.budget,
            "max_items": args.max_items,
            "max_lines": args.max_lines,
            "include_tests": not args.no_tests,
            "history_limit": args.history_limit,
            "index_mode": "full" if not args.no_prepare_index else "existing",
            "alain_version": manifest.get("alain_version"),
            "alain_binary_sha256": manifest.get("alain_binary_sha256"),
        },
        "index": index_summary,
        "run": {
            "selected": selected_count,
            "already_present": existing_count,
            "results": len(results),
            "errors": error_count,
        },
        "code_context": {
            "n": len(code),
            "hit_tasks": code_hits,
            "metrics": code_metrics_summary,
        },
        "history_search": {
            "n": len(history),
            "metrics": history_metrics_summary,
        },
    }


def print_summary(summary: Mapping[str, Any], out_dir: Path) -> None:
    print("\nAlain Retrieval Benchmark pilot")
    for kind in ("code_context", "history_search"):
        section = summary.get(kind) or {}
        if not section.get("n"):
            continue
        print(f"  {kind}: n={section['n']}")
        for name, value in (section.get("metrics") or {}).items():
            if value is None:
                continue
            print(f"    {name}: {value}")
    run = summary.get("run") or {}
    print(f"  results={run.get('results')} errors={run.get('errors')}")
    print(f"  wrote {out_dir / 'summary.json'}")


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    meta = load_meta(args.meta)
    tasks = load_jsonl(args.tasks)
    if not tasks:
        raise SystemExit(f"no tasks in {args.tasks}")
    verify_snapshot(args.repo, meta)
    validate_tasks(tasks, meta, args.repo)
    selected = select_tasks(tasks, args.instance, args.limit)
    if not selected:
        raise SystemExit("no tasks matched the selection")

    args.out.mkdir(parents=True, exist_ok=True)
    manifest_payload = {
        "benchmark": "alain-retrieval-pilot",
        "pilot": meta["name"],
        "repo": meta.get("repo"),
        "revision": meta["revision"],
        "tasks_sha256": file_sha256(args.tasks),
        "meta_sha256": file_sha256(args.meta),
        "query_variant": args.query_variant,
        "budget": args.budget,
        "max_items": args.max_items,
        "max_lines": args.max_lines,
        "include_tests": not args.no_tests,
        "history_limit": args.history_limit,
        "index_mode": "full" if not args.no_prepare_index else "existing",
        "alain_version": alain_version(args.alain),
        "alain_binary_sha256": binary_sha256(args.alain),
    }
    try:
        manifest = ensure_manifest(args.out, manifest_payload, resume=args.resume)
    except ManifestError as exc:
        raise SystemExit(str(exc)) from exc

    results_path = args.out / "results.jsonl"
    errors_path = args.out / "errors.jsonl"
    contexts_path = args.out / "contexts.jsonl"
    existing_ids: set[str] = set()
    if args.resume and results_path.is_file():
        existing_ids = {
            str(row["instance_id"])
            for row in load_jsonl(results_path)
            if row.get("instance_id")
        }
    pending = [task for task in selected if str(task["instance_id"]) not in existing_ids]

    index_summary = None
    if pending and not args.no_prepare_index:
        print(f"preparing index for {args.repo}")
        index_summary = prepare_index(args.alain, args.repo, args.threads)

    query = AlainQuery(
        binary=args.alain,
        budget=args.budget,
        max_items=args.max_items,
        max_lines=args.max_lines,
        include_tests=not args.no_tests,
        threads=args.threads,
    )
    mode = "a" if args.resume else "w"
    if not args.resume:
        contexts_path.unlink(missing_ok=True)
    generated = 0
    failed = 0
    started = time.perf_counter()

    with contextlib.ExitStack() as stack:
        results_file = stack.enter_context(results_path.open(mode, encoding="utf-8"))
        errors_file = stack.enter_context(errors_path.open(mode, encoding="utf-8"))
        contexts_file = (
            stack.enter_context(contexts_path.open(mode, encoding="utf-8"))
            if args.save_context
            else None
        )

        for index, task in enumerate(pending, start=1):
            instance_id = str(task["instance_id"])
            kind = str(task["kind"])
            variant, query_text = choose_query(task, args.query_variant)
            try:
                if kind == "code_context":
                    result = run_context(args.repo, query_text, query)
                    metrics = code_metrics(result.response, task["gold"]["files"])
                    record = {
                        "instance_id": instance_id,
                        "kind": kind,
                        "issue": (task.get("issue") or {}).get("number"),
                        "pr": (task.get("pr") or {}).get("number"),
                        "query_variant": variant,
                        "query": query_text,
                        "metrics": metrics,
                        "predicted_files": predicted_files(result.response),
                        "gold_files": sorted(task["gold"]["files"]),
                        "alain": response_metadata(
                            result.response,
                            elapsed_ms=result.elapsed_ms,
                            files=metrics["predicted_file_count"],
                        ),
                    }
                    raw_response = result.response
                    status = "ran"
                else:
                    response, elapsed_ms, response_bytes = run_history_search(
                        args.alain,
                        args.repo,
                        query_text,
                        args.history_limit,
                        args.threads,
                    )
                    metrics = history_metrics(response, task["gold"], args.history_limit)
                    record = {
                        "instance_id": instance_id,
                        "kind": kind,
                        "issue": (task.get("issue") or {}).get("number"),
                        "pr": (task.get("pr") or {}).get("number"),
                        "query_variant": variant,
                        "query": query_text,
                        "metrics": metrics,
                        "history": history_evidence(response),
                        "gold": dict(task["gold"]),
                        "alain": {
                            "elapsed_ms": round(elapsed_ms, 3),
                            "response_bytes": response_bytes,
                            "approx_response_tokens": round(response_bytes / 4.0),
                        },
                    }
                    raw_response = response
                    status = "ran"
                results_file.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
                results_file.flush()
                if contexts_file is not None:
                    contexts_file.write(
                        json.dumps(
                            {
                                "instance_id": instance_id,
                                "query_variant": variant,
                                "elapsed_ms": record["alain"]["elapsed_ms"],
                                "response": raw_response,
                            },
                            ensure_ascii=False,
                            sort_keys=True,
                        )
                        + "\n"
                    )
                    contexts_file.flush()
                generated += 1
                print(f"  [{index}/{len(pending)}] {instance_id} {kind} ({status})")
            except Exception as exc:  # one bad task must not stop the pilot
                failed += 1
                errors_file.write(
                    json.dumps(
                        {
                            "instance_id": instance_id,
                            "kind": kind,
                            "error": f"{type(exc).__name__}: {exc}",
                        },
                        ensure_ascii=False,
                        sort_keys=True,
                    )
                    + "\n"
                )
                errors_file.flush()
                print(f"  [{index}/{len(pending)}] {instance_id} {kind} ERROR: {type(exc).__name__}: {exc}")

    elapsed = round(time.perf_counter() - started, 3)
    summary = summarize_results(
        load_jsonl(results_path) if results_path.is_file() else [],
        meta,
        args,
        manifest,
        index_summary,
        len(selected),
        len(existing_ids),
        failed,
    )
    summary["run"]["seconds"] = elapsed
    (args.out / "summary.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print_summary(summary, args.out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
