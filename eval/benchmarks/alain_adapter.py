"""Turn Alain context packs into inputs for context-retrieval benchmarks.

The adapters intentionally measure the *retrieval surface* of Alain: one
``alain context`` call per issue with the change-diff disabled. They do not run
an LLM or a coding agent, and they do not claim an end-to-end resolution score.

The command is always pinned to explicit flags so that a stray ``.alain.toml``
inside a benchmark checkout cannot change the measured configuration.
"""

from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Mapping, Sequence

class ManifestError(RuntimeError):
    """Raised when a resumed run would mix incompatible predictions."""

# Product defaults at the time the harness was written. Pinning them here makes
# a benchmark run comparable across Alain revisions; users can still override
# them from the command line and the effective values are recorded in the run
# summary.
DEFAULT_BUDGET = 8000
DEFAULT_MAX_ITEMS = 24
DEFAULT_MAX_LINES = 80


@dataclass(frozen=True)
class AlainQuery:
    """Configuration for one context request."""

    binary: str | Path = "alain"
    budget: int = DEFAULT_BUDGET
    max_items: int = DEFAULT_MAX_ITEMS
    max_lines: int = DEFAULT_MAX_LINES
    include_tests: bool = True
    threads: int | None = None
    extra_args: tuple[str, ...] = field(default_factory=tuple)


@dataclass(frozen=True)
class AlainResult:
    """A parsed context response and the time spent producing it."""

    response: dict[str, Any]
    elapsed_ms: float
    command: list[str]


class PathLocks:
    """One lock per path, used to serialise work on a shared checkout."""

    def __init__(self) -> None:
        self._guard = threading.Lock()
        self._locks: dict[str, threading.Lock] = {}

    def for_path(self, path: str | Path) -> threading.Lock:
        key = str(path)
        with self._guard:
            lock = self._locks.get(key)
            if lock is None:
                lock = threading.Lock()
                self._locks[key] = lock
            return lock


def build_context_command(
    repo: str | Path,
    task: str,
    query: AlainQuery = AlainQuery(),
) -> list[str]:
    """Build the fixed ``alain context`` invocation used by every adapter.

    ``--no-diff`` is mandatory: benchmark issues are retrieval queries against
    a clean snapshot, not reviews of a change. The task goes after ``--`` so a
    leading dash in an issue cannot be parsed as a flag.
    """

    command: list[str] = [str(query.binary)]
    if query.threads is not None:
        command.extend(["--threads", str(query.threads)])
    command.extend(
        [
            "context",
            "--repo",
            str(repo),
            "--json",
            "--no-diff",
            "--budget",
            str(query.budget),
            "--max-items",
            str(query.max_items),
            "--max-lines",
            str(query.max_lines),
        ]
    )
    if not query.include_tests:
        command.append("--no-tests")
    command.extend(query.extra_args)
    command.extend(["--", task])
    return command


def run_context(
    repo: str | Path,
    task: str,
    query: AlainQuery = AlainQuery(),
) -> AlainResult:
    """Run ``alain context`` and parse its JSON response.

    The first call on a snapshot may also build the tree index; that cost is
    included in ``elapsed_ms`` and is reported separately from benchmark
    quality. The index is persisted in the snapshot and reused by later calls
    on the same worktree.
    """

    if not task or not task.strip():
        raise ValueError("a non-empty task is required for retrieval evaluation")

    command = build_context_command(repo, task, query)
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
        if len(detail) > 4000:
            detail = detail[-4000:]
        raise RuntimeError(
            f"alain context failed with exit code {completed.returncode}: {detail}"
        )

    try:
        response = json.loads(completed.stdout)
    except json.JSONDecodeError as exc:
        detail = (completed.stdout or "").strip()[:1000]
        raise RuntimeError(f"alain context returned invalid JSON: {detail}") from exc
    if not isinstance(response, dict):
        raise RuntimeError("alain context returned a non-object JSON response")

    return AlainResult(response=response, elapsed_ms=elapsed_ms, command=command)


def context_regions(response: Mapping[str, Any]) -> list[dict[str, Any]]:
    """Return the ranked item regions in the order Alain emitted them."""

    regions: list[dict[str, Any]] = []
    for item in response.get("items") or []:
        if not isinstance(item, Mapping):
            continue
        path = item.get("path")
        if not path:
            continue
        start = int(item.get("start_line") or 1)
        end = int(item.get("end_line") or start)
        if end < start:
            start, end = end, start
        regions.append({"path": str(path), "start": max(1, start), "end": max(1, end)})
    return regions


def contextbench_traj_data(response: Mapping[str, Any]) -> dict[str, Any]:
    """Build a one-step ContextBench trajectory from a context response.

    Alain returns ranked regions in a single call. ContextBench models a
    trajectory as a sequence of reads, so the pack becomes one step whose final
    files and spans are the emitted items. No ``pred_symbols`` are supplied:
    ContextBench extracts definitions from the predicted spans at the snapshot,
    which keeps the symbol metric tied to the regions Alain actually returned.
    """

    files: list[str] = []
    seen: set[str] = set()
    spans: dict[str, list[dict[str, int]]] = {}
    for region in context_regions(response):
        path = region["path"]
        if path not in seen:
            seen.add(path)
            files.append(path)
        spans.setdefault(path, []).append({"start": region["start"], "end": region["end"]})

    step = {"files": files, "spans": spans, "symbols": {}}
    return {
        "pred_steps": [step],
        "pred_files": files,
        "pred_spans": spans,
        "pred_symbols": {},
    }


