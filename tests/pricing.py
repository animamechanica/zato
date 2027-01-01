"""Price snapshots, discovery, late stream usage, and persisted analytics."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from activation import CONFIG, change, serve
from core import ADMIN, CONSOLE, call, chat, issue, request, wait_until
from discovery import Catalog, DISC, models
from mock_chat import BIN, ROUTE, backend, bundle

SETTINGS = ADMIN + "/deployments/a-01/settings"
PIN = {"X-Zato-Deployment": "a-01"}


def test(root, a, b):
    bundle(root, {"a": a, "b": b})
    db = root / "control.db"
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    a.scans, a.wrong = 0, False
    a.catalog = models("a-internal")
    item = a.catalog["data"][0]

    def report(group="node", **filters):
        return call(admin, ADMIN + "/analytics", op, dict(hours=1, group=group, filters=filters))

    with serve(root, db, env) as (admin, data):
        wait_until(lambda: all(n["state"] == "ready" for n in call(admin, CONSOLE, op)["nodes"]))
        key = issue(admin, op)
        token = key["secret"]
        rev = call(admin, CONFIG, op)["revision"]

        def settings():
            return call(admin, SETTINGS, op)["offerings"][0]

        def scan():
            change(admin, op, rev, DISC, dict(node="a-01", action="scan"))

        def edit(pricing, status=200):
            return change(admin, op, rev, SETTINGS, dict(reason="cost test", pricing=pricing), status)

        call(data, ROUTE, token, chat(), headers=PIN)
        item["pricing"] = {"prompt": "0.000002", "completion": "0.000005", "input_cache_read": "0.000001"}
        scan()
        assert settings()["provider_pricing"] == dict(input_per_million=2, output_per_million=5,
                                                     cache_read_per_million=1)
        for rate in ({}, {"per_request": -1}, {"input_per_million": 2}, {"audio_per_minute": 2},
                     {"unit": "free"}, {"per_request": 1e15}):
            edit({"a.chat": {"rate": rate}}, 400)
        edit({"b.chat": {"rate": {"per_request": 0}}}, 400)
        edit({}, 400)
        ref = dict(input_per_million=4, output_per_million=10)
        rates = {"a.chat": {"reference": ref}}
        change(admin, token, rev, SETTINGS, dict(pricing=rates, reason="ignored"), 401)
        rev = edit(rates)["revision"]
        change(admin, op, rev - 1, SETTINGS, dict(pricing=rates, reason="stale"), 412)
        change(admin, op, rev, SETTINGS, dict(pricing=rates, draining=True, reason="mixed"), 400)
        assert settings()["pricing"] == rates["a.chat"]
        assert call(admin, CONSOLE, op)["models"][0]["offers"][0]["pricing"] == rates["a.chat"]
        assert "pricing" not in json.dumps(call(data, "/api/v1/catalog", token))
        conn, response = request(data, ROUTE, token,
                                 chat("pause", stream=True, stream_options={"include_usage": True}), PIN)
        assert response.status == 200 and response.read(1) == b"d"
        # Editing mid-stream must not reprice or interrupt the open request.
        rates["a.chat"]["rate"] = {"per_request": 0.0001}
        rev = edit(rates)["revision"]
        a.release.set()
        assert b"[DONE]" in response.read()
        conn.close()
        call(data, ROUTE, token, chat(), headers=PIN)
        call(data, ROUTE, token, chat(), headers={"X-Zato-Deployment": "b-01"})
        call(data, ROUTE, token, chat("failed"), 503, headers=PIN)
        rev = edit({"a.chat": {}})["revision"]
        assert "pricing" not in settings()
        call(data, ROUTE, token, chat("missing"), headers=PIN)
        del item["pricing"]
        scan()
        assert "provider_pricing" not in settings()
        rev = edit({"a.chat": {"reference": ref}})["revision"]
        call(data, ROUTE, token, chat(), headers=PIN)
        wait_until(lambda: report()["total"]["requests"] == 7)
        stats = report()
        cost = stats["total"]["cost"]
        assert cost == dict(estimated_usd=0.000137, cloud_usd=0.00024, savings_usd=0.000103,
                            priced_calls=2, cloud_calls=3, savings_calls=3, reference_only_calls=1), cost
        assert sum(b.get("cost", {}).get("priced_calls", 0) for b in stats["series"]) == 2
        assert stats["groups"][0]["stats"]["cost"] == cost
        assert "cost" not in report(node="b-01")["total"]
        for field in ("key_id", "model", "resolved", "operation", "provider"):
            view = report(field, key_id=key["key_id"])
            assert view["groups"][0]["stats"]["cost"] == cost
        rows = call(admin, CONSOLE, op)["requests"]
        assert sorted(r["cost"]["source"] or "ref" for r in rows if "cost" in r) == ["catalog", "manual", "ref"]
    with serve(root, db, env) as (admin, data):
        assert report()["total"]["cost"] == cost
        assert settings()["pricing"] == {"reference": ref}


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=Catalog) as a, backend() as b:
        test(Path(temp), a, b)
    print("PASS pricing discovery, stream snapshot, overrides, reset, filters, persistence")
