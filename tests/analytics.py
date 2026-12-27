"""Operator analytics over disposable gateways and loopback Chat backends."""
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile
import time

from activation import CONFIG, change, serve
from core import ADMIN, CONSOLE, KEYS, MARKER, POLICY, call, chat, connect, issue, request, wait_until
from mock_chat import ALIAS, BIN, MODEL, ROUTE, App, backend, bundle

REPORT = ADMIN + "/analytics"
QUERY = dict(hours=1, group="tenant")
REPLY = "private-reply-marker"


class Counters(App):
    def do_POST(self):
        assert not self.headers.get("X-Zato-App") and not self.headers.get("X-Title")
        assert "PrivateOS" not in self.headers.get("User-Agent", "")
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        prompt = body["messages"][0]["content"]
        result = dict(object="chat.completion", model=body["model"],
                      choices=[dict(message=dict(role="assistant", content=REPLY))])
        if prompt != MARKER:
            count, output, cached = {
                "hit": (20, 2, 20), "miss": (80, 4, 0), "unknown": (100, 6, None)
            }[prompt]
            usage = dict(prompt_tokens=count, completion_tokens=output,
                         total_tokens=count + output)
            if cached is not None:
                usage["prompt_tokens_details"] = dict(cached_tokens=cached)
                usage["completion_tokens_per_second"] = 10 * output
                usage["gufo"] = dict(cache_hit=bool(cached), queue_ms=output,
                                     private_metric=123, detail=REPLY)
            result["usage"] = usage
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        # Delay the body separately from headers. Use two slower samples for p95.
        time.sleep({"hit": 0.1, "miss": 0.05}.get(prompt, 0.005))
        self.wfile.write(json.dumps(result).encode())


def access(admin, data, op, token):
    conn = connect(admin)
    try:
        conn.request("POST", REPORT, json.dumps(QUERY), {"Content-Type": "application/json"})
        response = conn.getresponse()
        assert response.status == 401 and json.load(response)["error"]["code"] == "invalid_key"
    finally:
        conn.close()
    call(admin, REPORT, token, QUERY, 401)
    call(data, REPORT, op, QUERY, 404)
    call(data, REPORT, token, QUERY, 404)
    call(admin, REPORT + "?hours=1", op, QUERY, 400)
    call(admin, REPORT, op, QUERY, 400, {"Content-Type": "text/plain"})
    call(admin, REPORT, op, dict(QUERY, filters={"tenant": "x"*4096}), 413)
    for bad in (dict(hours=0), dict(hours=2), dict(hours=-1), dict(hours="1"),
                dict(group="bad_group"), dict(detail=True), dict(filters=[]),
                dict(filters={"node": ""}), dict(filters={"secret": MARKER}),
                dict(filters={"key_id": 1})):
        call(admin, REPORT, op, dict(QUERY, **bad), 400)
    for missing in ("hours", "group"):
        call(admin, REPORT, op, {k: v for k, v in QUERY.items() if k != missing}, 400)
    empty = call(admin, REPORT, op, QUERY)
    assert empty["total"]["requests"] == 0 and not empty["groups"]
    assert all(empty["total"][k] is None for k in
               ("hit_rate", "input", "output", "p50_ms", "p95_ms", "ttfb_ms", "ttft_ms"))


def traffic(data, grants):
    one, two, three = [g["secret"] for g in grants]
    pin_a = {"X-Zato-Deployment": "a-01"}
    pin_b = {"X-Zato-Deployment": "b-01"}
    call(data, ROUTE, one, chat("hit"), headers=pin_a)
    call(data, ROUTE, two, chat("miss", model=MODEL), headers=pin_a)
    call(data, ROUTE, three, chat("unknown"), headers={
        **pin_a, "X-Zato-App": "My Editor", "X-Title": "Ignored",
        "User-Agent": "curl/8.1 (PrivateOS)"})
    call(data, ROUTE, three, chat(), headers={
        **pin_a, "X-Title": "Notes v2.4", "User-Agent": "curl/8.1 (PrivateOS)"})
    call(data, ROUTE, three, chat(), headers={
        **pin_a, "X-Zato-App": "user@private.invalid", "User-Agent": "curl/8.1 (PrivateOS)"})
    for _ in range(14):
        call(data, ROUTE, three, chat(), headers=pin_a)
    conn, response = request(data, ROUTE, three, chat(stream=True), {**pin_b, "X-Title": "notes"})
    try:
        assert response.status == 200 and b"[DONE]" in response.read()
    finally:
        conn.close()
    call(data, ROUTE, three, chat("failed"), 503, {**pin_b, "X-Zato-App": "my-editor"})


