from __future__ import annotations

import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class TaskFileTests(unittest.TestCase):
    def setUp(self) -> None:
        self.meta = json.loads((ROOT / "meta.json").read_text(encoding="utf-8"))
        rows = (
            ROOT / "tasks" / "excalidraw_pilot.jsonl"
        ).read_text(encoding="utf-8").splitlines()
        self.tasks = [json.loads(line) for line in rows if line.strip()]

    def test_pilot_has_two_tasks_per_selected_pr(self) -> None:
        self.assertEqual(len(self.tasks), self.meta["task_count"])
        self.assertEqual(
            self.meta["kind_counts"],
            {"code_context": 13, "history_search": 13},
        )
        prs = {task["pr"]["number"] for task in self.tasks}
        self.assertEqual(len(prs), 13)
        self.assertEqual(
            len({task["instance_id"] for task in self.tasks}),
            len(self.tasks),
        )

    def test_tasks_have_pinned_revision_and_both_queries(self) -> None:
        for task in self.tasks:
            self.assertEqual(task["revision"], self.meta["revision"])
            self.assertTrue(task["queries"]["title"])
            self.assertTrue(task["queries"]["full"])
            self.assertIn(task["default_query"], {"title", "full"})

    def test_code_gold_is_javascript_or_typescript(self) -> None:
        for task in self.tasks:
            if task["kind"] != "code_context":
                continue
            self.assertTrue(task["gold"]["files"])
            for path in task["gold"]["files"]:
                self.assertTrue(path.endswith((".ts", ".tsx", ".js", ".jsx")), path)
                self.assertNotIn("/tests/", path)
                self.assertNotIn("__snapshots__", path)

    def test_history_gold_has_pr_commit_and_author(self) -> None:
        for task in self.tasks:
            if task["kind"] != "history_search":
                continue
            self.assertEqual(task["gold"]["pr"], task["pr"]["number"])
            self.assertEqual(task["gold"]["merge_commit"], task["pr"]["merge_commit"])
            self.assertTrue(task["gold"]["author"])
            self.assertTrue(task["gold"]["authors"])

    def test_gold_files_are_not_named_in_the_query(self) -> None:
        for task in self.tasks:
            if task["kind"] != "code_context":
                continue
            text = task["queries"]["title"] + "\n" + task["queries"]["full"]
            for path in task["gold"]["files"]:
                self.assertNotIn(path, text)
                self.assertNotIn(Path(path).name, text)


if __name__ == "__main__":
    unittest.main()
