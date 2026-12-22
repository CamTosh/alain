from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from alain_adapter import (  # noqa: E402
    AlainQuery,
    ManifestError,
    binary_sha256,
    build_context_command,
    context_regions,
    context_stats,
    contextbench_traj_data,
    ensure_manifest,
    file_sha256,
    load_manifest,
    response_metadata,
    run_context,
)


def sample_response() -> dict:
    return {
        "protocol": "alain.context/1",
        "task": "fix retry",
        "budget": 8000,
        "tokens": 123,
        "items": [
            {
                "id": "sym:1",
                "path": "src/a.py",
                "start_line": 3,
                "end_line": 7,
                "score": 300,
                "symbol": {"name": "retryPayment"},
            },
            {
                "id": "file:2",
                "path": "src/b.py",
                "start_line": 1,
                "end_line": 5,
                "score": 100,
            },
            {
                "id": "sym:3",
                "path": "src/a.py",
                "start_line": 10,
                "end_line": 12,
                "score": 50,
            },
        ],
        "coverage": {
            "files_indexed": 10,
            "files_parsed": 9,
            "files_unsupported": 1,
            "files_skipped": 0,
            "refs_indexed": 40,
            "symbols_indexed": 12,
        },
        "evidence": {"confirmed": 1, "lexical": 2, "inferred": 0, "unknown": 0},
    }


class ContextCommandTests(unittest.TestCase):
    def test_command_pins_diff_off_and_budget(self) -> None:
        command = build_context_command(
            "/tmp/repo",
            "fix retry",
            AlainQuery(budget=1234, max_items=7, max_lines=11, include_tests=False),
        )
        self.assertIn("--no-diff", command)
        self.assertIn("--json", command)
        self.assertEqual(command[command.index("--budget") + 1], "1234")
        self.assertEqual(command[command.index("--max-items") + 1], "7")
        self.assertEqual(command[command.index("--max-lines") + 1], "11")
        self.assertIn("--no-tests", command)
        # A leading dash in a task must stay a positional argument.
        self.assertEqual(command[-2:], ["--", "fix retry"])

    def test_run_context_requires_a_task(self) -> None:
        with self.assertRaises(ValueError):
            run_context("/tmp/repo", "   ")

    def test_run_context_parses_the_binary_contract(self) -> None:
        payload = sample_response()
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "fake-alain"
            binary.write_text(
                "#!" + sys.executable + "\n"
                "import json\n"
                f"print(json.dumps({payload!r}))\n",
                encoding="utf-8",
            )
            binary.chmod(0o755)
            result = run_context("/tmp/repo", "fix retry", AlainQuery(binary=binary))
        self.assertEqual(result.response, payload)
        self.assertGreaterEqual(result.elapsed_ms, 0.0)
        self.assertEqual(result.command[0], str(binary))


class FingerprintTests(unittest.TestCase):
    def test_file_sha256_hashes_content(self) -> None:
        import hashlib

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "data.bin"
            path.write_bytes(b"alain benchmark")
            self.assertEqual(file_sha256(path), hashlib.sha256(b"alain benchmark").hexdigest())
            self.assertIsNone(file_sha256(Path(directory) / "missing.bin"))

    def test_binary_sha256_reports_absent_commands(self) -> None:
        self.assertIsNone(binary_sha256("definitely-not-an-alain-binary-xyz"))


class ContextConversionTests(unittest.TestCase):
    def test_regions_keep_item_order_and_ranges(self) -> None:
        regions = context_regions(sample_response())
        self.assertEqual(
            regions,
            [
                {"path": "src/a.py", "start": 3, "end": 7},
                {"path": "src/b.py", "start": 1, "end": 5},
                {"path": "src/a.py", "start": 10, "end": 12},
            ],
        )

    def test_contextbench_trajectory_is_one_step_with_grouped_spans(self) -> None:
        traj = contextbench_traj_data(sample_response())
        self.assertEqual(traj["pred_files"], ["src/a.py", "src/b.py"])
        self.assertEqual(
            traj["pred_spans"],
            {
                "src/a.py": [{"start": 3, "end": 7}, {"start": 10, "end": 12}],
                "src/b.py": [{"start": 1, "end": 5}],
            },
        )
        self.assertEqual(len(traj["pred_steps"]), 1)
        self.assertEqual(traj["pred_steps"][0]["files"], ["src/a.py", "src/b.py"])
        self.assertEqual(traj["pred_steps"][0]["symbols"], {})

    def test_metadata_keeps_coverage_and_timing(self) -> None:
        metadata = response_metadata(sample_response(), elapsed_ms=12.5, files=2)
        self.assertEqual(metadata["tokens"], 123)
        self.assertEqual(metadata["items"], 3)
        self.assertEqual(metadata["files"], 2)
        self.assertEqual(metadata["elapsed_ms"], 12.5)
        self.assertEqual(metadata["coverage"]["files_parsed"], 9)
        self.assertEqual(metadata["evidence"]["lexical"], 2)

    def test_context_stats_are_means(self) -> None:
        stats = context_stats(
            [
                {"alain": response_metadata(sample_response(), elapsed_ms=10.0)},
                {
                    "alain": response_metadata(
                        {**sample_response(), "tokens": 77, "items": []},
                        elapsed_ms=30.0,
                    )
                },
            ]
        )
        self.assertEqual(stats["instances"], 2)
        self.assertEqual(stats["mean_context_tokens"], 100.0)
        self.assertEqual(stats["mean_items"], 1.5)
        self.assertEqual(stats["mean_context_elapsed_ms_including_index"], 20.0)


class ManifestTests(unittest.TestCase):
    def test_resume_accepts_the_same_configuration(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            payload = {"benchmark": "example", "query": {"budget": 8000}}
            ensure_manifest(directory, payload, resume=False)
            self.assertEqual(ensure_manifest(directory, payload, resume=True), payload)
            self.assertEqual(load_manifest(directory), payload)

    def test_resume_rejects_a_different_configuration(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            ensure_manifest(directory, {"benchmark": "example", "query": {"budget": 8000}}, resume=False)
            with self.assertRaises(ManifestError):
                ensure_manifest(
                    directory,
                    {"benchmark": "example", "query": {"budget": 16000}},
                    resume=True,
                )

    def test_resume_rejects_predictions_without_a_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "predictions.jsonl").write_text("{}\n", encoding="utf-8")
            with self.assertRaises(ManifestError):
                ensure_manifest(directory, {"benchmark": "example"}, resume=True)


if __name__ == "__main__":
    unittest.main()
