#!/usr/bin/env python3
"""Score Alain as a SWE-Explore explorer.

SWE-Explore gives an issue and a repository snapshot and expects a ranked list
of ``(path, start, end)`` regions. That is the closest public interface to
Alain's one-shot ``context`` response, so the adapter turns each emitted item
into one ranked region and delegates every metric to SWE-Explore's own
``eval.py``. No agent, patch or LLM is involved.

The public benchmark file ships without issue text. Supply an issue map (or a
JSONL of SWE-bench rows with ``problem_statement``) prepared from the upstream
SWE-bench datasets; the runner does not download datasets itself.
"""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import json
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from pathlib import Path
from types import ModuleType
from typing import Any, Iterable, Mapping, Sequence

from alain_adapter import (
    AlainQuery,
    ManifestError,
    PathLocks,
    alain_version,
    binary_sha256,
    context_regions,
    context_stats,
    dump_jsonl,
    ensure_manifest,
    file_sha256,
    load_jsonl,
    load_manifest,
    response_metadata,
    run_context,
)

# Mirrors eval_runner.py's METRICS in SWE-Explore at the time of writing.
METRICS = [
    "precision",
    "recall",
    "f1_score",
    "hit_file_rate",
    "noise_file_rate",
    "hit_region_rate",
    "noise_region_rate",
    "weighted_core_coverage",
    "context_efficiency",
    "optional_coverage",
    "ndcg_at_100",
    "ndcg_at_300",
    "ndcg_at_500",
    "recall_at_100",
    "recall_at_300",
    "recall_at_500",
    "first_useful_hit",
]

PRINTED_METRICS = [
    "precision",
    "recall",
    "f1_score",
    "hit_file_rate",
    "hit_region_rate",
    "context_efficiency",
    "weighted_core_coverage",
    "recall_at_100",
    "ndcg_at_100",
    "first_useful_hit",
]


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Run one-shot Alain context retrieval as a SWE-Explore explorer and "
            "score it with SWE-Explore's evaluator."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument("--alain", default="alain", help="Path to the alain binary")
    parser.add_argument(
        "--bench",
        required=True,
        type=Path,
        help="SWE-Explore benchmark JSONL (one instance per line)",
    )
    parser.add_argument(
        "--swe-explore",
        required=True,
        type=Path,
        help="Path to the cloned SWE-Explore-Bench repository (for eval.py)",
    )
    parser.add_argument(
        "--repos",
        required=True,
        type=Path,
        help="Root containing the fetched repository snapshots",
    )
    parser.add_argument(
        "--issue-map",
        type=Path,
        default=None,
        help="JSON mapping {instance_id: issue text}; overrides issue-jsonl values",
    )
    parser.add_argument(
        "--issue-jsonl",
        type=Path,
        action="append",
        default=[],
        help=(
            "JSONL of SWE-bench rows with instance_id and problem_statement "
            "(repeatable). Useful for Verified, Pro and Multilingual rows."
        ),
    )
    parser.add_argument(
        "--top-k",
        default="5,10,20",
        help="Comma-separated region budgets to evaluate",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("eval/benchmarks/results/swe_explore"),
        help="Output directory",
    )
    parser.add_argument("--budget", type=int, default=8000, help="Context token budget")
    parser.add_argument("--max-lines", type=int, default=80, help="Maximum lines per item")
    parser.add_argument(
        "--no-tests",
        action="store_true",
        help="Exclude test declarations from the context pack",
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=None,
        help="Worker threads for the alain process (default: alain's own default)",
    )
    parser.add_argument(
        "--workers",
        type=int,
        default=1,
        help="Parallel issue workers; context calls on one snapshot are serialized",
    )
    parser.add_argument("--limit", type=int, default=0, help="Only process the first N instances")
    parser.add_argument(
        "--instance",
        action="append",
        default=[],
        help="Restrict generation to an instance id (repeatable; the instance_ prefix is optional)",
    )
    parser.add_argument(
        "--resume",
        action="store_true",
        help="Keep existing predictions and only generate missing instances",
    )
    parser.add_argument(
        "--skip-generate",
        action="store_true",
        help="Do not run alain; score the existing predictions.jsonl",
    )
    parser.add_argument(
        "--skip-score",
        action="store_true",
        help="Only generate predictions; do not run the SWE-Explore evaluator",
    )
    parser.add_argument(
        "--save-context",
        action="store_true",
        help="Persist full context responses to contexts.jsonl for later analysis",
    )
    args = parser.parse_args(argv)

    if args.workers < 1:
        parser.error("--workers must be >= 1")
    if args.budget < 1 or args.max_lines < 1:
        parser.error("--budget and --max-lines must be >= 1")
    if args.limit < 0:
        parser.error("--limit must be >= 0")
    if args.skip_generate and args.skip_score:
        parser.error("--skip-generate and --skip-score cannot both be set")
    try:
        args.top_ks = sorted({int(part.strip()) for part in args.top_k.split(",") if part.strip()})
    except ValueError as exc:
        parser.error(f"--top-k must be comma-separated integers: {exc}")
    if not args.top_ks or any(k < 1 for k in args.top_ks):
        parser.error("--top-k values must be positive")

    args.bench = args.bench.resolve()
    args.swe_explore = args.swe_explore.resolve()
    args.repos = args.repos.resolve()
    args.out = args.out.resolve()
    if args.issue_map is not None:
        args.issue_map = args.issue_map.resolve()
    args.issue_jsonl = [path.resolve() for path in args.issue_jsonl]
    return args


