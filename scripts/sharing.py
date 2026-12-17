"""Private pilot tools. Read only, no automatic dispatch or redirects."""
import argparse
from collections import defaultdict
from datetime import datetime, timezone
from http.client import HTTPConnection, HTTPSConnection
import json
from math import ceil
from pathlib import Path
from statistics import median
import sys
import time
from urllib.parse import urlsplit
from uuid import UUID

HOUR = 3600000


def fetch(args):
    addr = urlsplit(args.origin)
    if (addr.path not in ("", "/") or addr.username is not None or not addr.hostname
            or addr.query or addr.fragment):
        raise ValueError("Укажите только адрес входа")
    if addr.scheme == "https":
        transport = HTTPSConnection
    elif addr.scheme == "http" and addr.hostname in ("localhost", "127.0.0.1", "::1"):
        transport = HTTPConnection
    else:
        raise ValueError("Вне localhost нужен HTTPS")
    key = args.key.read_text().strip()
    if key.startswith("{"):
        key = json.loads(key)["secret"]
    if not key.startswith("zk_") or not key.isascii() or not key.isprintable():
        raise ValueError("Требуется ключ данных")
    conn = transport(addr.hostname, addr.port, timeout=6)
    try:
        path = "/api/v1/catalog"
        if args.command == "receipt":
            path = "/api/v1/receipts/" + str(args.id)
        conn.request("GET", path, headers={"Authorization": "Bearer " + key})
        res = conn.getresponse()
        if res.status == 401:
            raise ValueError("Ключ отклонён. Проверьте срок и адрес.")
        if res.status == 404 and args.command == "receipt":
            raise ValueError("Квитанция недоступна с этим ключом или вытеснена.")
        if res.status != 200:
            raise ValueError("Ошибка входа HTTP " + str(res.status))
        data = json.loads(res.read(4 * 1024 * 1024))
    finally:
        conn.close()
    if args.command == "status" and args.model:
        target = data["aliases"].get(args.model, args.model)
        data["offers"] = [o for o in data["offers"] if o["model"] == target
                          and (not args.operation or o["operation"] == args.operation)]
        if not data["offers"]:
            raise ValueError("Модель или операция недоступна с этим ключом")
    return data


def percentile(values, p):
    return sorted(values)[ceil(len(values)*p)-1] if values else None


def summary(rows):
    pairs = []
    for row in rows:
        u = row["usage"]
        total = u.get("prompt_tokens")
        cached = u.get("input_cache_read")
        if type(total) is int and type(cached) is int and 0 <= cached <= total:
            pairs.append((total, cached))
    tokens = sum(a for a, _ in pairs)
    hits = sum(b for _, b in pairs)
    ttft = [r["ttft_ms"] for r in rows if r.get("ttft_ms") is not None]
    return dict(n=len(rows), errors=sum(r["outcome"] != "ok" for r in rows),
                p95_ms=percentile([r["duration_ms"] for r in rows], .95),
                median_ttft_ms=percentile(ttft, .5), ttft_samples=len(ttft),
                cache_samples=len(pairs), hit_rate=hits/tokens if tokens else None,
                uncached=tokens-hits if pairs else None,
                revisions=sorted({r["config_revision"] for r in rows}))


def compare(events, now, owner=None, capacity=None):
    """Two complete 24-hour periods. Missing hours stay unknown."""
    hour = now // HOUR
    buckets = defaultdict(lambda: [[], []])
    demand = defaultdict(int)
    intervals = []
    changes = []
    probes = {}
    for row in sorted(events, key=lambda e: e["timestamp_ms"]):
        end = row["timestamp_ms"]
        if end > now or row.get("event") != "request_finished":
            continue
        if row["operation"] == "check.chat":
            key = row["deployment"], row["model"], row.get("check_mode")
            ok = row["outcome"] == "ok"
            if probes.get(key, True) != ok:
                changes.append(dict(target=key, at=end, state="recovered" if ok else "failed"))
            probes[key] = ok
            continue
        if not row.get("attempts"):
            continue
        start = end - row["duration_ms"]
        if row["operation"] == "llm.chat" and hour-24*28 <= start//HOUR < hour:
            demand[start//HOUR] += 1
        if not hour-48 <= end//HOUR < hour:
            continue
        size = row.get("input_bytes")
        band = ("unknown" if size is None else "<1KiB" if size < 1024 else
                "1–16KiB" if size < 16384 else ">=16KiB")
        key = row["operation"], row["requested_model"], band
        buckets[key][int(end//HOUR >= hour-24)].append(row)
        if owner and row.get("tenant_id") != owner and row.get("tenant_id"):
            intervals.append((start, end, row["tenant_id"]))
    # Only rank hours with repeated observations. No data never means idle.
    windows = []
    for h in range(hour+1, hour+25):
        samples = [n for t, n in demand.items() if t % 24 == h % 24]
        if len(samples) >= 3:
            windows.append(dict(utc=datetime.fromtimestamp(h*3600, timezone.utc).isoformat(),
                                days=len(samples), median=median(samples),
                                observed_range=[min(samples), max(samples)]))
    windows.sort(key=lambda w: (w["median"], w["observed_range"][1]))
    report = dict(comparison=[dict(operation=k[0], model=k[1], bytes=k[2],
                                  previous=summary(a), latest=summary(b))
                             for k, (a, b) in sorted(buckets.items())],
                  quiet_hours=windows[:2], probe_changes=changes,
                  coverage="Observed completions only. Missing hours excluded.")
    if owner:
        # Simulate one group. Rejected calls do not occupy future slots.
        active = []
        rejected = defaultdict(int)
        for start, end, tenant in sorted(intervals):
            active = [t for t in active if t > start]
            if len(active) >= max(capacity-1, 1):
                rejected[tenant] += 1
            else:
                active.append(end)
        report["guest_slot_refusals"] = dict(rejected)
    return report


def read_log(path, key=None):
    with path.open() as stream:
        for line in stream:
            if not line.lstrip().startswith("{"):
                continue
            row = json.loads(line)
            if row.get("event") == "request_finished" and (not key or row.get("key_id") == key):
                yield row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("status", "receipt"):
        cmd = sub.add_parser(name)
        cmd.add_argument("origin")
        cmd.add_argument("key", type=Path)
        if name == "status":
            cmd.add_argument("model", nargs="?")
            cmd.add_argument("operation", nargs="?")
        else:
            cmd.add_argument("id", type=UUID)
    report = sub.add_parser("report")
    report.add_argument("log", type=Path)
    report.add_argument("--owner")
    report.add_argument("--capacity", type=int)
    report.add_argument("--nodes", nargs="+")
    cache = sub.add_parser("cache")
    cache.add_argument("key_id")
    cache.add_argument("model")
    cache.add_argument("before", type=Path)
    cache.add_argument("after", type=Path)
    args = parser.parse_args()
    if args.command == "report":
        if args.owner and (not args.capacity or args.capacity < 1 or not args.nodes):
            parser.error("--owner requires --capacity and --nodes for one group")
        rows = (r for r in read_log(args.log) if not args.nodes or r.get("deployment") in args.nodes)
        data = compare(rows, int(time.time()*1000), args.owner, args.capacity)
    elif args.command == "cache":
        data = {version: summary([r for r in read_log(path, args.key_id)
                                 if r.get("requested_model") == args.model
                                 and r["operation"] == "llm.chat" and r["outcome"] == "ok"])
                for version, path in (("before", args.before), ("after", args.after))}
    else:
        data = fetch(args)
    print(json.dumps(data, ensure_ascii=False, indent=2 if args.command != "receipt" else None))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError) as error:
        sys.exit(str(error))
