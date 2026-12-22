#!/usr/bin/env python3
"""Build SWE-Explore issue/commit maps and (optionally) fetch snapshots.

SWE-Explore's public benchmark file does not ship issue text or a base commit.
This helper resolves both from the upstream SWE-bench datasets:

- ``princeton-nlp/SWE-bench_Verified`` (verified);
- ``ScaleAI/SWE-bench_Pro`` configs ``default`` and ``v1`` (pro);
- ``SWE-bench/SWE-bench_Multilingual`` (multilingual).

It optionally downloads one GitHub archive per instance at its base commit.
The runner never downloads datasets by itself; this is the explicit setup step.
"""

from __future__ import annotations

import argparse
import json
import shutil
import tarfile
import tempfile
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Mapping, Sequence

from alain_adapter import load_jsonl

BENCH_URL = (
    "https://huggingface.co/datasets/SWE-Explore-Bench/SWE-Explore-Bench/"
    "resolve/main/bench.final.public.jsonl"
)

# (label, dataset id, config, split)
DATASET_SOURCES = [
    ("verified", "princeton-nlp/SWE-bench_Verified", None, "test"),
    ("pro", "ScaleAI/SWE-bench_Pro", "default", "test"),
    ("pro", "ScaleAI/SWE-bench_Pro", "v1", "test"),
    ("multilingual", "SWE-bench/SWE-bench_Multilingual", None, "test"),
]


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Resolve SWE-Explore instance ids to issue text and base commits, "
            "and optionally download repository snapshots."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    parser.add_argument(
        "--bench",
        type=Path,
        default=None,
        help="Existing bench.final.public.jsonl; downloaded from Hugging Face when omitted",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("eval/benchmarks/data/swe_explore"),
        help="Output directory for maps and repositories",
    )
    parser.add_argument(
        "--fetch-repos",
        action="store_true",
        help="Download GitHub archives for the selected instances",
    )
    parser.add_argument(
        "--workers",
        type=int,
        default=8,
        help="Parallel downloads",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=0,
        help="When fetching repositories, only take the first N selected instances",
    )
    parser.add_argument(
        "--instance",
        action="append",
        default=[],
        help="When fetching repositories, restrict to an instance id (repeatable)",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=300.0,
        help="Per-archive download timeout in seconds",
    )
    args = parser.parse_args(argv)
    if args.workers < 1:
        parser.error("--workers must be >= 1")
    if args.limit < 0:
        parser.error("--limit must be >= 0")
    args.out = args.out.resolve()
    if args.bench is not None:
        args.bench = args.bench.resolve()
    return args


def issue_key_variants(instance_id: str) -> tuple[str, ...]:
    if instance_id.startswith("instance_"):
        return (instance_id, instance_id[len("instance_") :])
    return (instance_id, f"instance_{instance_id}")


def download_bench(destination: Path) -> Path:
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_file():
        return destination
    print(f"downloading {BENCH_URL}")
    request = urllib.request.Request(
        BENCH_URL, headers={"User-Agent": "alain-benchmark/0.1"}
    )
    with urllib.request.urlopen(request, timeout=600) as response:
        with destination.open("wb") as handle:
            shutil.copyfileobj(response, handle)
    return destination


def load_dataset_rows(source: tuple[str, str, str | None, str]) -> list[dict[str, Any]]:
    label, dataset_id, config, split = source
    try:
        from datasets import load_dataset
    except ImportError as exc:
        raise SystemExit(
            "the 'datasets' package is required to resolve SWE-Explore issue text "
            "and base commits; use the SWE-Explore environment or pip install datasets"
        ) from exc
    print(f"loading {label}: {dataset_id}" + (f" [{config}]" if config else ""))
    if config:
        dataset = load_dataset(dataset_id, config, split=split)
    else:
        dataset = load_dataset(dataset_id, split=split)
    return list(dataset)


def resolve_maps(
    bench_records: Sequence[Mapping[str, Any]],
) -> tuple[dict[str, str], dict[str, str], dict[str, str], list[str]]:
    bench_ids = [str(record.get("instance_id") or "") for record in bench_records]
    bench_ids = [instance_id for instance_id in bench_ids if instance_id]
    candidates: dict[str, str] = {}
    for instance_id in bench_ids:
        for key in issue_key_variants(instance_id):
            candidates[key] = instance_id

    issues: dict[str, str] = {}
    commits: dict[str, str] = {}
    repos: dict[str, str] = {}
    matched: set[str] = set()

    for source in DATASET_SOURCES:
        for row in load_dataset_rows(source):
            if not isinstance(row, Mapping):
                continue
            raw_id = str(row.get("instance_id") or "").strip()
            if not raw_id:
                continue
            target = ""
            for key in issue_key_variants(raw_id):
                target = candidates.get(key, "")
                if target:
                    break
            if not target or target in matched:
                continue
            matched.add(target)
            issues[target] = str(row.get("problem_statement") or "")
            commits[target] = str(row.get("base_commit") or "")
            repos[target] = str(row.get("repo") or "")

    missing = sorted(set(bench_ids) - matched)
    return issues, commits, repos, missing


def repo_from_instance(instance_id: str) -> str:
    value = instance_id
    if value.startswith("instance_"):
        value = value[len("instance_") :]
    if "__" not in value:
        return ""
    owner, rest = value.split("__", 1)
    name = rest.rsplit("-", 1)[0] if "-" in rest else rest
    return f"{owner}/{name}" if owner and name else ""


