from __future__ import annotations

import importlib.util
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import patch

BENCHMARKS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BENCHMARKS))

spec = importlib.util.spec_from_file_location(
    "alain_contextbench_adapter", BENCHMARKS / "contextbench.py"
)
assert spec is not None and spec.loader is not None
ADAPTER = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ADAPTER)


class ContextParserAliasTests(unittest.TestCase):
    def test_c_sharp_alias_falls_back_to_csharp(self) -> None:
        calls: list[str] = []

        def fake_get_parser(language: str):
            calls.append(language)
            if language == "csharp":
                return "parser"
            raise LookupError(language)

        treesitter = types.ModuleType("contextbench.extractors.treesitter")
        treesitter._get_parser = fake_get_parser  # type: ignore[attr-defined]
        treesitter._PARSERS = {"c_sharp": None}  # type: ignore[attr-defined]
        extractors = types.ModuleType("contextbench.extractors")
        extractors.treesitter = treesitter  # type: ignore[attr-defined]
        package = types.ModuleType("contextbench")
        package.extractors = extractors  # type: ignore[attr-defined]
        modules = {
            "contextbench": package,
            "contextbench.extractors": extractors,
            "contextbench.extractors.treesitter": treesitter,
        }

        with patch.dict(sys.modules, modules):
            ADAPTER.install_language_compat()
            self.assertEqual(treesitter._get_parser("c_sharp"), "parser")  # type: ignore[attr-defined]
        self.assertEqual(calls[:2], ["c_sharp", "csharp"])
        self.assertEqual(treesitter._PARSERS, {})  # type: ignore[attr-defined]


if __name__ == "__main__":
    unittest.main()