def reports(admin, op, ids, rows):
    def report(group="tenant", hours=1, **filters):
        return call(admin, REPORT, op, dict(hours=hours, group=group, filters=filters))

    full = report()
    bands = full["cache_comparison"]
    assert bands and not full["cache_truncated"]
    assert all(r["min_tokens"] == 1 and r["model"] == MODEL and r["stats"]["ttft_samples"] == 0 for r in bands)
    assert [sum(r["stats"][field] for r in bands)
            for field in ("samples","input","cached","uncached")] == [2,100,20,80]
    assert not report(tenant="beta")["cache_comparison"]
    total = full["total"]
    assert total["cache_coverage"] == 2 / 21
    assert full["series"][-1]["quality"]["current"]
    assert full["lost"] == 0
    for i, row in enumerate(full["series"]):
        q = row["quality"]
        assert q["from"] == full["start"] + i * full["step"]
        assert q["until"] == q["from"] + full["step"]
        if not q["current"]:
            assert q["covered_ms"] + q["missing_ms"] == full["step"]
        if q["state"] == "empty":
            assert not row["requests"] and row["ttft_p95_ms"] is None
    assert len(full["covered_ms"]) == len(full["series"])
    assert all(0 <= n <= full["step"] for n in full["covered_ms"])
    c = full["comparison"]
    assert c["until"] - c["from"] == 2 * 3600000
    assert len(c["covered_ms"]) == 2
    assert c["previous"]["requests"] == 0
    assert report(hours=720)["comparison"] is not None
    assert full["dropped"] == 0 and not full["filters_truncated"]
    assert total["requests"] == 21 and total["errors"] == 1 and total["complete"] == 3
    assert sum(count for _, count in full["heatmap"]["hours"]) == 21
    assert full["heatmap"]["unplaced"] == 0
    assert len(full["performance"]) == 1
    model = full["performance"][0]
    assert (model["operation"], model["model"], model["revision"], model["calls"]) == (
        "llm.chat", MODEL, "test-r1", 20)
    assert model["generation"] == [60, 2]
    assert total["attempts"] == total["model_calls"] == total["work_samples"] == 21
    assert total["generations"] == 20 and total["model_errors"] == 1
    assert (total["input"], total["output"]) == (200, 12)
    # 20/20 and 0/80 give 20%. Missing counters never enter the denominator.
    assert total["cache_samples"] == 2 and total["cache_input"] == 100
    assert total["cached"] == 20 and total["hit_rate"] == 0.2
    metrics = full["metrics"]
    for timer in ("gateway", "upstream"):
        samples = sorted(r[f"{timer}_ms"] for r in rows)
        assert len(samples) == total[f"{timer}_samples"] == 21
        assert metrics[f"{timer}_ms"][1] == 21
        assert abs(metrics[f"{timer}_ms"][0] - sum(samples)) < 0.001
        for pct, rank in ((50, 10), (95, 19)):
            measured = total[f"{timer}_p{pct}_ms"]
            assert samples[rank] * 0.998 <= measured <= samples[rank] + 1e-6
    assert all(r["gateway_ms"] + r["upstream_ms"] <= r["ms"] + 1 for r in rows)
    slow = report(key_id=ids[0])["total"]
    assert slow["upstream_p50_ms"] >= 99
    assert slow["gateway_p50_ms"] < slow["upstream_p50_ms"]
    assert metrics["gufo.queue_ms"] == [6, 2] and metrics["gufo.cache_hit"] == [1, 2]
    assert metrics["input_cache_read"] == [20, 2] and metrics["prompt_tokens"] == [200, 3]
    assert "gufo.private_metric" not in metrics
    durations = sorted(r["ms"] for r in rows)
    first_bytes = sorted(r["ttfb_ms"] for r in rows if r["ttfb_ms"] is not None)
    first_tokens = [r["ttft_ms"] for r in rows if r["ttft_ms"] is not None]
    assert len(durations) == 21 and len(first_bytes) == 20 and len(first_tokens) == 1
    assert total["p50_ms"] == durations[10] and total["p95_ms"] == durations[19] >= 45
    assert total["ttfb_ms"] == first_bytes[9] and total["ttfb_ms"] >= 4
    assert total["ttft_samples"] == 1 and total["ttft_ms"] == first_tokens[0]
    assert metrics["ttfb_ms"] == [sum(first_bytes), len(first_bytes)]
    assert total["ttft_p95_ms"] == first_tokens[0]
    assert metrics["ttft_ms"] == [first_tokens[0], 1]
    stream, = [r for r in rows if r.get("gateway_ttft_ms") is not None]
    assert 0 <= stream["gateway_ttft_ms"] <= stream["gateway_ms"]
    assert 0 <= stream["gateway_stream_ms"] <= stream["gateway_ms"]
    assert stream["sse_events"] == total["sse_events"] == 2
    assert total["gateway_ttft_samples"] == total["gateway_stream_samples"] == 1
    assert total["gateway_ttft_p50_ms"] == total["gateway_ttft_p95_ms"]
    assert abs(total["gateway_ms_per_1k_events"] - stream["gateway_stream_ms"] * 500) < 1e-6

    groups = dict(tenant={"alpha": 2, "beta": 19}, key_id=dict(zip(ids, [1, 1, 19])),
                  app={"my-editor": 2, "notes": 2, "curl": 1, "unknown": 16},
                  provider={"a": 19, "b": 2}, node={"a-01": 19, "b-01": 2}, model={ALIAS: 20, MODEL: 1},
                  operation={"llm.chat":21},resolved={MODEL:21},model_revision={"test-r1":21},
                  outcome={row["outcome"]: 20 if row["outcome"] == "ok" else 1 for row in rows})
    for field, counts in groups.items():
        result = report(field)
        assert result["key_names"] == dict(zip(ids, ["alpha · 1", "alpha · 2", "beta"]))
        assert result["total"] == total and result["group_count"] == len(counts)
        assert {g["label"]: g["stats"]["requests"] for g in result["groups"]} == counts
        assert result["filters"][field] == sorted(counts)
        assert result["groups"][0]["stats"]["requests"] == max(counts.values())
    assert {row["app"] for row in rows} == set(groups["app"])
    apps = report("app", key_id=ids[2])
    assert {g["label"]: g["stats"]["requests"] for g in apps["groups"]} == {
        **groups["app"], "unknown": 14}
    editor = report(key_id=ids[2], app="my-editor")["total"]
    assert editor["requests"] == 2 and editor["errors"] == 1
    selected = report("app", key_id=ids[2], app="my-editor")
    assert selected["group_count"] == 1 and selected["groups"][0]["label"] == "my-editor"
    compared = call(admin, REPORT, op, dict(hours=1, group="app", include_other_groups=True,
                                          filters=dict(key_id=ids[2], app="my-editor")))
    assert compared["groups"] == apps["groups"] and compared["group_count"] == 4
    assert {k:v for k,v in compared["groups_total"].items() if k != "metrics"} == apps["total"]
    assert compared["groups_total"]["metrics"] == {}
    all_apps = call(admin, REPORT, op, dict(hours=1, group="app", include_other_groups=True,
                                          filters=dict(app="my-editor")))
    for name in ("requests", "errors", "input", "output", "hit_rate", "p95_ms", "gateway_p95_ms"):
        assert all_apps["groups_total"][name] == total[name], name
    for field in ("total", "comparison", "metrics", "heatmap", "performance"):
        assert compared[field] == selected[field], field
    # The current bucket's missing_ms advances between the two requests.
    for actual, expected in zip(compared["series"], selected["series"], strict=True):
        assert {k: v for k, v in actual.items() if k != "quality"} == {
            k: v for k, v in expected.items() if k != "quality"}
    alpha = report(tenant="alpha")["total"]
    assert alpha["requests"] == 2 and alpha["hit_rate"] == 0.2 and alpha["ttft_ms"] is None
    beta = report(tenant="beta")["total"]
    assert beta["input"] == 100 and beta["cache_samples"] == 0 and beta["hit_rate"] is None
    assert report(node="b-01")["total"]["errors"] == 1
    assert report(model=MODEL)["total"]["hit_rate"] == 0
    hit = report(tenant="alpha", key_id=ids[0], node="a-01", model=ALIAS)
    assert sum(count for _, count in hit["heatmap"]["hours"]) == 1
    assert hit["performance"][0]["calls"] == 1
    assert hit["total"]["requests"] == 1 and hit["total"]["hit_rate"] == 1
    assert report(key_id=ids[0], tenant="beta")["groups"] == []
    for hours in (1, 6, 24, 168, 720, 2160, 8760, 17520):
        period = report(hours=hours)
        columns = {168: 28, 8760: 73, 17520: 73}.get(hours, 30)
        assert period["end"] - period["start"] == hours * 3600000 == period["step"] * columns
        assert len(period["series"]) == columns
        measured = [b["metrics"]["gufo.queue_ms"] for b in period["series"]
                    if "gufo.queue_ms" in b["metrics"]]
        assert [sum(t) for t in zip(*measured)] == [6, 2]
        assert all(not b["metrics"] for b in period["series"] if not b["requests"])
        unit = 60_000 if hours <= 24 else 3600_000 if hours <= 720 else 86_400_000
        assert period["start"] % unit == period["step"] % unit == 0
        for field in ("requests", "errors", "cache_samples", "cache_input", "cached",
                      "gateway_samples", "upstream_samples", "gateway_ttft_samples",
                      "gateway_stream_samples", "sse_events"):
            assert sum(b[field] for b in period["series"]) == total[field]
    return full