def extract_archive(archive: Path, destination: Path) -> tuple[str, list[str]]:
    """Extract a GitHub archive, skipping unsafe members.

    A repository may contain an intentionally absolute symlink (Jekyll's test
    fixture points at ``/etc/passwd``). Failing the whole snapshot would leave
    the benchmark incomplete, and extracting the link would expose a path
    outside the snapshot. ``data_filter`` rejects the latter; this helper turns
    that rejection into a skipped member and keeps the rest of the archive.
    """

    with tarfile.open(archive, "r:gz") as tar:
        members = tar.getmembers()
        if not members:
            raise ValueError("empty archive")
        root_name = members[0].name.split("/", 1)[0]
        skipped: list[str] = []

        def safe_filter(member: tarfile.TarInfo, dest_path: str) -> tarfile.TarInfo | None:
            try:
                return tarfile.data_filter(member, dest_path)
            except tarfile.FilterError as exc:
                skipped.append(f"{member.name}: {exc}")
                return None

        try:
            tar.extractall(destination, filter=safe_filter)
        except TypeError:  # Python < 3.12 does not accept the filter argument.
            tar.extractall(destination)
    return root_name, skipped


def fetch_archive(
    instance_id: str,
    repo: str,
    commit: str,
    repos_dir: Path,
    timeout: float,
) -> str | None:
    target = repos_dir / instance_id
    if target.is_dir():
        return None
    if not repo or not commit:
        return "missing repo or base_commit"
    url = f"https://github.com/{repo}/archive/{commit}.tar.gz"
    repos_dir.mkdir(parents=True, exist_ok=True)
    temp_root = Path(tempfile.mkdtemp(prefix=f".{instance_id}-", dir=repos_dir))
    archive = temp_root / "archive.tar.gz"
    try:
        request = urllib.request.Request(
            url, headers={"User-Agent": "alain-benchmark/0.1"}
        )
        with urllib.request.urlopen(request, timeout=timeout) as response:
            with archive.open("wb") as handle:
                shutil.copyfileobj(response, handle)
        root_name, skipped = extract_archive(archive, temp_root)
        if skipped:
            print(
                f"  warning {instance_id}: skipped {len(skipped)} unsafe archive member(s): "
                + ", ".join(skipped[:2])
            )
        extracted = temp_root / root_name
        if not extracted.is_dir():
            return f"archive has no root directory {root_name!r}"
        if target.exists():
            return None
        extracted.rename(target)
        return None
    except Exception as exc:  # report one bad archive without stopping the rest
        return f"{type(exc).__name__}: {exc}"
    finally:
        shutil.rmtree(temp_root, ignore_errors=True)


def select_instances(
    bench_records: Sequence[Mapping[str, Any]],
    instances: Sequence[str],
    limit: int,
) -> list[str]:
    ids = [str(record.get("instance_id") or "") for record in bench_records]
    ids = [instance_id for instance_id in ids if instance_id]
    if instances:
        wanted: set[str] = set()
        for value in instances:
            wanted.update(issue_key_variants(value))
        ids = [instance_id for instance_id in ids if any(key in wanted for key in issue_key_variants(instance_id))]
    if limit:
        ids = ids[:limit]
    return ids


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_args(argv)
    args.out.mkdir(parents=True, exist_ok=True)
    bench_path = args.bench or download_bench(args.out / "bench.final.public.jsonl")
    if not bench_path.is_file():
        raise SystemExit(f"benchmark file not found: {bench_path}")
    records = [record for record in load_jsonl(bench_path) if record.get("instance_id")]
    if not records:
        raise SystemExit(f"no benchmark records in {bench_path}")

    started = time.monotonic()
    issues, commits, repos, missing = resolve_maps(records)
    (args.out / "issue_map.json").write_text(
        json.dumps(dict(sorted(issues.items())), indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    (args.out / "commit_map.json").write_text(
        json.dumps(dict(sorted(commits.items())), indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    (args.out / "repo_map.json").write_text(
        json.dumps(dict(sorted(repos.items())), indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    print(
        f"resolved {len(issues)}/{len(records)} instances; "
        f"missing={len(missing)}"
    )
    if missing:
        print("missing ids (first 10): " + ", ".join(missing[:10]))

    fetch_errors: list[dict[str, str]] = []
    if args.fetch_repos:
        selected = select_instances(records, args.instance, args.limit)
        repos_dir = args.out / "repos"
        repos_dir.mkdir(parents=True, exist_ok=True)
        print(f"fetching {len(selected)} repository snapshot(s) into {repos_dir}")
        tasks = []
        for instance_id in selected:
            repo = repos.get(instance_id) or repo_from_instance(instance_id)
            commit = commits.get(instance_id, "")
            tasks.append((instance_id, repo, commit))
        done = 0
        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            futures = {
                pool.submit(fetch_archive, instance_id, repo, commit, repos_dir, args.timeout): instance_id
                for instance_id, repo, commit in tasks
            }
            for future in as_completed(futures):
                instance_id = futures[future]
                done += 1
                error = future.result()
                if error:
                    fetch_errors.append({"instance_id": instance_id, "error": error})
                    print(f"  error {instance_id}: {error}")
                print(f"  [{done}/{len(tasks)}] {instance_id}")
        print(f"fetched with {len(fetch_errors)} error(s)")

    report = {
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "seconds": round(time.monotonic() - started, 3),
        "bench": str(bench_path),
        "records": len(records),
        "resolved": len(issues),
        "missing": missing,
        "fetch_error_count": len(fetch_errors),
        "fetch_errors": fetch_errors,
    }
    (args.out / "prepare_report.json").write_text(
        json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    return 1 if fetch_errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
