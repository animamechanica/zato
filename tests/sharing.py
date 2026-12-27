"""Private pilot with disposable credentials, no live inference."""
import json
import os
import secrets
import tempfile
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import patch
from uuid import UUID, uuid4

from activation import change, serve
from mock_chat import BIN, bundle
from core import (ADMIN, ALIAS, CONSOLE, KEYS, MODEL, PLAN, POLICY, PREVIEW,
                  ROUTE, backend, call, chat, gateway, issue, request, wait_until)
from text import REPLY, RESPONSES, Text, text


TOOL = Path(__file__).resolve().parents[1] / "scripts/sharing.py"


def tool(*args):
    return json.loads(subprocess.check_output([sys.executable, "-B", TOOL, *args]))


def offline(root):
    hour = 3600000
    now = int(time.time()*1000)//hour
    def write(name, count):
        events = []
        for days in range(1, 6):
            for slot in (1, 2):
                at = (now - days*24 + slot)*hour + 2000
                for n in range(slot):
                    events.append(dict(event="request_finished", timestamp_ms=at,
                        deployment="a-01", key_id="test", tenant_id="test",
                        operation="llm.chat", requested_model=ALIAS, outcome="ok",
                        attempts=1, config_revision=1, input_bytes=64, duration_ms=100,
                        ttft_ms=24, usage=dict(prompt_tokens=10, input_cache_read=count)))
        for n in range(8):
            events.append(dict(events[0], timestamp_ms=(now-1)*hour, input_bytes=32768,
                               duration_ms=900))
        for outcome in ("upstream_error", "upstream_error", "ok"):
            events.append(dict(events[0], model=MODEL, operation="check.chat", outcome=outcome))
        path = root / name
        path.write_text("".join(json.dumps(e)+"\n" for e in events))
        return path
    a, b = write("a.log", 3), write("b.log", None)
    comparison = tool("cache", "test", ALIAS, a, b)
    assert comparison["before"]["hit_rate"] == .3
    assert comparison["after"]["hit_rate"] is None
    data = tool("report", a, "--owner", "mine", "--capacity", "2", "--nodes", "a-01")
    assert len(data["quiet_hours"]) == 2 and len(data["probe_changes"]) == 2
    assert data["guest_slot_refusals"]["test"] > 0
    assert len(data["comparison"]) == 2
    short = next(g for g in data["comparison"] if g["bytes"] == "<1KiB")
    assert short["previous"]["p95_ms"] == short["latest"]["p95_ms"] == 100
    print("ok  cache coverage, mix shift, quiet hours, alerts, simulated reserve")


def closed_window():
    with tempfile.TemporaryDirectory() as work, backend() as a, backend() as b:
        root = Path(work)
        bundle(root, {"a": a, "b": b})
        rules = root / "hours.json"
        rules.write_text(json.dumps({"windows": {"a-01": {
            "days": list(range(7)), "start": 0, "end": 24, "until": 1}}}))
        env = dict(os.environ, ZATO_SHARING_FILE=str(rules),
                   ZATO_MASTER_KEY=secrets.token_hex(32))
        db = root / "control.db"
        op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
        with serve(root, db, env) as (admin, data):
            wait_until(lambda: call(admin, CONSOLE, op)["nodes"][1]["state"] == "ready")
            key = issue(admin, op)
            catalog = call(data, "/api/v1/catalog", key["secret"])
            assert not catalog["offers"][0]["ready"] and catalog["offers"][0]["next_open"] is None
            assert call(admin, PREVIEW, op, dict(PLAN, key_id=key["key_id"]))["selected"] == "b.chat"
            error = call(data, ROUTE, key["secret"], chat(), 503, {"X-Zato-Deployment": "a-01"})
            assert error["error"]["code"] == "outside_hours"
            call(data, ROUTE, key["secret"], chat())
            assert not a.probes and not a.calls and len(b.calls) == 1
        print("ok  expired schedule skips checks, rejects pin, keeps private alternative")


