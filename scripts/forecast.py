"""Offline baseline for one anonymous hourly series. No gateway credentials."""
import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
from statistics import median

HISTORY, CALIBRATION, TEST = 28 * 24, 14 * 24, 28 * 24
METHODS = ("last", "week", "median")


def predict(series, first, horizon, method):
    """first is the first hour not yet observed, all indices in UTC."""
    target = first + horizon - 1
    if method == "last":
        return next((series[i] for i in range(first-1, first-25, -1) if i in series), None)
    if method == "week":
        return series.get(target - 168)
    # Unix epoch was Thursday. Compare the same hour on like days.
    def weekday(t):
        return (t // 24 + 3) % 7 < 5
    past = [series[i] for i in range(target-24, first-HISTORY-1, -24)
            if i in series and weekday(i) == weekday(target)]
    return median(past) if len(past) >= 3 else None


def evaluate(rows):
    by_arrival = defaultdict(list)
    actual = {}
    for row in rows:
        if set(row) != {"hour", "available", "value"}:
            raise ValueError("Expected only hour, available and value")
        h, seen, value = row["hour"], row["available"], row["value"]
        if type(h) is not int or type(seen) is not int or seen <= h:
            raise ValueError("Expected closed UTC hours")
        if value is not None and (type(value) not in (int, float)
                                  or not math.isfinite(value) or value < 0):
            raise ValueError("Expected a nonnegative observation or null")
        if h in actual and actual[h][0] >= seen:
            raise ValueError("Corrections must arrive in increasing order")
        by_arrival[seen].append((h, value))
        actual[h] = (seen, value)
    if not actual or max(actual)-min(actual)+1 < HISTORY+CALIBRATION+TEST:
        raise ValueError("Need at least 70 days of hourly history")
    end = max(actual)+1
    split = end-TEST
    known = {}
    predictions = defaultdict(dict)
    for now in range(end-TEST-CALIBRATION-HISTORY, end):
        for h, value in by_arrival[now]:
            if value is None:
                known.pop(h, None)
            else:
                known[h] = value
        if now < split-CALIBRATION:
            continue
        for lead in (1, 6):
            target = now + lead - 1
            if target >= end:
                continue
            for method in METHODS:
                y = predict(known, now, lead, method)
                if y is not None:
                    predictions[method, lead][target] = y
    # Freeze calibration at the start of the test; no late corrections.
    calibration = {}
    for seen in sorted(by_arrival):
        if seen > split:
            break
        for h, value in by_arrival[seen]:
            calibration[h] = value
    for lead in (1, 6):
        for method in METHODS:
            guesses = predictions[method, lead]
            errors = sorted(calibration[t] - y for t, y in guesses.items()
                            if t < split and calibration.get(t) is not None)
            # Do not use the test window to estimate uncertainty.
            pairs = [(y, actual[t][1]) for t, y in guesses.items()
                     if split+lead-1 <= t < end and t in actual and actual[t][1] is not None]
            row = dict(method=method, horizon=lead, n=len(pairs), missing=TEST-len(pairs))
            if len(errors) >= 20 and pairs:
                center = median(errors)
                mad = median(abs(e-center) for e in errors)
                lower = min(-1, errors[math.ceil(.05*len(errors))-1])
                upper = max(1, errors[math.ceil(.95*len(errors))-1])
                loss = hits = width = absolute = 0
                for y, fact in pairs:
                    lo, hi = max(0, y+lower), y+upper
                    hits += lo <= fact <= hi
                    absolute += abs(y-fact)
                    width += hi-lo
                    for q, estimate in ((.05, lo), (.5, y), (.95, hi)):
                        loss += (q-(fact < estimate))*(fact-estimate)
                n = len(pairs)
                row.update(mae=round(absolute/n, 3), loss=round(loss/(3*n), 3),
                           coverage=round(hits/n, 3), width=round(width/n, 3), mad=mad)
            yield row


def demo():
    for h in range(HISTORY+CALIBRATION+TEST):
        value = 0 if h % 24 < 6 else 15 + h % 5 + 35 * (18 <= h % 24 < 22)
        if h % 113 == 55:
            value = None
        yield dict(hour=h, available=h+1, value=value)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--demo", action="store_true")
    source.add_argument("--file", type=Path)
    args = parser.parse_args()
    rows = demo() if args.demo else map(json.loads, args.file.read_text().splitlines())
    print(json.dumps(dict(synthetic=args.demo, results=list(evaluate(rows))), indent=2))
