"""Store completed load runs and compare p95 on one runner."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform


def save(suite, cases, binary, clients, warm, samples):
    directory = Path(os.environ.get("ZATO_BENCH_DIR", "target/bench"))
    directory.mkdir(parents=True, exist_ok=True)
    context = dict(schema=1, suite=suite, system=platform.system(), arch=platform.machine(),
                   kernel=platform.release(), python=platform.python_version(),
                   runner=hashlib.sha256(platform.node().encode()).hexdigest(),
                   cpus=os.cpu_count(), pin=os.environ.get("ZATO_BENCH_CPUS"),
                   clients=clients, warm=warm, samples=samples)
    if hasattr(os, "sched_getaffinity"):
        context["affinity"] = sorted(os.sched_getaffinity(0))
    with binary.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    report = dict(context=context, binary_sha256=digest, cases=cases)
    path = directory / (suite + ".json")
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    tmp.replace(path)


def compare(before, after, budget=None):
    if before["context"] != after["context"]:
        raise ValueError("runner or benchmark configuration changed")
    old, new = before["cases"], after["cases"]
    if not old or old.keys() != new.keys():
        raise ValueError("benchmark cases changed")
    passed = True
    for case in sorted(old):
        a, b = old[case]["ms"][1], new[case]["ms"][1]
        if not all(math.isfinite(x) and x > 0 for x in (a, b)):
            raise ValueError("invalid p95")
        delta = (b - a) * 100 / a
        print(f"{case:24} p95 {a:.3f} → {b:.3f} ms ({delta:+.1f}%)")
        if budget is not None and delta > budget:
            passed = False
    return passed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--budget-percent", type=float)
    args = parser.parse_args()
    budget = args.budget_percent
    if budget is not None and (not math.isfinite(budget) or budget < 0):
        parser.error("budget must be finite and non-negative")
    if args.baseline.samefile(args.candidate):
        parser.error("provide separate runs")
    if not compare(json.loads(args.baseline.read_text()),
                   json.loads(args.candidate.read_text()), budget):
        raise SystemExit("p95 exceeds budget")
