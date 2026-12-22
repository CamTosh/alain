#!/usr/bin/env python3
"""Run ContextBench retrieval scoring against Alain.

ContextBench scores the files, definitions, spans and lines an agent read while
solving an issue. Alain is not an agent, so this adapter represents one
``alain context`` call as one ContextBench trajectory step. It measures the
retrieval surface only: no patch is generated and EditLoc is deliberately
omitted from the output.

The upstream ContextBench package must be importable (clone its repository and
pass ``--contextbench``), because repository checkout, gold loading and the
metric definitions are theirs. Predictions are written in ContextBench's
unified trajectory format so they can also be scored with its own CLI.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Mapping, Sequence

from alain_adapter import (
    AlainQuery,
    ManifestError,
    PathLocks,
    alain_version,
    binary_sha256,
    context_stats,
    contextbench_prediction,
    dump_jsonl,
    ensure_manifest,
    file_sha256,
    load_jsonl,
    load_manifest,
    run_context,
)

PARQUET_COLUMNS = (
    "instance_id",
    "original_inst_id",
    "repo",
    "repo_url",
    "base_commit",
    "problem_statement",
    "language",
    "source",
)


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Run one-step Alain context retrieval against ContextBench and score "
            "it with the upstream evaluator."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument("--alain", default="alain", help="Path to the alain binary")
    parser.add_argument(
        "--gold",
        required=True,
        type=Path,
        help="ContextBench gold parquet or JSONL file; it must also expose the issue fields",
    )
    parser.add_argument(
        "--contextbench",
        type=Path,
        default=None,
        help="Path to the cloned ContextBench repository; required unless contextbench is importable",
    )
    parser.add_argument(
        "--cache",
        type=Path,
        default=None,
        help="Repository cache/worktree root (default: OUT/repos)",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("eval/benchmarks/results/contextbench"),
        help="Output directory",
    )
    parser.add_argument("--budget", type=int, default=8000, help="Context token budget")
    parser.add_argument("--max-items", type=int, default=24, help="Maximum emitted items")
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
        help="Parallel issue workers. Different instances of the same repo+commit share a lock",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=0,
        help="Only process the first N selected instances",
    )
    parser.add_argument(
        "--instance",
        action="append",
        default=[],
        help="Restrict generation to an instance id (repeatable; matches instance_id or original_inst_id)",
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
        help="Only generate predictions; do not run the ContextBench evaluator",
    )
    parser.add_argument(
        "--save-context",
        action="store_true",
        help="Persist full context responses to contexts.jsonl for later analysis",
    )
    args = parser.parse_args(argv)

    if args.workers < 1:
        parser.error("--workers must be >= 1")
    if args.budget < 1 or args.max_items < 1 or args.max_lines < 1:
        parser.error("--budget, --max-items and --max-lines must be >= 1")
    if args.limit < 0:
        parser.error("--limit must be >= 0")
    if args.skip_generate and args.skip_score:
        parser.error("--skip-generate and --skip-score cannot both be set")
    if args.cache is None:
        args.cache = args.out / "repos"
    args.cache = args.cache.resolve()
    args.out = args.out.resolve()
    args.gold = args.gold.resolve()
    if args.contextbench is not None:
        args.contextbench = args.contextbench.resolve()
    return args


def ensure_contextbench(root: Path | None) -> None:
    if root is not None:
        if not root.is_dir():
            raise SystemExit(
                f"ContextBench checkout not found: {root}\n"
                "Clone https://github.com/EuniAI/ContextBench and pass --contextbench."
            )
        if str(root) not in sys.path:
            sys.path.insert(0, str(root))
    try:
        import contextbench  # noqa: F401
        from contextbench.core import checkout  # noqa: F401
    except ImportError as exc:
        raise SystemExit(
            "ContextBench is not importable. Clone the repository and install its "
            "requirements (pyarrow, tree-sitter, tree-sitter-language-pack), then "
            "pass --contextbench /path/to/ContextBench.\n"
            f"Import error: {exc}"
        ) from exc
    install_language_compat()


def install_language_compat() -> None:
    """Alias ContextBench's ``c_sharp`` name to the language pack's ``csharp``.

    ContextBench maps ``.cs`` files to ``c_sharp``. The Python 3.12+ fallback,
    ``tree-sitter-language-pack``, exposes the parser as ``csharp``. Without the
    alias, every task whose gold context touches a C# file fails scoring even
    though the prediction itself is valid.
    """

    try:
        from contextbench.extractors import treesitter
    except ImportError:
        return
    if getattr(treesitter, "_alain_csharp_alias", False):
        return
    original_get_parser = getattr(treesitter, "_get_parser", None)
    if original_get_parser is None:
        return

    def get_parser_with_alias(language: str):
        try:
            return original_get_parser(language)
        except Exception:
            if language == "c_sharp":
                return original_get_parser("csharp")
            raise

    treesitter._get_parser = get_parser_with_alias
    parsers = getattr(treesitter, "_PARSERS", None)
    if isinstance(parsers, dict):
        parsers.clear()
    treesitter._alain_csharp_alias = True


def contextbench_revision(root: Path | None) -> str | None:
    if root is None or not (root / ".git").exists():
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


def load_rows(path: Path) -> list[dict[str, Any]]:
    """Load the issue fields from a ContextBench parquet or JSONL file."""

    if not path.is_file():
        raise SystemExit(f"gold file not found: {path}")

    suffix = path.suffix.lower()
    raw_rows: list[dict[str, Any]]
    if suffix == ".parquet":
        try:
            import pyarrow.parquet as pq
        except ImportError as exc:
            raise SystemExit(
                "pyarrow is required to read ContextBench parquet gold files "
                "(pip install pyarrow)."
            ) from exc
        parquet = pq.ParquetFile(path)
        available = set(parquet.schema_arrow.names)
        columns = [column for column in PARQUET_COLUMNS if column in available]
        if "instance_id" not in available and "original_inst_id" not in available:
            raise SystemExit(f"{path} has neither instance_id nor original_inst_id")
        raw_rows = parquet.read(columns=columns).to_pylist()
    elif suffix in {".jsonl", ".ndjson", ".json"}:
        if suffix == ".json":
            payload = json.loads(path.read_text(encoding="utf-8"))
            raw_rows = payload if isinstance(payload, list) else [payload]
        else:
            raw_rows = load_jsonl(path)
    else:
        raise SystemExit(
            f"unsupported gold file extension for {path}; use a parquet or JSONL file"
        )

    rows: list[dict[str, Any]] = []
    for raw in raw_rows:
        if not isinstance(raw, Mapping):
            continue
        instance_id = str(raw.get("instance_id") or raw.get("original_inst_id") or "").strip()
        if not instance_id:
            continue
        original_id = str(raw.get("original_inst_id") or "").strip()
        repo = str(raw.get("repo") or "").strip()
        repo_url = str(raw.get("repo_url") or "").strip()
        if not repo_url and repo:
            repo_url = f"https://github.com/{repo}.git"
        commit = str(raw.get("base_commit") or raw.get("commit") or "").strip()
        problem = raw.get("problem_statement") or ""
        if not isinstance(problem, str):
            problem = str(problem)
        rows.append(
            {
                "instance_id": instance_id,
                "original_inst_id": original_id,
                "repo": repo,
                "repo_url": repo_url,
                "commit": commit,
                "problem_statement": problem,
                "language": str(raw.get("language") or ""),
                "source": str(raw.get("source") or ""),
            }
        )
    return rows


def select_rows(
    rows: Sequence[Mapping[str, Any]],
    instances: Sequence[str],
    limit: int,
) -> list[Mapping[str, Any]]:
    selected = list(rows)
    if instances:
        wanted = set(instances)
        selected = [
            row
            for row in selected
            if row["instance_id"] in wanted or row["original_inst_id"] in wanted
        ]
    if limit:
        selected = selected[:limit]
    return selected


def _load_existing_ids(path: Path) -> set[str]:
    if not path.is_file():
        return set()
    ids: set[str] = set()
    try:
        for record in load_jsonl(path):
            instance_id = record.get("instance_id")
            if instance_id:
                ids.add(str(instance_id))
    except (OSError, json.JSONDecodeError):
        return set()
    return ids


def _generate_one(
    row: Mapping[str, Any],
    args: argparse.Namespace,
    query: AlainQuery,
    locks: PathLocks,
    save_context: bool,
) -> tuple[Mapping[str, Any], dict[str, Any] | None, dict[str, Any] | None, str | None]:
    instance_id = str(row["instance_id"])
    try:
        if not row["repo_url"]:
            raise RuntimeError("instance has no repo_url")
        if not row["commit"]:
            raise RuntimeError("instance has no base_commit")
        if not row["problem_statement"].strip():
            raise RuntimeError("instance has an empty problem_statement")

        from contextbench.core import checkout

        repo_dir = checkout(
            str(row["repo_url"]),
            str(row["commit"]),
            str(args.cache),
            verbose=False,
        )
        if not repo_dir:
            raise RuntimeError("contextbench checkout failed")

        with locks.for_path(str(repo_dir)):
            result = run_context(repo_dir, str(row["problem_statement"]), query)

        prediction = contextbench_prediction(
            result.response,
            instance_id=instance_id,
            repo_url=str(row["repo_url"]),
            commit=str(row["commit"]),
            elapsed_ms=result.elapsed_ms,
        )
        raw = (
            {
                "instance_id": instance_id,
                "elapsed_ms": round(result.elapsed_ms, 3),
                "response": result.response,
            }
            if save_context
            else None
        )
        return row, prediction, raw, None
    except Exception as exc:  # keep one bad repository from stopping the run
        return row, None, None, f"{type(exc).__name__}: {exc}"


def generate(
    rows: Sequence[Mapping[str, Any]],
    args: argparse.Namespace,
    query: AlainQuery,
) -> dict[str, int]:
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    predictions_path = out / "predictions.jsonl"
    errors_path = out / "errors.jsonl"
    contexts_path = out / "contexts.jsonl"

    existing_ids = _load_existing_ids(predictions_path) if args.resume else set()
    pending = [row for row in rows if row["instance_id"] not in existing_ids]

    mode = "a" if args.resume else "w"
    if not args.resume:
        for stale in (errors_path, contexts_path):
            stale.unlink(missing_ok=True)
    generated = 0
    failed = 0
    started = time.monotonic()
    locks = PathLocks()

    with contextlib.ExitStack() as stack:
        predictions_file = stack.enter_context(predictions_path.open(mode, encoding="utf-8"))
        errors_file = stack.enter_context(errors_path.open(mode, encoding="utf-8"))
        contexts_file = (
            stack.enter_context(contexts_path.open(mode, encoding="utf-8"))
            if args.save_context
            else None
        )

        def record(
            row: Mapping[str, Any],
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
                            "instance_id": row["instance_id"],
                            "error": error or "unknown error",
                        },
                        ensure_ascii=False,
                        sort_keys=True,
                    )
                    + "\n"
                )
                errors_file.flush()
                print(f"  error {row['instance_id']}: {error}")
                return
            predictions_file.write(json.dumps(prediction, ensure_ascii=False, sort_keys=True) + "\n")
            predictions_file.flush()
            if raw is not None and contexts_file is not None:
                contexts_file.write(json.dumps(raw, ensure_ascii=False, sort_keys=True) + "\n")
                contexts_file.flush()
            generated += 1

        total = len(pending)
        if total:
            if args.workers == 1:
                for index, row in enumerate(pending, start=1):
                    outcome = _generate_one(row, args, query, locks, args.save_context)
                    record(*outcome)
                    _progress(index, total, started, generated, failed, str(row["instance_id"]))
            else:
                with ThreadPoolExecutor(max_workers=args.workers) as pool:
                    futures = {
                        pool.submit(
                            _generate_one, row, args, query, locks, args.save_context
                        ): row
                        for row in pending
                    }
                    for index, future in enumerate(as_completed(futures), start=1):
                        row = futures[future]
                        try:
                            outcome = future.result()
                        except Exception as exc:  # defensive: _generate_one catches its own
                            outcome = (row, None, None, f"{type(exc).__name__}: {exc}")
                        record(*outcome)
                        _progress(
                            index, total, started, generated, failed, str(row["instance_id"])
                        )
        print(
            f"generated {generated} prediction(s), {failed} error(s), "
            f"{len(existing_ids)} already present"
        )

    return {
        "selected": len(rows),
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
        raise SystemExit(
            f"no predictions found at {path}; run without --skip-generate first"
        )
    predictions = [record for record in load_jsonl(path) if record.get("instance_id")]
    if not predictions:
        raise SystemExit(f"no prediction records in {path}")
    return predictions


def _aggregate_groups(
    results: Sequence[Mapping[str, Any]],
    rows_by_id: Mapping[str, Mapping[str, Any]],
    key: str,
) -> dict[str, Any]:
    groups: dict[str, list[Mapping[str, Any]]] = {}
    for result in results:
        row = rows_by_id.get(str(result.get("instance_id") or ""))
        value = str((row or {}).get(key) or "").strip() or "unknown"
        groups.setdefault(value, []).append(result)
    from contextbench.evaluate import aggregate_results

    return {
        name: aggregate_results(list(group))
        for name, group in sorted(groups.items())
    }


def score(
    predictions: Sequence[Mapping[str, Any]],
    args: argparse.Namespace,
    rows_by_id: Mapping[str, Mapping[str, Any]],
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    from contextbench.evaluate import aggregate_results, evaluate_instance
    from contextbench.extractors import available as tree_sitter_available
    from contextbench.parsers import GoldLoader

    if not tree_sitter_available():
        raise SystemExit(
            "ContextBench symbol metrics need tree-sitter and a parser pack "
            "(pip install tree-sitter-language-pack==0.7.2)"
        )

    loader = GoldLoader(str(args.gold))
    results: list[dict[str, Any]] = []
    log_path = args.out / "evaluate.log"

    with log_path.open("a", encoding="utf-8") as log:
        with contextlib.redirect_stderr(log):
            total = len(predictions)
            for index, prediction in enumerate(predictions, start=1):
                instance_id = str(prediction.get("instance_id") or "")
                print(f"  scoring [{index}/{total}] {instance_id}")
                gold = loader.get(instance_id)
                if gold is None:
                    result: dict[str, Any] = {
                        "instance_id": instance_id,
                        "error": "missing_gold",
                    }
                else:
                    try:
                        result = evaluate_instance(
                            instance_id, gold, dict(prediction), str(args.cache)
                        )
                    except Exception as exc:  # keep one bad instance from stopping the run
                        result = {
                            "instance_id": instance_id,
                            "error": "evaluate_failed",
                            "error_detail": f"{type(exc).__name__}: {exc}",
                        }
                    # This harness never predicts an edit, so EditLoc would be
                    # computed from ContextBench's fallback to the gold patch and
                    # would be meaningless. Do not publish it.
                    result.pop("editloc", None)
                result["instance_id"] = instance_id
                results.append(result)
                print(
                    f"  scored [{index}/{total}] {instance_id}"
                    + (f" ({result.get('error')})" if result.get("error") else "")
                )

    results_path = args.out / "results.jsonl"
    dump_jsonl(results_path, results)
    aggregate = aggregate_results(results)
    return results, aggregate


def write_summary(
    args: argparse.Namespace,
    rows_by_id: Mapping[str, Mapping[str, Any]],
    predictions: Sequence[Mapping[str, Any]],
    results: Sequence[Mapping[str, Any]] | None,
    generation: Mapping[str, Any] | None,
    manifest: Mapping[str, Any] | None,
) -> dict[str, Any]:
    summary: dict[str, Any] = {
        "benchmark": "contextbench",
        "measurement": "one-step retrieval; no patch and no EditLoc",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "manifest": dict(manifest) if manifest is not None else None,
        "config": {
            "budget": args.budget,
            "max_items": args.max_items,
            "max_lines": args.max_lines,
            "include_tests": not args.no_tests,
            "threads": args.threads,
            "workers": args.workers,
            "limit": args.limit,
            "resume": args.resume,
            "alain_version": alain_version(args.alain),
            "alain_binary_sha256": binary_sha256(args.alain),
            "contextbench_revision": contextbench_revision(args.contextbench),
            "gold": str(args.gold),
            "gold_sha256": file_sha256(args.gold),
        },
        "generation": dict(generation) if generation is not None else None,
        "context": context_stats(predictions),
    }
    if results is not None:
        from contextbench.evaluate import aggregate_results

        aggregate = aggregate_results(list(results))
        summary["scoring"] = {
            "num_total": aggregate.get("num_total"),
            "num_valid": aggregate.get("num_valid"),
        }
        summary["overall"] = aggregate
        summary["by_source"] = _aggregate_groups(results, rows_by_id, "source")
        summary["by_language"] = _aggregate_groups(results, rows_by_id, "language")
    path = args.out / "summary.json"
    path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return summary


def print_summary(summary: Mapping[str, Any], out_dir: Path) -> None:
    print("\nContextBench retrieval summary")
    scoring = summary.get("scoring") or {}
    if scoring:
        print(
            f"  valid={scoring.get('num_valid')}/{scoring.get('num_total')} "
            f"({summary.get('config', {}).get('budget')} token budget)"
        )
    aggregate = summary.get("overall") or {}
    for gran in ("file", "symbol", "span", "line"):
        metrics = aggregate.get(f"final_{gran}")
        if metrics:
            print(
                f"  {gran:<6} coverage={metrics['coverage']:.3f} "
                f"precision={metrics['precision']:.3f}"
            )
        auc = aggregate.get(f"traj_auc_{gran}")
        if auc is not None:
            print(f"  {gran:<6} AUC={auc:.3f}")
    context = summary.get("context") or {}
    if context.get("mean_context_tokens") is not None:
        print(
            "  Alain: "
            f"{context.get('mean_items')} mean items, "
            f"{context.get('mean_context_tokens')} mean tokens, "
            f"{context.get('mean_context_elapsed_ms_including_index')} mean ms/call"
        )
    print(f"  wrote {out_dir / 'summary.json'}")


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    ensure_contextbench(args.contextbench)
    rows = load_rows(args.gold)
    selected = select_rows(rows, args.instance, args.limit)
    if not selected:
        raise SystemExit("no ContextBench instances matched the selection")
    rows_by_id = {str(row["instance_id"]): row for row in rows}

    args.out.mkdir(parents=True, exist_ok=True)
    query = AlainQuery(
        binary=args.alain,
        budget=args.budget,
        max_items=args.max_items,
        max_lines=args.max_lines,
        include_tests=not args.no_tests,
        threads=args.threads,
    )

    generation: dict[str, Any] | None = None
    manifest: dict[str, Any] | None = None
    if not args.skip_generate:
        manifest = {
            "benchmark": "contextbench",
            "query": {
                "alain_version": alain_version(args.alain),
                "alain_binary_sha256": binary_sha256(args.alain),
                "budget": query.budget,
                "max_items": query.max_items,
                "max_lines": query.max_lines,
                "include_tests": query.include_tests,
            },
            "dataset": {"gold": str(args.gold), "sha256": file_sha256(args.gold)},
        }
        try:
            ensure_manifest(args.out, manifest, resume=args.resume)
        except ManifestError as exc:
            raise SystemExit(str(exc)) from exc
        print(
            f"generating {len(selected)} prediction(s) "
            f"(budget={query.budget}, max_items={query.max_items}, "
            f"max_lines={query.max_lines})"
        )
        generation = generate(selected, args, query)
    else:
        manifest = load_manifest(args.out)

    predictions = _load_predictions(args.out / "predictions.jsonl")
    results: list[dict[str, Any]] | None = None
    if not args.skip_score:
        print(f"scoring {len(predictions)} prediction(s) with ContextBench")
        results, _ = score(predictions, args, rows_by_id)
    summary = write_summary(args, rows_by_id, predictions, results, generation, manifest)
    print_summary(summary, args.out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