def test(root, a, b):
    bundle(root, {"a": a, "b": b})
    db = root / "control.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZATO_")}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, data):
        wait_until(lambda: all(n["state"] == "ready" for n in call(admin, CONSOLE, op)["nodes"]))
        grants = [call(admin, KEYS, op, dict(tenant_id=t, expires_at=None, policy=POLICY))
                  for t in ("alpha", "alpha", "beta")]
        ids = [g["key_id"] for g in grants]
        access(admin, data, op, grants[0]["secret"])
        traffic(data, grants)
        wait_until(lambda: call(admin, REPORT, op, QUERY)["total"]["requests"] == 21)
        rows = call(admin, CONSOLE, op)["requests"]
        result = reports(admin, op, ids, rows)
        call(admin, KEYS+"/"+ids[0]+"/revoke", op, {"reason": "retire test key"})

    history = root / "control.db.history.db"
    assert history.is_file() and history.stat().st_mode & 0o077 == 0
    with sqlite3.connect(history) as sql:
        saved = [json.loads(body) for body, in sql.execute("SELECT body FROM requests")]
        assert not saved
        stored = sql.execute("SELECT at,labels,stats FROM rollups").fetchall()
        assert all(at % 60_000 == 0 for at, _, _ in stored)
        assert not any(row["id"] in json.dumps(stored) for row in rows)
        assert sum(json.loads(entry[2])["totals"]["requests"] for entry in stored) == 21
    private = [MARKER, REPLY, "client-cookie", "sensitive-upstream-error", "private_metric",
               "PrivateOS", "Ignored", "user@private.invalid", "Notes v2.4", "curl/8.1",
               op, env["ZATO_MASTER_KEY"], *(g["secret"] for g in grants)]
    raw = json.dumps([result, rows, saved])
    assert all(value not in raw for value in private)
    for path in root.glob(history.name+"*"):
        disk = path.read_bytes()
        assert all(value.encode() not in disk for value in private)
    with serve(root, db, env) as (admin, _):
        assert call(admin, CONSOLE, op)["requests"] == []
        restored = call(admin, REPORT, op, QUERY)
        for field in ("total", "groups", "metrics", "filters"):
            assert restored[field] == result[field]
        assert ids[0] in restored["filters"]["key_id"]
        assert restored["key_names"][ids[0]] == "alpha · 1"
        assert restored["key_names"][ids[1]] == "alpha · 2"
        # The default never writes a stream of diagnostic events to stderr.
        assert not call(admin, CONSOLE, op)["logging"]["stderr"]

    # Insert independent collector evidence for closed UTC intervals.
    with sqlite3.connect(history) as sql:
        start, step = restored["start"] + 6 * restored["step"], restored["step"]
        sql.execute("INSERT INTO collector VALUES(?,?,2)", (start - 60_000, start + 2 * step))
        sql.execute("INSERT INTO losses VALUES(?,?)", (start + step, 7))
        sql.execute("INSERT INTO uptime VALUES(?,?)", (start + 2 * step, start + 4 * step))
    with serve(root, db, env) as (admin, _):
        after = call(admin, REPORT, op, QUERY)
        points = {p["quality"]["from"]: p for p in after["series"]}
        if start not in points:  # the start can advance across a minute boundary
            start -= 60_000
        assert points[start]["quality"]["state"] == "empty"
        assert points[start]["requests"] == 0 and points[start]["ttft_p95_ms"] is None
        assert points[start + step]["quality"]["state"] == "loss"
        assert points[start + 2 * step]["quality"]["state"] == "gap"
        assert after["lost"] == 7 and after["dropped"] == 0

    # Age only disposable rollups and let normal startup compact them to days.
    day = 86_400_000
    with sqlite3.connect(history) as sql:
        sql.execute("UPDATE rollups SET at = at - ?", (35 * day,))
    with serve(root, db, env) as (admin, _):
        merged = call(admin, REPORT, op, dict(QUERY, hours=2160))
        assert merged["total"] == result["total"]
        assert merged["heatmap"]["hours"] == [
            [at - 35 * day, n] for at, n in result["heatmap"]["hours"]]
        assert merged["performance"] == result["performance"]
        with sqlite3.connect(history) as sql:
            assert sql.execute("SELECT DISTINCT width FROM rollups").fetchall() == [(day,)]
            assert not sql.execute("SELECT 1 FROM requests").fetchone()
            for rowid, raw in sql.execute("SELECT rowid, stats FROM rollups").fetchall():
                stats = json.loads(raw)
                del stats["hours"]
                sql.execute("UPDATE rollups SET stats=? WHERE rowid=?", (json.dumps(stats), rowid))
        old = call(admin, REPORT, op, dict(QUERY, hours=2160))
        assert old["heatmap"] == {"hours": [], "unplaced": 21}
        # A previous gateway wrote four, then eight dimensions. Historical
        # traffic must remain filterable without guessing the application.
        with sqlite3.connect(history) as sql:
            for rowid, raw in sql.execute("SELECT rowid, labels FROM rollups").fetchall():
                labels = json.loads(raw)
                if labels[1] in ids[:2]:
                    length = 4 if labels[1] == ids[0] else 8
                    sql.execute("UPDATE rollups SET labels=? WHERE rowid=?",
                                (json.dumps(labels[:length]), rowid))
        old = call(admin, REPORT, op, dict(hours=2160, group="app",
                                         filters={"app": "unknown"}))
        assert old["total"]["requests"] == 16 and old["groups"][0]["label"] == "unknown"


