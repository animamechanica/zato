"""Operator-only deployment settings on disposable loopback upstreams."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile
import time

from activation import CONFIG, change, serve
from core import ADMIN, CONSOLE, PLAN, PREVIEW, call, chat, issue, request, wait_until
from media import audio
from mock_chat import App, BIN, MODEL, ROUTE, backend, bundle
from text import REPLY, RESPONSES, text

NODES = ADMIN + "/deployments"
A = NODES + "/a-01/settings"
B = NODES + "/b-01/settings"
EDIT = dict(name="Чат №1", draining=False, max_inflight=1, timeout_secs=1,
            reason="reserve one slot for B")


class Node(App):
    def do_POST(self):
        if self.path == "/engine/respond":
            self.rfile.read(int(self.headers["Content-Length"]))
            self.server.calls.append(self.path)
            self.server.cancelled.wait(timeout=5)
        else:
            super().do_POST()


def defaults(nodes):
    assert all(n["name"] == "" and n["timeout_secs"] == 30 and n["app"] == "test"
               and n["max_inflight"] == n["max_allowed"] == 2 for n in nodes)


def check_access(admin, data, op, token, rev, a):
    view = call(admin, CONSOLE, op)
    defaults(view["nodes"])
    assert "base_url" not in json.dumps(view)
    details = call(admin, A, op)
    assert details == dict(id="a-01", base_url=f"http://127.0.0.1:{a.server_port}",
                           app="test", auth_mode="none", revision=rev,
                           offerings=details["offerings"])
    assert len(details["offerings"]) == 3
    for offer in details["offerings"]:
        base = {"id", "approved", "model", "upstream_model", "operation", "profile"}
        assert set(offer) == (base if offer["operation"] == "text.embed"
                              else base | {"token_hints", "provider_tokens"})
    for hints in ({"a.chat": {"output": 0}}, {"b.chat": {"context": 32}},
                  {"a.embed": {"output": 32}}, {"a.chat": {"bad": 2}}):
        change(admin, op, rev, A, dict(EDIT, token_hints=hints), 400)
    call(data, A, op, status=404)
    call(admin, A, token, status=401)
    call(admin, A + "?extra=1", op, status=400)
    call(admin, NODES + "/missing/settings", op, status=404)
    change(admin, token, rev, A, EDIT, 401)
    change(admin, op, rev, NODES + "/missing/settings", EDIT, 400)
    call(admin, A, op, EDIT, 428)
    call(admin, A, op, EDIT, 400, {"If-Match": "*"})
    for bad in (dict(id="b-01"), dict(base_url="http://localhost"),
                dict(auth={}), dict(reason="  "), dict(reason="x" * 513),
                dict(max_inflight=0), dict(max_inflight=3), dict(max_inflight=1.1),
                dict(name="я" * 81), dict(name="x\n"), dict(timeout_secs=0),
                dict(timeout_secs=91), dict(draining=1)):
        change(admin, op, rev, A, dict(EDIT, **bad), 400)
    for field in ("reason", "draining", "max_inflight", "timeout_secs"):
        change(admin, op, rev, A, {k: v for k, v in EDIT.items() if k != field}, 400)
    assert call(admin, CONFIG, op)["revision"] == rev


def capacity(admin, data, op, grant, rev, a):
    key = grant["secret"]
    plan = dict(PLAN, key_id=grant["key_id"], model="respond",
                operation="llm.responses", profile="openai.responses.stateless.v1",
                parameters={})
    assert call(admin, PREVIEW, op, plan)["selected"] == "a.respond"
    conn, stream = request(data, ROUTE, key, chat("pause", stream=True))
    try:
        assert stream.status == 200 and b"data:" in stream.readline()
        # A slot reserved under the old revision still counts after a limit cut.
        config = change(admin, op, rev, A, EDIT)
        assert call(admin, NODES, op)[0]["inflight"] == 1
        preview = call(admin, PREVIEW, op, plan)
        assert preview["selected"] is None
        assert dict(offering="a.respond", reason="node_capacity") in preview["rejected"]
        call(data, RESPONSES, key, REPLY, 503)
        call(data, ROUTE, key, chat(), 503)
        assert len(a.calls) == 1
        a.release.set()
        assert b"[DONE]" in stream.read()
    finally:
        a.release.set()
        conn.close()
    assert call(admin, PREVIEW, op, plan)["selected"] == "a.respond"
    for route, payload in ((ROUTE, chat("stall")), (RESPONSES, REPLY)):
        for stream in (False, True):
            start = time.monotonic()
            error = call(data, route, key, dict(payload, stream=stream), 504)
            assert error["error"]["code"] == "upstream_timeout"
            assert 0.8 <= time.monotonic() - start < 3
        call(data, ROUTE, key, chat())
    a.cancelled.set()
    assert len(a.calls) == 7
    call(data, ROUTE, key, chat())
    return config


def test(root, a, b):
    def configure(registry):
        registry["capacity_groups"]["shared"] = 2

    digest = bundle(root, {"a": a, "b": b}, configure, extra=text)
    db = root / "control.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZATO_")}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, data):
        wait_until(lambda: all(n["state"] == "ready" for n in call(admin, NODES, op)))
        grant = issue(admin, op, operations=["llm.chat", "llm.responses"],
                      models=[MODEL, "demo/respond@r1"], max_inflight=2, providers=["a"])
        rev = call(admin, CONFIG, op)["revision"]
        check_access(admin, data, op, grant["secret"], rev, a)

        def race(_):
            conn, res = request(admin, A, op, dict(EDIT, draining=True),
                                {"If-Match": f'"{rev}"'})
            res.read()
            conn.close()
            return res.status
        with ThreadPoolExecutor(2) as pool:
            assert sorted(pool.map(race, [1, 2])) == [200, 412]
        changed = call(admin, CONFIG, op)
        assert changed["digest"] == digest and changed["revision"] > rev
        call(data, ROUTE, grant["secret"], chat(), 503)
        other = dict(EDIT, name="б" * 80, draining=True, timeout_secs=90)
        disabled = change(admin, op, changed["revision"], B, other)
        assert all(n["state"] == "draining" for n in call(admin, NODES, op))
        current = change(admin, op, disabled["revision"], A, dict(EDIT, max_inflight=2))
        n1, n2 = call(admin, NODES, op)
        assert n1["state"] == "ready" and n2["state"] == "draining"
        assert n2["name"] == other["name"] and n2["timeout_secs"] == 90
        latest = capacity(admin, data, op, grant, current["revision"], a)
        # The old drain endpoint must carry forward both nodes' settings.
        final = change(admin, op, latest["revision"], NODES + "/b-01/drain",
                       dict(reason="keep offline"))
        assert final["digest"] == digest
    with sqlite3.connect(db) as sql:
        events = sql.execute("SELECT event_id, action, target_id, details_json "
                             "FROM audit_events WHERE action LIKE 'deployment.%' "
                             "ORDER BY event_id").fetchall()
        assert len(events) == 5 and all(row[2] == digest for row in events)
        assert events[-2][:2] == (latest["revision"], "deployment.settings")
        audit = json.loads(events[-2][3])
        assert audit["reason"] == EDIT["reason"] and audit["id"] == "a-01"
        assert audit["drained"] == ["b-01"]
        assert audit["settings"]["a-01"] == dict(name=EDIT["name"], max_inflight=1,
                                                 timeout_secs=1)
        assert json.loads(events[-1][3])["settings"] == audit["settings"]
    with serve(root, db, env) as (admin, data):
        wait_until(lambda: call(admin, NODES, op)[0]["state"] == "ready")
        assert call(admin, CONFIG, op) == final
        assert call(admin, A, op)["revision"] == final["revision"]
        n1, n2 = call(admin, CONSOLE, op)["nodes"]
        assert n1["name"] == EDIT["name"] and n1["max_inflight"] == n1["timeout_secs"] == 1
        assert n2["name"] == other["name"] and n2["state"] == "draining"
        reset = change(admin, op, final["revision"], A, dict(EDIT, name=""))
        assert call(admin, NODES, op)[0]["name"] == ""
        # Add unrelated models, then roll back after a process restart.
        def expanded(registry, routes, bindings):
            text(registry, routes, bindings)
            audio(registry, routes, bindings)

        stage = root / "staged" / "new"
        stage.mkdir(parents=True)
        added = bundle(stage, {"a": a, "b": b}, configure, extra=expanded)
        stage.rename(stage.with_name(added))
        before = len(b.calls)
        token = issue(admin, op, providers=["b"])["secret"]

        def publish(_):
            conn, res = request(admin, CONFIG + "/activate", op, dict(digest=added),
                                {"If-Match": f'"{reset["revision"]}"'})
            res.read()
            conn.close()
            return res.status

        with ThreadPoolExecutor(2) as pool:
            assert sorted(pool.map(publish, [1, 2])) == [200, 412]

        def preserved(admin, data, expected):
            wait_until(lambda: call(admin, NODES, op)[0]["state"] == "ready")
            assert call(admin, CONFIG, op)["digest"] == expected
            n1, n2 = call(admin, NODES, op)
            assert n1["max_inflight"] == n1["timeout_secs"] == 1
            assert n2["timeout_secs"] == 90 and n2["max_inflight"] == 1
            assert n2["name"] == other["name"] and n2["state"] == "draining"
            call(data, ROUTE, token, chat(), 503)
            assert len(b.calls) == before

        preserved(admin, data, added)
    with serve(root, db, env) as (admin, data):
        preserved(admin, data, added)
        active = call(admin, CONFIG, op)
        change(admin, op, active["revision"], CONFIG + "/activate", dict(digest=digest))
        preserved(admin, data, digest)
        change(admin, op, final["revision"], A, EDIT, 412)
        hints = {"a.chat": {"context": 8192, "output": 4}, "a.respond": {"context": 16384}}
        active = change(admin, op, call(admin, CONFIG, op)["revision"], A, dict(EDIT, token_hints=hints))
    with serve(root, db, env) as (admin, data):
        wait_until(lambda: call(admin, NODES, op)[0]["state"] == "ready")
        settings = call(admin, A, op)["offerings"]
        assert {o["id"]: o["token_hints"] for o in settings if "token_hints" in o} == hints
        def catalog():
            return {o["operation"]: o["token_hints"] for o in
                    call(data, "/api/v1/catalog", grant["secret"])["offers"]}
        assert catalog() == {"llm.chat": hints["a.chat"], "llm.responses": hints["a.respond"]}
        call(data, ROUTE, grant["secret"], chat(max_tokens=16385))
        assert a.calls[-1][2]["max_tokens"] == 16385
        change(admin, op, active["revision"], A, dict(EDIT, token_hints={"a.chat": {}}))
        assert catalog() == {"llm.chat": {}, "llm.responses": hints["a.respond"]}


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=Node) as a, backend() as b:
        test(Path(temp), a, b)
    print("PASS deployment settings, CAS, audit, independent drain, shared slots, timeouts, restart")
