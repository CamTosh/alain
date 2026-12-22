from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from metrics import (  # noqa: E402
    choose_query,
    code_metrics,
    history_evidence,
    history_metrics,
)


def context_response(paths: list[str]) -> dict:
    return {
        "items": [{"path": path, "start_line": 1, "end_line": 2} for path in paths],
        "tokens": 321,
    }


class QueryTests(unittest.TestCase):
    def test_auto_uses_the_task_default(self) -> None:
        task = {
            "queries": {"title": "short", "full": "long"},
            "default_query": "title",
        }
        self.assertEqual(choose_query(task, "auto"), ("title", "short"))

    def test_explicit_variant_overrides_the_default(self) -> None:
        task = {
            "queries": {"title": "short", "full": "long"},
            "default_query": "title",
        }
        self.assertEqual(choose_query(task, "full"), ("full", "long"))

    def test_missing_query_is_an_error(self) -> None:
        with self.assertRaises(ValueError):
            choose_query({"queries": {"title": "short"}}, "full")


class CodeMetricTests(unittest.TestCase):
    def test_file_recall_precision_and_first_rank(self) -> None:
        metrics = code_metrics(
            context_response(["a.ts", "b.ts", "c.ts"]),
            ["b.ts", "d.ts"],
        )
        self.assertEqual(metrics["hit_file_count"], 1)
        self.assertEqual(metrics["file_recall"], 0.5)
        self.assertAlmostEqual(metrics["file_precision"], 1 / 3)
        self.assertEqual(metrics["first_gold_rank"], 2)
        self.assertTrue(metrics["any_hit"])
        self.assertEqual(metrics["tokens"], 321)

    def test_no_predicted_files_is_zero_not_success(self) -> None:
        metrics = code_metrics({"items": [], "tokens": 0}, ["a.ts"])
        self.assertEqual(metrics["file_recall"], 0.0)
        self.assertEqual(metrics["file_precision"], 0.0)
        self.assertEqual(metrics["file_f1"], 0.0)
        self.assertFalse(metrics["any_hit"])
        self.assertIsNone(metrics["first_gold_rank"])


class HistoryMetricTests(unittest.TestCase):
    def sample_response(self) -> dict:
        return {
            "prs": [
                {"score": 10, "pr": {"number": 12882, "author": "David Luzar", "title": "Fix"}},
                {"score": 5, "pr": {"number": 2, "author": "someone", "title": "Other"}},
            ],
            "commits": [
                {"score": 10, "commit": {"oid": "abc", "short": "abc", "subject": "Fix"}},
            ],
            "total_prs": 100,
            "total_commits": 200,
            "hits_truncated": True,
        }

    def test_rank_author_and_hit_vector(self) -> None:
        gold = {
            "pr": 12882,
            "merge_commit": "abc",
            "author": "David Luzar",
            "authors": ["David Luzar", "dwelle"],
        }
        metrics = history_metrics(self.sample_response(), gold, limit=20)
        self.assertEqual(metrics["pr_rank"], 1)
        self.assertEqual(metrics["commit_rank"], 1)
        self.assertEqual(metrics["pr_mrr"], 1.0)
        self.assertTrue(metrics["author_match"])
        self.assertTrue(metrics["pr_hit_at_1"])
        self.assertTrue(metrics["pr_hit_at_20"])
        self.assertTrue(metrics["commit_hit_at_1"])
        self.assertEqual(metrics["total_prs"], 100)
        self.assertTrue(metrics["hits_truncated"])

    def test_hits_beyond_the_limit_are_not_claimed(self) -> None:
        metrics = history_metrics(
            self.sample_response(),
            {"pr": 12882, "merge_commit": "abc", "author": "David Luzar"},
            limit=5,
        )
        self.assertTrue(metrics["pr_hit_at_5"])
        self.assertIsNone(metrics["pr_hit_at_10"])
        self.assertIsNone(metrics["commit_hit_at_20"])

    def test_evidence_is_compact(self) -> None:
        evidence = history_evidence(self.sample_response(), top_n=1)
        self.assertEqual(len(evidence["prs"]), 1)
        self.assertEqual(evidence["prs"][0]["number"], 12882)
        self.assertEqual(evidence["commits"][0]["oid"], "abc")


if __name__ == "__main__":
    unittest.main()
