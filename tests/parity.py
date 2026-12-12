"""Replay every call from the Python specification through Rust, without I/O to models."""
import dataclasses
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'docs/ZATO/tests'))
import test_routing as spec

cases = []


def collect(registry, request, policy, *, allow_fixture=False, inflight=None):
    case = dict(registry=registry, request=dataclasses.asdict(request),
                policy=dict(dataclasses.asdict(policy), max_inflight=1),
                allow_fixture=allow_fixture, inflight=inflight or {})
    try:
        result = original(registry, request, policy, allow_fixture=allow_fixture,
                          inflight=inflight)
        case["expected"] = [dataclasses.asdict(c) for c in result]
        return result
    except spec.RouteError as err:
        case["expected"] = dict(code=err.code, reasons=err.reasons)
        raise
    finally:
        # Snapshot before the next test mutates health, domains or load.
        cases.append(json.dumps(case, default=sorted))


original = spec.select
suite = unittest.defaultTestLoader.loadTestsFromTestCase(spec.SelectionTests)
with patch.object(spec, "select", collect):
    result = unittest.TextTestRunner().run(suite)
if not result.wasSuccessful() or result.skipped or len(cases) < result.testsRun:
    sys.exit("Incomplete reference suite")
subprocess.run(["cargo", "run", "--quiet", "--locked", "--example", "parity"],
               input="\n".join(cases), text=True, cwd=ROOT, check=True)