def load_evaluator_module(root: Path) -> ModuleType:
    eval_path = root / "eval.py"
    if not eval_path.is_file():
        raise SystemExit(
            f"{eval_path} not found. Pass --swe-explore with the cloned SWE-Explore-Bench repository."
        )
    spec = importlib.util.spec_from_file_location("swe_explore_upstream_eval", eval_path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot import SWE-Explore evaluator from {eval_path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    if not hasattr(module, "ExploreEvaluator"):
        raise SystemExit(f"{eval_path} does not define ExploreEvaluator")
    missing = [name for name in METRICS if not hasattr(module.ExploreEvaluator, f"evaluate_{name}")]
    if missing:
        raise SystemExit(
            "SWE-Explore eval.py is missing expected metric methods: " + ", ".join(missing)
        )
    return module


def upstream_revision(root: Path) -> str | None:
    if not (root / ".git").exists():
        return None
    completed = subprocess.run(
        ["git", "-C", str(root), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        return None
    return completed.stdout.strip() or None


def issue_key_variants(instance_id: str) -> Iterable[str]:
    yield instance_id
    if instance_id.startswith("instance_"):
        yield instance_id[len("instance_") :]
    else:
        yield f"instance_{instance_id}"


def load_issue_map(args: argparse.Namespace) -> dict[str, str]:
    issues: dict[str, str] = {}

    for path in args.issue_jsonl:
        if not path.is_file():
            raise SystemExit(f"issue JSONL not found: {path}")
        for row in load_jsonl(path):
            if not isinstance(row, Mapping):
                continue
            instance_id = str(row.get("instance_id") or row.get("original_inst_id") or "").strip()
            if not instance_id:
                continue
            value = row.get("problem_statement")
            if value is None:
                value = row.get("issue")
            if value is None:
                continue
            for key in issue_key_variants(instance_id):
                issues[key] = str(value)

    if args.issue_map is not None:
        if not args.issue_map.is_file():
            raise SystemExit(f"issue map not found: {args.issue_map}")
        payload = json.loads(args.issue_map.read_text(encoding="utf-8"))
        if isinstance(payload, list):
            rows = payload
        elif isinstance(payload, dict):
            rows = [{"instance_id": key, "problem_statement": value} for key, value in payload.items()]
        else:
            raise SystemExit(f"unsupported issue map shape in {args.issue_map}")
        for row in rows:
            if not isinstance(row, Mapping):
                continue
            instance_id = str(row.get("instance_id") or "").strip()
            value = row.get("problem_statement")
            if value is None:
                value = row.get("issue", "")
            if not instance_id or value is None:
                continue
            for key in issue_key_variants(instance_id):
                issues[key] = str(value)

    return issues


def issue_for(record: Mapping[str, Any], issues: Mapping[str, str]) -> str:
    instance_id = str(record.get("instance_id") or "")
    for key in issue_key_variants(instance_id):
        value = issues.get(key)
        if value:
            return value
    value = record.get("problem_statement") or record.get("issue") or ""
    return str(value)


def repo_owner_name(instance_id: str) -> tuple[str, str] | None:
    value = instance_id
    if value.startswith("instance_"):
        value = value[len("instance_") :]
    if "__" not in value:
        return None
    owner, rest = value.split("__", 1)
    name = rest.rsplit("-", 1)[0] if "-" in rest else rest
    if not owner or not name:
        return None
    return owner, name


def resolve_repo_dir(
    value: str | None,
    repos_root: Path,
    instance_id: str,
) -> Path | None:
    candidates: list[Path] = []
    if value:
        path = Path(value)
        if path.is_absolute():
            candidates.append(path)
        else:
            candidates.append(repos_root / path)
            if path.parts and path.parts[0] == repos_root.name:
                candidates.append(repos_root.joinpath(*path.parts[1:]))
            candidates.append(repos_root / path.name)

    bare_instance = instance_id[len("instance_") :] if instance_id.startswith("instance_") else instance_id
    candidates.append(repos_root / instance_id)
    candidates.append(repos_root / bare_instance)
    owner_name = repo_owner_name(instance_id)
    if owner_name:
        owner, name = owner_name
        candidates.extend(
            [
                repos_root / f"{owner}__{name}",
                repos_root / f"{owner}-{name}",
                repos_root / name,
            ]
        )

    seen: set[str] = set()
    for candidate in candidates:
        key = str(candidate)
        if key in seen:
            continue
        seen.add(key)
        if candidate.is_dir():
            return candidate.resolve()
    return None


def ensure_git_snapshot(repo_dir: Path) -> bool:
    """Give an archive snapshot an empty git repo so Alain can open it.

    SWE-Explore snapshots are GitHub archives without ``.git``. Alain currently
    requires a git worktree to resolve a repository root. The harness adds an
    empty repository; no history is available, and ``--no-diff`` is used, so
    retrieval is measured on the snapshot tree alone.
    """

    if (repo_dir / ".git").exists():
        return False
    completed = subprocess.run(
        ["git", "-C", str(repo_dir), "init", "--quiet"],
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(f"git init failed in {repo_dir}: {completed.stderr.strip()}")
    return True


def select_records(
    records: Sequence[Mapping[str, Any]],
    instances: Sequence[str],
    limit: int,
) -> list[Mapping[str, Any]]:
    selected = [
        record
        for record in records
        if (record.get("ground_truth") or {}).get("read_core_regions")
    ]
    if instances:
        wanted = set(instances)
        selected = [
            record
            for record in selected
            if any(key in wanted for key in issue_key_variants(str(record.get("instance_id") or "")))
        ]
    if limit:
        selected = selected[:limit]
    return selected


def _load_existing_ids(path: Path) -> set[str]:
    if not path.is_file():
        return set()
    try:
        return {
            str(record["instance_id"])
            for record in load_jsonl(path)
            if record.get("instance_id")
        }
    except (OSError, json.JSONDecodeError):
        return set()


def _generate_one(
    record: Mapping[str, Any],
    args: argparse.Namespace,
    issues: Mapping[str, str],
    query: AlainQuery,
    locks: PathLocks,
    save_context: bool,
) -> tuple[Mapping[str, Any], dict[str, Any] | None, dict[str, Any] | None, str | None]:
    instance_id = str(record.get("instance_id") or "")
    try:
        issue = issue_for(record, issues)
        if not issue.strip():
            raise RuntimeError("no issue text; pass --issue-map or --issue-jsonl")
        repo_dir = resolve_repo_dir(record.get("repo_dir"), args.repos, instance_id)
        if repo_dir is None:
            raise RuntimeError(
                f"repository snapshot not found under {args.repos} "
                f"(repo_dir={record.get('repo_dir')!r})"
            )
        with locks.for_path(repo_dir):
            ensure_git_snapshot(repo_dir)
            result = run_context(repo_dir, issue, query)
        regions = context_regions(result.response)
        prediction = {
            "instance_id": instance_id,
            "regions": regions,
            "alain": response_metadata(
                result.response, elapsed_ms=result.elapsed_ms, files=len({r["path"] for r in regions})
            ),
        }
        raw = (
            {
                "instance_id": instance_id,
                "elapsed_ms": round(result.elapsed_ms, 3),
                "response": result.response,
            }
            if save_context
            else None
        )
        return record, prediction, raw, None
    except Exception as exc:  # keep one bad snapshot from stopping the run
        return record, None, None, f"{type(exc).__name__}: {exc}"


def generate(
    records: Sequence[Mapping[str, Any]],
    issues: Mapping[str, str],
    args: argparse.Namespace,
    query: AlainQuery,
) -> dict[str, int]:
    args.out.mkdir(parents=True, exist_ok=True)
    predictions_path = args.out / "predictions.jsonl"
    errors_path = args.out / "errors.jsonl"
    contexts_path = args.out / "contexts.jsonl"

    existing_ids = _load_existing_ids(predictions_path) if args.resume else set()
    pending = [record for record in records if str(record.get("instance_id")) not in existing_ids]
    mode = "a" if args.resume else "w"
    if not args.resume:
        for stale in (errors_path, contexts_path):
            stale.unlink(missing_ok=True)

    locks = PathLocks()
    generated = 0
    failed = 0
    started = time.monotonic()

    with contextlib.ExitStack() as stack:
        predictions_file = stack.enter_context(predictions_path.open(mode, encoding="utf-8"))
        errors_file = stack.enter_context(errors_path.open(mode, encoding="utf-8"))
        contexts_file = (
            stack.enter_context(contexts_path.open(mode, encoding="utf-8"))
            if args.save_context
            else None
        )

        def record_outcome(
            record: Mapping[str, Any],
            prediction: dict[str, Any] | None,
            raw: dict[str, Any] | None,
            error: str | None,
        ) -> None:
            nonlocal generated, failed
            if error is not None or prediction is None:
                failed += 1
                errors_file.write(
                    json.dumps(
                        {
                            "instance_id": record.get("instance_id"),
                            "error": error or "unknown error",
                        },
                        ensure_ascii=False,
                        sort_keys=True,
                    )
                    + "\n"
                )
                errors_file.flush()
                print(f"  error {record.get('instance_id')}: {error}")
                return
            predictions_file.write(
                json.dumps(prediction, ensure_ascii=False, sort_keys=True) + "\n"
            )
            predictions_file.flush()
            if raw is not None and contexts_file is not None:
                contexts_file.write(json.dumps(raw, ensure_ascii=False, sort_keys=True) + "\n")
                contexts_file.flush()
            generated += 1

        total = len(pending)
        if total:
            if args.workers == 1:
                for index, record in enumerate(pending, start=1):
                    outcome = _generate_one(
                        record, args, issues, query, locks, args.save_context
                    )
                    record_outcome(*outcome)
                    _progress(
                        index, total, started, generated, failed, str(record.get("instance_id"))
                    )
            else:
                with ThreadPoolExecutor(max_workers=args.workers) as pool:
                    futures = {
                        pool.submit(
                            _generate_one, record, args, issues, query, locks, args.save_context
                        ): record
                        for record in pending
                    }
                    for index, future in enumerate(as_completed(futures), start=1):
                        record = futures[future]
                        try:
                            outcome = future.result()
                        except Exception as exc:
                            outcome = (record, None, None, f"{type(exc).__name__}: {exc}")
                        record_outcome(*outcome)
                        _progress(
                            index,
                            total,
                            started,
                            generated,
                            failed,
                            str(record.get("instance_id")),
                        )

        print(
            f"generated {generated} prediction(s), {failed} error(s), "
            f"{len(existing_ids)} already present"
        )
    return {
        "selected": len(records),
        "existing": len(existing_ids),
        "pending": len(pending),
        "generated": generated,
        "failed": failed,
        "seconds": round(time.monotonic() - started, 3),
    }


def _progress(
    index: int,
    total: int,
    started: float,
    generated: int,
    failed: int,
    instance_id: str,
) -> None:
    elapsed = max(time.monotonic() - started, 1e-9)
    rate = index / elapsed
    remaining = total - index
    eta = remaining / rate if rate > 0 else 0.0
    print(
        f"  [{index}/{total}] {instance_id} "
        f"(ok={generated}, errors={failed}, {rate:.2f}/s, ETA {eta:.0f}s)"
    )


def _load_predictions(path: Path) -> list[dict[str, Any]]:
    if not path.is_file():
        raise SystemExit(f"no predictions found at {path}; run without --skip-generate first")
    predictions = [record for record in load_jsonl(path) if record.get("instance_id")]
    if not predictions:
        raise SystemExit(f"no prediction records in {path}")
    return predictions


def _ground_truth_paths(ground_truth: Mapping[str, Any]) -> set[str]:
    paths: set[str] = set()
    for key in ("read_core_files", "modified_core_files", "main_files"):
        paths.update(str(path) for path in ground_truth.get(key) or [])
    for key in ("read_core_regions",):
        for region in ground_truth.get(key) or []:
            if isinstance(region, Mapping) and region.get("path"):
                paths.add(str(region["path"]))
    for regions in (ground_truth.get("read_optional_regions_map") or {}).values():
        for region in regions or []:
            if isinstance(region, Mapping) and region.get("path"):
                paths.add(str(region["path"]))
    for files in (ground_truth.get("read_optional_files_map") or {}).values():
        paths.update(str(path) for path in files or [])
    return paths


def build_file_line_counts(
    records: Sequence[Mapping[str, Any]],
    args: argparse.Namespace,
) -> dict[str, dict[str, int]]:
    counts: dict[str, dict[str, int]] = {}
    for record in records:
        instance_id = str(record.get("instance_id") or "")
        repo_dir = resolve_repo_dir(record.get("repo_dir"), args.repos, instance_id)
        if repo_dir is None:
            continue
        per_file: dict[str, int] = {}
        for relative in _ground_truth_paths(record.get("ground_truth") or {}):
            path = repo_dir / relative
            if not path.is_file():
                continue
            try:
                per_file[relative] = len(path.read_text(encoding="utf-8", errors="ignore").splitlines())
            except OSError:
                continue
        if per_file:
            counts[instance_id] = per_file
    return counts


def _mean_metrics(rows: Sequence[Mapping[str, Any]]) -> dict[str, float]:
    if not rows:
        return {metric: 0.0 for metric in METRICS}
    totals = {metric: 0.0 for metric in METRICS}
    for row in rows:
        metrics = row.get("metrics") or {}
        for metric in METRICS:
            value = metrics.get(metric, 0.0)
            totals[metric] += float(value) if isinstance(value, (int, float)) else 0.0
    return {
        metric: round(total / len(rows), 6) for metric, total in totals.items()
    }


def score(
    predictions: Sequence[Mapping[str, Any]],
    records: Sequence[Mapping[str, Any]],
    args: argparse.Namespace,
) -> dict[str, Any]:
    evaluator_module = load_evaluator_module(args.swe_explore)
    file_line_counts = build_file_line_counts(records, args)
    evaluator = evaluator_module.ExploreEvaluator(args.bench, file_line_counts=file_line_counts)
    records_by_id = {str(record.get("instance_id") or ""): record for record in records}

    rows_by_k: dict[int, list[dict[str, Any]]] = {k: [] for k in args.top_ks}
    score_errors: list[dict[str, Any]] = []

    for index, prediction in enumerate(predictions, start=1):
        instance_id = str(prediction.get("instance_id") or "")
        record = records_by_id.get(instance_id)
        print(f"  scoring [{index}/{len(predictions)}] {instance_id}")
        if record is None:
            score_errors.append({"instance_id": instance_id, "error": "missing_bench_record"})
            continue
        raw_regions = prediction.get("regions") or []
        regions = [
            (str(region["path"]), int(region["start"]), int(region["end"]))
            for region in raw_regions
            if isinstance(region, Mapping) and region.get("path")
        ]
        ground_truth = record.get("ground_truth") or {}
        per_file_lines = file_line_counts.get(instance_id, {})
        evaluator._current_instance_id = instance_id
        evaluator._current_file_line_counts = per_file_lines
        try:
            for k in args.top_ks:
                sliced = regions[:k]
                metrics = {
                    metric: float(
                        getattr(evaluator, f"evaluate_{metric}")(sliced, ground_truth)
                    )
                    for metric in METRICS
                }
                rows_by_k[k].append(
                    {
                        "instance_id": instance_id,
                        "explorer": "alain",
                        "regions": [
                            {"path": path, "start": start, "end": end}
                            for path, start, end in sliced
                        ],
                        "metrics": metrics,
                        "num_regions": min(len(regions), k),
                    }
                )
        except Exception as exc:
            score_errors.append(
                {
                    "instance_id": instance_id,
                    "error": "evaluate_failed",
                    "error_detail": f"{type(exc).__name__}: {exc}",
                }
            )

    results_root = args.out / "results" / "alain"
    results_root.mkdir(parents=True, exist_ok=True)
    for k, rows in rows_by_k.items():
        dump_jsonl(results_root / f"top{k}.jsonl", rows)
    if score_errors:
        dump_jsonl(args.out / "score_errors.jsonl", score_errors)

    summary: dict[str, Any] = {}
    for k, rows in rows_by_k.items():
        by_dataset: dict[str, list[dict[str, Any]]] = {}
        for row in rows:
            record = records_by_id.get(str(row["instance_id"])) or {}
            dataset = str(record.get("dataset") or "unknown")
            by_dataset.setdefault(dataset, []).append(row)
        summary[str(k)] = {
            "num_evaluated": len(rows),
            "metrics": _mean_metrics(rows),
            "by_dataset": {
                name: {"num_evaluated": len(group), "metrics": _mean_metrics(group)}
                for name, group in sorted(by_dataset.items())
            },
        }
        print(
            f"  top{k}: {len(rows)} evaluated, "
            f"precision={summary[str(k)]['metrics']['precision']:.3f}, "
            f"recall={summary[str(k)]['metrics']['recall']:.3f}, "
            f"f1={summary[str(k)]['metrics']['f1_score']:.3f}"
        )
    return {"results": summary, "score_errors": len(score_errors)}


def write_summary(
    args: argparse.Namespace,
    records: Sequence[Mapping[str, Any]],
    predictions: Sequence[Mapping[str, Any]],
    generation: Mapping[str, Any] | None,
    scored: Mapping[str, Any] | None,
    manifest: Mapping[str, Any] | None,
) -> dict[str, Any]:
    records_by_id = {str(record.get("instance_id") or ""): record for record in records}
    summary: dict[str, Any] = {
        "benchmark": "swe-explore",
        "measurement": "one-shot ranked regions; no agent, no patch, no history",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "manifest": dict(manifest) if manifest is not None else None,
        "config": {
            "top_k": args.top_ks,
            "budget": args.budget,
            "max_items": max(args.top_ks),
            "max_lines": args.max_lines,
            "include_tests": not args.no_tests,
            "threads": args.threads,
            "workers": args.workers,
            "limit": args.limit,
            "resume": args.resume,
            "alain_version": alain_version(args.alain),
            "alain_binary_sha256": binary_sha256(args.alain),
            "swe_explore_revision": upstream_revision(args.swe_explore),
            "bench": str(args.bench),
            "bench_sha256": file_sha256(args.bench),
            "repos": str(args.repos),
            "issue_map": str(args.issue_map) if args.issue_map else None,
            "issue_map_sha256": file_sha256(args.issue_map) if args.issue_map else None,
            "issue_jsonl": [str(path) for path in args.issue_jsonl],
        },
        "generation": dict(generation) if generation is not None else None,
        "context": context_stats(predictions),
    }
    if scored is not None:
        summary["results"] = scored.get("results", {})
        summary["score_errors"] = scored.get("score_errors", 0)
        summary["datasets"] = sorted(
            {
                str((records_by_id.get(str(prediction.get("instance_id"))) or {}).get("dataset") or "unknown")
                for prediction in predictions
            }
        )
    path = args.out / "summary.json"
    path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return summary


def print_summary(summary: Mapping[str, Any], out_dir: Path) -> None:
    print("\nSWE-Explore retrieval summary")
    context = summary.get("context") or {}
    if context.get("mean_context_tokens") is not None:
        print(
            "  Alain: "
            f"{context.get('mean_items')} mean regions, "
            f"{context.get('mean_context_tokens')} mean tokens, "
            f"{context.get('mean_context_elapsed_ms_including_index')} mean ms/call"
        )
    for k, entry in sorted((summary.get("results") or {}).items(), key=lambda item: int(item[0])):
        metrics = entry.get("metrics") or {}
        values = " ".join(f"{name}={metrics.get(name, 0.0):.3f}" for name in PRINTED_METRICS)
        print(f"  top{k}: n={entry.get('num_evaluated')} {values}")
    print(f"  wrote {out_dir / 'summary.json'}")


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    if not args.bench.is_file():
        raise SystemExit(f"benchmark file not found: {args.bench}")
    if not args.repos.is_dir():
        raise SystemExit(f"repos root not found: {args.repos}")
    records = [record for record in load_jsonl(args.bench) if record.get("instance_id")]
    selected = select_records(records, args.instance, args.limit)
    if not selected:
        raise SystemExit("no SWE-Explore instances matched the selection")
    issues = load_issue_map(args)
    query = AlainQuery(
        binary=args.alain,
        budget=args.budget,
        max_items=max(args.top_ks),
        max_lines=args.max_lines,
        include_tests=not args.no_tests,
        threads=args.threads,
    )
    args.out.mkdir(parents=True, exist_ok=True)

    generation: dict[str, Any] | None = None
    manifest: dict[str, Any] | None = None
    if not args.skip_generate:
        manifest = {
            "benchmark": "swe-explore",
            "query": {
                "alain_version": alain_version(args.alain),
                "alain_binary_sha256": binary_sha256(args.alain),
                "budget": query.budget,
                "max_items": query.max_items,
                "max_lines": query.max_lines,
                "include_tests": query.include_tests,
            },
            "inputs": {
                "bench": str(args.bench),
                "bench_sha256": file_sha256(args.bench),
                "repos": str(args.repos),
                "issue_map": str(args.issue_map) if args.issue_map else None,
                "issue_map_sha256": file_sha256(args.issue_map) if args.issue_map else None,
                "issue_jsonl": [
                    {"path": str(path), "sha256": file_sha256(path)}
                    for path in args.issue_jsonl
                ],
            },
        }
        try:
            ensure_manifest(args.out, manifest, resume=args.resume)
        except ManifestError as exc:
            raise SystemExit(str(exc)) from exc
        print(
            f"generating {len(selected)} prediction(s) "
            f"(budget={query.budget}, max_items={query.max_items}, "
            f"top_k={args.top_ks})"
        )
        generation = generate(selected, issues, args, query)
    else:
        manifest = load_manifest(args.out)

    predictions = _load_predictions(args.out / "predictions.jsonl")
    scored: dict[str, Any] | None = None
    if not args.skip_score:
        print(f"scoring {len(predictions)} prediction(s) with SWE-Explore")
        scored = score(predictions, records, args)
    summary = write_summary(args, records, predictions, generation, scored, manifest)
    print_summary(summary, args.out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
