"""No look-ahead, no implicit zeroes and no duplicate hourly counts."""
from pathlib import Path
import sys
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from forecast import demo, evaluate, predict, TEST

data = list(demo())
base = list(evaluate(data))
assert len(base) == 6 and all(500 <= r["n"] < TEST for r in base)
assert predict({9: 0}, 10, 1, "last") == 0
assert predict({}, 10, 1, "last") is None
h = len(data)-TEST-1
# A correction to calibration arrives after scoring. It must not affect
# the predictions or the calibration band frozen before the test.
assert list(evaluate(data+[dict(hour=h, available=len(data)+1, value=999)])) == base
h = len(data)-2
revised = list(evaluate(data+[dict(hour=h, available=len(data)+1, value=900)]))
for old, new in zip(base, revised):
    assert old["n"] == new["n"] and old["mad"] == new["mad"]
    assert old["mae"] < new["mae"]
for rows in [data[:800], data + [data[-1]], [dict(data[0], available=0)],
             [dict(data[0], tenant="never-export")]]:
    try:
        list(evaluate(rows))
    except ValueError:
        continue
    raise AssertionError("Invalid input accepted")
print("PASS seasonal and naive forecasts, gaps, revisions and delayed labels")
