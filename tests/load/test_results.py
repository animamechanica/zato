from contextlib import redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from results import compare, save


class LoadReports(unittest.TestCase):
    def test_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, ZATO_BENCH_DIR=tmp):
            save("chat", {"json": {"ms": [1, 2, 4]}}, Path(__file__), 8, 100, 1000)
            report = json.loads((Path(tmp) / "chat.json").read_text())
        self.assertEqual(len(report["binary_sha256"]), 64)
        self.assertEqual(report["context"]["samples"], 1000)
        slower = dict(report, cases={"json": {"ms": [1, 3, 4]}})
        with redirect_stdout(StringIO()):
            self.assertTrue(compare(report, slower))
            self.assertTrue(compare(report, slower, 50))
            self.assertFalse(compare(report, slower, 49))

    def test_incompatible_runs(self):
        report = {"context": {"runner": "a"}, "cases": {"sse": {"ms": [1, 2, 4]}}}
        with self.assertRaisesRegex(ValueError, "runner"):
            compare(report, dict(report, context={"runner": "b"}))
        with self.assertRaisesRegex(ValueError, "cases"):
            compare(report, dict(report, cases={}))
        with self.assertRaisesRegex(ValueError, "invalid"):
            compare(report, dict(report, cases={"sse": {"ms": [0, 0, 0]}}))