def alias_change(root, a):
    new = "demo/chat@r2"

    def configure(registry, target):
        registry["models"].append(dict(registry["models"][0], id=new, revision="test-r2"))
        offers = registry["deployments"][0]["offerings"]
        offers.append(dict(offers[0], id="a.next", model=new, upstream_model="next-internal"))
        registry["aliases"][ALIAS] = target

    bundle(root, {"a": a}, lambda r: configure(r, MODEL))
    stage = root / "staged" / "new"
    stage.mkdir(parents=True)
    digest = bundle(stage, {"a": a}, lambda r: configure(r, new))
    stage.rename(stage.with_name(digest))
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, data):
        token = issue(admin, op, providers=["a"], models=[MODEL, new])["secret"]
        ready = lambda: call(admin, CONSOLE, op)["nodes"][0]["state"] == "ready"
        wait_until(ready)
        call(data, ROUTE, "invalid", chat(), 401)
        call(data, ROUTE, token, chat("hit"))
        rev = call(admin, CONFIG, op)["revision"]
        preview = call(admin, ADMIN + "/console/inspect", op, dict(digest=digest))
        assert preview["alias_changes"] == [dict(alias=ALIAS, previous=MODEL, model=new)]
        change(admin, op, rev, CONFIG + "/activate", dict(digest=digest))
        wait_until(ready)
        call(data, ROUTE, token, chat("miss"))

        def report(group):
            return call(admin, REPORT, op, dict(hours=1, group=group, filters=dict(model=ALIAS)))

        wait_until(lambda: report("resolved")["total"]["model_calls"] == 2)
        for field, names in [("resolved", {MODEL, new}), ("model_revision", {"test-r1", "test-r2"})]:
            result = report(field)
            assert {g["label"] for g in result["groups"]} == names
            assert {(m["model"], m["revision"]) for m in result["performance"]} == {
                (MODEL, "test-r1"), (new, "test-r2")}
            assert result["total"]["model_success"] == 1
            assert result["total"]["hit_rate"] == 0.2
            assert all(g["stats"]["model_calls"] == 1 for g in result["groups"])
    with sqlite3.connect(root / "control.db.history.db") as sql:
        sql.execute("UPDATE rollups SET at = at - ?", (35 * 86_400_000,))
    with serve(root, db, env) as (admin, _):
        merged = call(admin, REPORT, op, dict(QUERY, hours=2160, filters=dict(model=ALIAS)))
        assert merged["performance"] == result["performance"]
        assert sum(count for _, count in merged["heatmap"]["hours"]) == 2


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=Counters) as a, backend() as b:
        test(Path(temp), a, b)
    with tempfile.TemporaryDirectory() as temp, backend(handler=Counters) as a:
        alias_change(Path(temp), a)
    print("PASS analytics, grouping, aliases, weighted cache, timings, privacy, restart, compaction")