def main():
    closed_window()
    with tempfile.TemporaryDirectory() as work, backend() as a, backend() as b:
        root = Path(work)
        offline(root)
        rules = root / "sharing.json"
        rules.write_text(json.dumps({
            "tenants": {"test": {"parallel": 1, "output": 16}},
            "reserve_for": {"shared": "owner"}, "affinity": True}))
        def extra(registry, routes, bindings):
            registry["capacity_groups"]["shared"] = 2
            registry["providers"][0].update(public_owner="team", label="http://internal")
            registry["deployments"][1]["offerings"][0]["token_hints"] = {"output": 24}
        with patch.dict(os.environ, ZATO_SHARING_FILE=str(rules)), gateway(
                root, {"a": a, "b": b}, extra=extra) as (data, admin, op, _):
            key = issue(admin, op)
            token = key["secret"]
            other = issue(admin, op)["secret"]
            def guest(tenant):
                return call(admin, KEYS, op, dict(tenant_id=tenant, expires_at=None, policy=POLICY))["secret"]
            owner = guest("owner")
            third = guest("third")
            catalog = call(data, "/api/v1/catalog", token)
            assert catalog["output_limit"] == 16 and catalog["tenant_parallel"] == 1
            assert len(catalog["offers"]) == 2 and catalog["aliases"][ALIAS] == MODEL
            assert "internal" not in str(catalog) and "127.0" not in str(catalog)
            rows = catalog["offers"]
            assert [r["owner"] for r in rows] == ["team", "b"]
            assert all(r["observation"] == "fresh" and r["streaming"] for r in rows)
            assert all("relay" not in r and "deployment" not in r for r in rows)
            assert [r["token_hints"] for r in rows] == [{}, {"output": 24}]
            restricted = issue(admin, op, providers=["b"])
            limited = call(data, "/api/v1/catalog", restricted["secret"])
            assert [r["owner"] for r in limited["offers"]] == ["b"]
            assert limited["offers"][0]["token_hints"] == rows[1]["token_hints"]
            plan = call(admin, PREVIEW, op, dict(PLAN, key_id=restricted["key_id"]))
            assert plan["selected"] == "b.chat"
            file = root / "guest.key"
            file.write_text(token)
            assert tool("status", data, file, ALIAS, "llm.chat")["output_limit"] == 16
            plan = dict(PLAN, key_id=key["key_id"])
            sim = call(admin, PREVIEW, op, dict(plan, offline="a-01"))
            assert sim["selected"] == "a.chat" and sim["simulation"]["selected"] == "b.chat"
            sim = call(admin, PREVIEW, op, dict(plan, busy_group="shared"))
            assert not sim["simulation"]["selected"]
            cfg = call(admin, ADMIN + "/config", op)
            assert call(admin, CONSOLE, op)["groups"] == [
                dict(id="shared", limit=2, fixed_reserve=True, reserve_for="owner")]
            edit = dict(action="update", id="shared", limit=2, reason="fixed reservation")
            for attempt in [dict(limit=1), dict(reserve_for=""), dict(reserve_for="other")]:
                change(admin, op, cfg["revision"], ADMIN + "/groups", dict(edit, **attempt), 400)
            cases = [dict(plan, parameters={"max_tokens": 1+i%16},
                          features=["sse"] if i%2 else []) for i in range(20)]
            run = call(admin, ADMIN + "/rehearse", op,
                       dict(digest=cfg["digest"], cases=cases))
            before=run["cases"][0]["before"]
            assert before["resolved"]==MODEL and before["model_revision"] and before["node"]
            assert len(run["cases"]) == 20 and all(
                c["before"] == c["after"] and not c["lost"] for c in run["cases"])
            assert call(data, ROUTE, token, chat(max_tokens=17), 400)["error"]["code"] == "output_limit"
            assert not a.calls and not b.calls
            for stream in (False, True):
                result = call(admin, ADMIN + "/check-model", op, dict(
                    node="a-01", model=MODEL, stream=stream, external=False),
                    headers={"If-Match": '"%d"' % cfg["revision"]})
                assert result["outcome"] == "ok", result
            stage = root / "staged" / "new"
            stage.mkdir(parents=True)
            def remove_stream(registry):
                registry["deployments"][0]["offerings"][0]["features"].clear()
            digest = bundle(stage, {"a": a}, remove_stream)
            stage.rename(stage.with_name(digest))
            changed = call(admin, ADMIN + "/rehearse", op, dict(digest=digest, cases=cases))
            assert sum(c["lost"] for c in changed["cases"]) == 10
            assert call(admin, ADMIN + "/config", op) == cfg
            task = str(uuid4())
            body = chat()
            del body["max_tokens"]
            conn, res = request(data, ROUTE, token, body, {"X-Zato-Task": task})
            res.read()
            conn.close()
            assert res.status == 200 and a.calls[-1][2]["max_tokens"] == 16
            assert not a.calls[-1][1].get("X-Zato-Task")
            receipt = "/api/v1/receipts/" + res.headers["X-Request-ID"]
            assert call(data, receipt, token)["model"] == ALIAS
            assert tool("receipt", data, file, res.headers["X-Request-ID"])["outcome"] == "ok"
            call(data, receipt, other, status=404)
            assert call(admin, CONSOLE, op)["requests"][0]["task_id"] == task
            own, response = request(data, ROUTE, owner, chat("pause", stream=True),
                                    {"X-Zato-Deployment": "a-01"})
            assert response.readline().startswith(b"data:")
            call(data, ROUTE, other, chat())
            a.release.set()
            assert b"[DONE]" in response.read()
            own.close()
            conn, res = request(data, ROUTE, token, chat("cancel", stream=True),
                                {"X-Zato-Deployment": "a-01"})
            assert res.status == 200 and res.readline().startswith(b"data:")
            assert call(data, ROUTE, other, chat(), 429)["error"]["code"] == "tenant_limit"
            call(data, ROUTE, third, chat(), 503)
            assert len(call(data, "/api/v1/catalog", third)["offers"]) == 2
            b.release.clear()
            safe, ongoing = request(data, ROUTE, owner, chat("pause", stream=True),
                                    {"X-Zato-Deployment": "b-01"})
            assert ongoing.status == 200 and ongoing.readline().startswith(b"data:")
            result = call(admin, KEYS + "/" + key["key_id"] + "/revoke", op,
                          dict(reason="test", stop_streams=True))
            assert result["streams_signalled"] == 1
            wait_until(a.cancelled.is_set)
            b.release.set()
            assert b"[DONE]" in ongoing.read()
            safe.close()
            conn.close()
            call(data, ROUTE, other, chat())
            call(data, "/api/v1/catalog", token, status=401)
            assert any(r["outcome"] == "operator_stopped"
                       for r in call(admin, CONSOLE, op)["requests"])
        def replicas(registry, routes, bindings):
            registry["deployments"][1]["provider"] = "a"
        with tempfile.TemporaryDirectory() as temp, patch.dict(
                os.environ, ZATO_SHARING_FILE=str(rules)), gateway(
                    Path(temp), {"a": a, "b": b}, extra=replicas) as (data, admin, op, _):
            token = issue(admin, op, providers=["a"])["secret"]
            nodes = set()
            for index in range(12):
                h = {"X-Zato-Conversation": str(UUID(int=index))}
                first = call(data, ROUTE, token, chat(), headers=h)["model"]
                assert first == call(data, ROUTE, token, chat(), headers=h)["model"]
                nodes.add(first)
            assert nodes == {"a-internal", "b-internal"}
            h["X-Zato-Deployment"] = "b-01"
            assert call(data, ROUTE, token, chat(), headers=h)["model"] == "b-internal"
        with tempfile.TemporaryDirectory() as temp, backend(handler=Text) as upstream, \
                patch.dict(os.environ, ZATO_SHARING_FILE=str(rules)), gateway(
                    Path(temp), {"a": upstream}, extra=text) as (data, admin, op, _):
            token = issue(admin, op, operations=["llm.responses"], providers=["a"],
                          models=["demo/respond@r1"])["secret"]
            call(data, RESPONSES, token, REPLY)
            assert upstream.calls[-1][2]["max_output_tokens"] == 16
            call(data, RESPONSES, token, dict(REPLY, max_output_tokens=17), 400)
    print("ok  catalog, rehearsal, simulation, JSON/SSE probe, receipt, two keys, owner slot, revoke, output limits")


if __name__ == "__main__":
    main()
