from __future__ import annotations

import io
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import contextbench  # noqa: E402
import prepare_swe_explore  # noqa: E402
import swe_explore  # noqa: E402


class ContextBenchRowTests(unittest.TestCase):
    def test_jsonl_rows_are_normalized(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "gold.jsonl"
            path.write_text(
                json.dumps(
                    {
                        "instance_id": "bench__repo-1",
                        "original_inst_id": "repo-1",
                        "repo": "owner/repo",
                        "base_commit": "abc123",
                        "problem_statement": "fix it",
                        "source": "Verified",
                        "language": "python",
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            rows = contextbench.load_rows(path)
        self.assertEqual(rows[0]["instance_id"], "bench__repo-1")
        self.assertEqual(rows[0]["original_inst_id"], "repo-1")
        self.assertEqual(rows[0]["repo_url"], "https://github.com/owner/repo.git")
        self.assertEqual(rows[0]["commit"], "abc123")
        self.assertEqual(rows[0]["problem_statement"], "fix it")

    def test_selection_matches_original_id_and_applies_limit(self) -> None:
        rows = [
            {"instance_id": "a", "original_inst_id": "oa"},
            {"instance_id": "b", "original_inst_id": "ob"},
            {"instance_id": "c", "original_inst_id": "oc"},
        ]
        self.assertEqual([row["instance_id"] for row in contextbench.select_rows(rows, ["ob"], 0)], ["b"])
        self.assertEqual(
            [row["instance_id"] for row in contextbench.select_rows(rows, [], 2)], ["a", "b"]
        )


class PrepareSweExploreTests(unittest.TestCase):
    def test_archive_extraction_skips_absolute_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "repo.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                content = b"safe\n"
                info = tarfile.TarInfo("repo-abc/keep.txt")
                info.size = len(content)
                tar.addfile(info, io.BytesIO(content))
                link = tarfile.TarInfo("repo-abc/passwd-link")
                link.type = tarfile.SYMTYPE
                link.linkname = "/etc/passwd"
                tar.addfile(link)
            destination = root / "out"
            destination.mkdir()
            root_name, skipped = prepare_swe_explore.extract_archive(
                archive, destination
            )
            self.assertEqual(root_name, "repo-abc")
            self.assertTrue((destination / "repo-abc/keep.txt").is_file())
            self.assertFalse((destination / "repo-abc/passwd-link").exists())
            self.assertFalse((destination / "repo-abc/passwd-link").is_symlink())
            self.assertEqual(len(skipped), 1)


class SweExploreHelperTests(unittest.TestCase):
    def test_issue_keys_cover_the_instance_prefix(self) -> None:
        self.assertEqual(
            set(swe_explore.issue_key_variants("pydata__xarray-4629")),
            {"pydata__xarray-4629", "instance_pydata__xarray-4629"},
        )
        self.assertEqual(
            set(swe_explore.issue_key_variants("instance_pydata__xarray-4629")),
            {"instance_pydata__xarray-4629", "pydata__xarray-4629"},
        )

    def test_issue_map_sources_merge_and_map_wins(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            rows_path = Path(directory) / "rows.jsonl"
            rows_path.write_text(
                json.dumps({"instance_id": "a", "problem_statement": "from jsonl"})
                + "\n"
                + json.dumps(
                    {"instance_id": "instance_b", "problem_statement": "from prefixed jsonl"}
                )
                + "\n",
                encoding="utf-8",
            )
            map_path = Path(directory) / "map.json"
            map_path.write_text(json.dumps({"a": "from map"}), encoding="utf-8")
            args = SimpleNamespace(
                issue_jsonl=[rows_path],
                issue_map=map_path,
            )
            issues = swe_explore.load_issue_map(args)
        self.assertEqual(issues["a"], "from map")
        self.assertEqual(issues["b"], "from prefixed jsonl")
        self.assertEqual(issues["instance_b"], "from prefixed jsonl")

    def test_repo_resolution_uses_instance_directory(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            repos = Path(directory) / "repos"
            target = repos / "pydata__xarray-4629"
            target.mkdir(parents=True)
            resolved = swe_explore.resolve_repo_dir(
                "repos/pydata__xarray-4629", repos, "pydata__xarray-4629"
            )
        self.assertEqual(resolved, target.resolve())

    def test_select_records_drops_empty_core_and_applies_limit(self) -> None:
        records = [
            {"instance_id": "a", "ground_truth": {"read_core_regions": [{}]}},
            {"instance_id": "b", "ground_truth": {"read_core_regions": []}},
            {"instance_id": "c", "ground_truth": {"read_core_regions": [{}]}},
        ]
        selected = swe_explore.select_records(records, [], 1)
        self.assertEqual([record["instance_id"] for record in selected], ["a"])

    def test_git_snapshot_is_created_only_when_missing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            created = swe_explore.ensure_git_snapshot(path)
            self.assertTrue(created)
            self.assertTrue((path / ".git").exists())
            self.assertFalse(swe_explore.ensure_git_snapshot(path))


if __name__ == "__main__":
    unittest.main()
