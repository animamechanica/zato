"""Model inventory, scoped auto-revision, unhealthy catalogs and rollback."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time

from activation import CONFIG, change, serve
from core import ADMIN, MODELS, call, chat, issue, wait_until
from text import Text, text, EMBED
from mock_chat import App, BIN, ROUTE, backend, bundle

DISC = ADMIN + "/discovery"
OLD = "demo-sha256-" + "a" * 64
NEW = "demo-sha256-" + "b" * 64


class Catalog(App):
    def do_GET(self):
        if self.path != "/v1/models":
            return super().do_GET()
        self.server.scans += 1
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(self.server.catalog).encode())

    def do_POST(self):
        if self.path == "/engine/embed":
            return Text.do_POST(self)
        if self.server.wrong:
            self.rfile.read(int(self.headers["content-length"]))
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(
                b'{"model":"wrong","object":"chat.completion","choices":[{"message":{}}]}'
            )
            return
        super().do_POST()


def models(*ids):
    return {"object": "list", "data": [{"id": i} for i in ids]}


def test(root, a):
    def setup(registry):
        registry["deployments"][0]["offerings"][0]["upstream_model"] = OLD

    original = bundle(root, {"a": a}, setup)
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    a.scans = 0
    a.wrong = False
    a.catalog = models("demo", OLD, "other")
    a.catalog["data"][2]["input_modalities"] = ["audio", "text"]
    with serve(root, db, env) as (admin, data):

        def do(action, status=200, **fields):
            return call(
                admin,
                DISC,
                op,
                dict(node="a-01", action=action, **fields),
                status,
                {"If-Match": f'"{rev}"'},
            )

        wait_until(lambda: call(admin, ADMIN + "/deployments", op)[0]["state"] == "ready")
        key = issue(admin, op, providers=["a"])["secret"]
        rev = call(admin, CONFIG, op)["revision"]
        assert not a.scans
        call(admin, DISC, key, dict(node="a-01", action="scan"), 401)
        assert [r["status"] for r in do("scan")["rows"]] == ["active", "new"]
        a.wrong = True
        do("prepare", 502, id="other")
        a.wrong = False
        digest = do("prepare", id="other")["digest"]
        assert len(a.calls) == 2
        assert call(admin, CONFIG, op)["digest"] == original
        rev = change(admin, op, rev, CONFIG + "/activate", dict(digest=digest))["revision"]
        assert "other" not in [r["id"] for r in call(data, MODELS, key)["data"]]
        other = issue(admin, op, providers=["a"], models=["other"])["secret"]
        assert "input_audio" in call(data, "/api/v1/catalog", other)["offers"][0]["features"]
        wait_until(lambda: call(admin, ADMIN + "/deployments", op)[0]["state"] == "ready")
        call(data, ROUTE, other, chat(model="other"))
        a.catalog = models("demo", NEW, "other")
        result = do("scan")
        assert result["rows"][0]["next"] == NEW
        call(data, ROUTE, key, chat(), 503)
        call(data, ROUTE, other, chat(model="other"))
        a.catalog = dict(models("demo", OLD), has_more=True)
        assert do("scan")["summary"]["error"] == "catalog"
        call(data, ROUTE, key, chat(), 503)
        a.catalog = {"error": "failed"}
        assert do("scan")["summary"]["error"] == "catalog"
        call(data, ROUTE, key, chat(), 503)
        call(data, ROUTE, other, chat(model="other"))
        a.catalog = models("demo", OLD, "other")
        do("scan")
        call(data, ROUTE, key, chat())
        a.catalog = models(NEW, "demo-sha256-" + "c" * 64, "other")
        assert all(r["status"] != "changed" for r in do("scan")["rows"])
        rev = do("mode", mode="auto")["revision"]
        a.catalog = models("demo", NEW, "other")
        a.catalog["data"][1]["context_length"] = 8192
    with serve(root, db, env) as (admin, data):
        for _ in range(90):
            if call(admin, CONFIG, op)["digest"] != digest:
                break
            time.sleep(0.1)
        active = call(admin, CONFIG, op)
        assert active["digest"] != digest, do("view")
        rev = active["revision"]
        wait_until(lambda: call(admin, ADMIN + "/deployments", op)[0]["state"] == "ready")
        call(data, ROUTE, key, chat())
        assert a.calls[-1][2]["model"] == NEW
        assert call(data, "/api/v1/catalog", key)["offers"][0]["token_hints"] == {"context": 8192}
        assert do("view")["summary"]["mode"] == "auto"
        assert call(admin, ADMIN + "/console/packages", op)["previous"] == digest
        rev = change(admin, op, rev, CONFIG + "/activate", dict(digest=digest))["revision"]
        assert do("view")["summary"]["mode"] == "notify"
        rev = do("mode", mode="manual")["revision"]
        rev = change(admin, op, rev, CONFIG + "/activate", dict(digest=original))["revision"]
        assert call(admin, CONFIG, op)["digest"] == original
        assert do("view")["summary"]["mode"] == "manual"


def vectors(root, a):
    from core import gateway

    a.wrong = False
    a.scans = 0
    a.catalog = models("a-internal", "respond-internal", "embed-internal", "vector-2")
    with gateway(root, {"a": a}, extra=text) as (data, admin, op, _):
        rev = call(admin, CONFIG, op)["revision"]
        body = dict(node="a-01", action="prepare", id="vector-2", vectors=True)
        stage = call(admin, DISC, op, body, headers={"If-Match": f'"{rev}"'})
        change(admin, op, rev, CONFIG + "/activate", stage)
        wait_until(lambda: call(admin, ADMIN + "/deployments", op)[0]["state"] == "ready")
        key = issue(admin, op, providers=["a"], operations=["text.embed"], models=["vector-2"])[
            "secret"
        ]
        result = call(data, EMBED, key, dict(model="vector-2", input="sample"))
        assert len(result["data"][0]["embedding"]) == 2
        call(data, EMBED, key, dict(model="vector-2", input="sample", dimensions=3), 400)


def audio_inventory(root, a):
    from core import gateway, CONSOLE
    from media import audio

    def audio_only(registry, routes, bindings):
        registry["models"].clear()
        registry["aliases"].clear()
        registry["deployments"][0]["offerings"].clear()
        routes.clear()
        bindings.clear()
        audio(registry, routes, bindings)

    a.scans = 0
    a.catalog = models("stt-internal", "new-voice")
    with gateway(root, {"a": a}, extra=audio_only) as (_, admin, op, _):
        view = call(admin, CONSOLE, op)
        assert view["nodes"][0]["discovery"]["monitor_only"]
        headers = {"If-Match": '"%d"' % view["config"]["revision"]}
        body = dict(node="a-01", action="scan")
        result = call(admin, DISC, op, body, headers=headers)
        assert [r["status"] for r in result["rows"]] == ["active", "missing", "new"]
        assert not any(r.get("gated") or r["chat"] or r["vectors"] for r in result["rows"])
        call(admin, DISC, op, dict(body, action="mode", mode="auto"), 400, headers)


def shared_catalog(root, a):
    from core import gateway, CONSOLE
    a.scans = 0
    a.catalog = models("a-internal", "b-internal", "detector", "speakers")
    for row, cap in zip(a.catalog["data"], ["chat", "chat", "vad", "diarization"]):
        row["capabilities"] = [cap]
    with gateway(root, {"a": a, "b": a}) as (_, admin, op, _):
        headers = {"If-Match": '"%d"' % call(admin, CONSOLE, op)["config"]["revision"]}
        result = call(admin, DISC, op, dict(node="a-01", action="scan"), headers=headers)
        rows = {r["id"]: r for r in result["rows"]}
        assert rows["b-internal"]["status"] == "linked"
        assert rows["b-internal"]["linked"] == {"node": "b-01", "model": "demo/chat@r1"}
        assert result["summary"]["changes"] == 2
        assert rows["speakers"]["audio"] == "diarization"
        assert rows["detector"]["audio"] == "vad"
        assert rows["detector"]["profiles"] == ["audio.vad"]
        assert rows["speakers"]["profiles"] == ["audio.diarize"]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Catalog) as app:
        shared_catalog(Path(work), app)
    with tempfile.TemporaryDirectory() as work, backend(handler=Catalog) as app:
        audio_inventory(Path(work), app)
    with tempfile.TemporaryDirectory() as work, backend(handler=Catalog) as app:
        vectors(Path(work), app)
    with tempfile.TemporaryDirectory() as work, backend(handler=Catalog) as app:
        test(Path(work), app)
    print("PASS authenticated inventory, probes, approval, removal, auto revision and rollback")