def response_metadata(
    response: Mapping[str, Any],
    *,
    elapsed_ms: float,
    files: int | None = None,
) -> dict[str, Any]:
    """Return the provenance metadata stored beside every prediction."""

    coverage = response.get("coverage") or {}
    metadata: dict[str, Any] = {
        "protocol": response.get("protocol"),
        "budget": response.get("budget"),
        "tokens": response.get("tokens"),
        "items": len(response.get("items") or []),
        "task_chars": len(str(response.get("task") or "")),
        "elapsed_ms": round(float(elapsed_ms), 3),
        "coverage": {
            key: coverage.get(key)
            for key in (
                "files_indexed",
                "files_parsed",
                "files_unsupported",
                "files_skipped",
                "files_degraded",
                "refs_indexed",
                "symbols_indexed",
            )
            if key in coverage
        },
    }
    if files is not None:
        metadata["files"] = int(files)
    evidence = response.get("evidence")
    if isinstance(evidence, Mapping):
        metadata["evidence"] = dict(evidence)
    return metadata


def contextbench_prediction(
    response: Mapping[str, Any],
    *,
    instance_id: str,
    repo_url: str,
    commit: str,
    elapsed_ms: float,
) -> dict[str, Any]:
    """Build one record accepted by ContextBench's ``load_pred``."""

    traj_data = contextbench_traj_data(response)
    alain_meta = response_metadata(
        response, elapsed_ms=elapsed_ms, files=len(traj_data["pred_files"])
    )
    return {
        "instance_id": instance_id,
        "repo_url": repo_url,
        "commit": commit,
        "traj_data": traj_data,
        "alain": alain_meta,
    }


def context_stats(predictions: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    """Summarise the Alain metadata attached to a list of predictions."""

    metas = [record.get("alain") or {} for record in predictions]

    def numbers(key: str) -> list[float]:
        return [
            float(meta[key])
            for meta in metas
            if isinstance(meta.get(key), (int, float))
        ]

    indexed = [
        float(value)
        for meta in metas
        for value in [(meta.get("coverage") or {}).get("files_indexed")]
        if isinstance(value, (int, float))
    ]
    parsed = [
        float(value)
        for meta in metas
        for value in [(meta.get("coverage") or {}).get("files_parsed")]
        if isinstance(value, (int, float))
    ]

    def mean(values: Sequence[float]) -> float | None:
        return round(sum(values) / len(values), 3) if values else None

    return {
        "instances": len(predictions),
        "mean_context_tokens": mean(numbers("tokens")),
        "mean_items": mean(numbers("items")),
        "mean_context_elapsed_ms_including_index": mean(numbers("elapsed_ms")),
        "mean_files_indexed": mean(indexed),
        "mean_files_parsed": mean(parsed),
        "mean_parse_fraction": (
            round(sum(parsed) / sum(indexed), 4) if indexed and sum(indexed) else None
        ),
    }


def file_sha256(path: str | Path) -> str | None:
    """Return the SHA-256 of a regular file, or None when it is unavailable."""

    target = Path(path)
    if not target.is_file():
        return None
    digest = hashlib.sha256()
    with target.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def binary_sha256(binary: str | Path) -> str | None:
    """Resolve a binary through PATH and hash it when possible."""

    target = Path(binary)
    if not target.is_file():
        found = shutil.which(str(binary))
        if not found:
            return None
        target = Path(found)
    return file_sha256(target)


def alain_version(binary: str | Path) -> str | None:
    """Return the version line for reproducibility metadata, if available."""

    try:
        completed = subprocess.run(
            [str(binary), "--version"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
            timeout=30,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if completed.returncode != 0:
        return None
    return (completed.stdout or completed.stderr or "").strip() or None


def safe_instance_name(instance_id: str) -> str:
    """Map an instance id to a portable file name."""

    return "".join(c if c.isalnum() or c in "._-" else "_" for c in instance_id)


def ensure_manifest(
    out: str | Path,
    payload: Mapping[str, Any],
    *,
    resume: bool,
) -> dict[str, Any]:
    """Pin the generation configuration in a manifest file and check it on resume.

    Benchmark predictions are expensive. Resuming with a different budget,
    item cap, issue text or binary version would silently mix configurations,
    so a mismatch is an error rather than a warning.
    """

    directory = Path(out)
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "manifest.json"
    if resume:
        if path.is_file():
            existing = json.loads(path.read_text(encoding="utf-8"))
            if existing != dict(payload):
                raise ManifestError(
                    "existing predictions were generated with a different configuration; "
                    f"use a fresh --out directory or delete {path} and the predictions"
                )
            return existing
        predictions = directory / "predictions.jsonl"
        if predictions.is_file() and predictions.stat().st_size > 0:
            raise ManifestError(
                f"{predictions} exists but {path} is missing; cannot verify that "
                "resumed predictions use the same configuration"
            )
    path.write_text(
        json.dumps(dict(payload), indent=2, sort_keys=True, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    return dict(payload)


def load_manifest(out: str | Path) -> dict[str, Any] | None:
    """Read the generation manifest beside a predictions file, if present."""

    path = Path(out) / "manifest.json"
    if not path.is_file():
        return None
    return json.loads(path.read_text(encoding="utf-8"))


def load_jsonl(path: str | Path) -> list[dict[str, Any]]:
    """Load a JSONL file, ignoring blank lines."""

    records: list[dict[str, Any]] = []
    with Path(path).open("r", encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


def dump_jsonl(path: str | Path, records: Sequence[Mapping[str, Any]]) -> None:
    """Write JSONL records, creating parent directories as needed."""

    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    with target.open("w", encoding="utf-8") as handle:
        for record in records:
            handle.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
