"""Private pilot with disposable credentials, no live inference."""
import json
import os
import tempfile
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from core import (ADMIN, ALIAS, CONSOLE, KEYS, MODEL, PLAN, POLICY, PREVIEW,
                  ROUTE, backend, call, chat, gateway, issue, request, wait_until)
from text import REPLY, RESPONSES, Text, text


def main():
    with tempfile.TemporaryDirectory() as work, backend() as a, backend() as b:
        root = Path(work)
        rules = root / "sharing.json"
        rules.write_text(json.dumps({
            "tenants": {"test": {"parallel": 1, "output": 16}},
            "reserve_for": {"shared": "owner"}, "affinity": True}))
        def extra(registry, routes, bindings):
            registry["capacity_groups"]["shared"] = 2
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
            plan = dict(PLAN, key_id=key["key_id"])
            sim = call(admin, PREVIEW, op, dict(plan, offline="a-01"))
            assert sim["selected"] == "a.chat" and sim["simulation"]["selected"] == "b.chat"
            sim = call(admin, PREVIEW, op, dict(plan, busy_group="shared"))
            assert not sim["simulation"]["selected"]
            cfg = call(admin, ADMIN + "/config", op)
            cases = [dict(plan, parameters={"max_tokens": 1+i%16},
                          features=["sse"] if i%2 else []) for i in range(20)]
            run = call(admin, ADMIN + "/rehearse", op,
                       dict(digest=cfg["digest"], cases=cases))
            assert len(run["cases"]) == 20 and all(
                c["before"] == c["after"] and not c["lost"] for c in run["cases"])
            assert call(data, ROUTE, token, chat(max_tokens=17), 400)["error"]["code"] == "output_limit"
            assert not a.calls and not b.calls
            for stream in (False, True):
                result = call(admin, ADMIN + "/check-model", op, dict(
                    node="a-01", model=MODEL, stream=stream, external=False),
                    headers={"If-Match": '"%d"' % cfg["revision"]})
                assert result["outcome"] == "ok", result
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
            call(data, receipt, other, status=404)
            assert call(admin, CONSOLE, op)["requests"][0]["task_id"] == task
            conn, res = request(data, ROUTE, token, chat("cancel", stream=True))
            assert res.status == 200 and res.readline().startswith(b"data:")
            assert call(data, ROUTE, other, chat(), 429)["error"]["code"] == "tenant_limit"
            call(data, ROUTE, third, chat(), 503)
            call(data, ROUTE, owner, chat())
            result = call(admin, KEYS + "/" + key["key_id"] + "/revoke", op,
                          dict(reason="test", stop_streams=True))
            assert result["streams_signalled"] == 1
            wait_until(a.cancelled.is_set)
            conn.close()
            call(data, ROUTE, other, chat())
            call(data, "/api/v1/catalog", token, status=401)
            assert any(r["outcome"] == "operator_stopped"
                       for r in call(admin, CONSOLE, op)["requests"])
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
