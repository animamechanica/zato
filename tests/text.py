"""Local-only HTTP text contracts, including history across process restarts."""
import base64
import http.client
import json
import os
from pathlib import Path
import secrets
import struct
import subprocess
import tempfile
import time

from activation import CONFIG, change, serve
from core import (CONSOLE, MARKER, MODELS, PREVIEW, call, gateway, issue,
                  request)
from media import add
from mock_chat import App, BIN, backend, bundle

EMBED = "/v1/embeddings"
RESPONSES = "/v1/responses"
FINGERPRINT = "sha256:" + "a" * 64
HEADER = "X-Zato-Output-Fingerprint"
VECTOR = dict(model="embed", input=MARKER)
REPLY = dict(model="respond", input=MARKER)


def text(registry, routes, bindings):
    add(registry, routes, bindings, "respond", "llm.responses",
        "openai.responses.stateless.v1", RESPONSES, "json", "json-or-sse",
        ["input", "instructions", "store", "stream", "max_output_tokens"], ["sse"])
    add(registry, routes, bindings, "embed", "text.embed", "openai.embeddings.v1",
        EMBED, "json", "json", ["input", "encoding_format", "dimensions"],
        ["float", "base64"])
    registry["models"][-1].update(output_fingerprint=FINGERPRINT)
    for node in registry["deployments"]:
        node["offerings"][-2]["domains"] = {"max_output_tokens": {"min": 1, "max": 512}}
        node["offerings"][-1].update(output_fingerprint=FINGERPRINT,
            domains=dict(dimensions=dict(min=2, max=2), encoding_format=["float", "base64"]))


class Text(App):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, self.headers, body))
        if body.get("input") == "cold-start":
            time.sleep(34)
        self.send_response(200)
        value = body["input"]
        answer = dict(model=body["model"])
        if self.path == "/engine/embed":
            count = len(value) if isinstance(value, list) else 1
            v = [0.25, -0.5]
            if body.get("encoding_format") == "base64":
                v = base64.b64encode(struct.pack("<ff", *v)).decode()
            entry = dict(object="embedding", index=0, embedding=v)
            rows = [dict(entry, index=i) for i in range(count)]
            if value == "index":
                rows[0]["index"] = 1
            if value == "width":
                rows[0]["embedding"] = [0]
            if value == "wrong":
                answer.update(model="other")
            if value == "missing":
                rows.clear()
            if value == "nan":
                rows[0]["embedding"] = base64.b64encode(struct.pack("<ff", 1, float("nan"))).decode()
            if value == "fp":
                answer.update(output_fingerprint="other")
            answer.update(object="list", data=rows, usage=dict(prompt_tokens=5, total_tokens=5))
        else:
            assert self.path == "/engine/respond" and body["store"] is False
            msg = dict(type="message", role="assistant", content=[dict(type="output_text", text="ok")])
            usage = dict(input_tokens=6, output_tokens=4, total_tokens=10,
                         input_tokens_details=dict(cached_tokens=2),
                         output_tokens_details=dict(reasoning_tokens=1))
            answer.update(object="response", id="resp_1", status="completed", output=[msg],
                          store=value == "stored", usage=usage)
            if value == "wrong":
                answer.update(model="other")
            if value == "empty":
                answer.update(output=[])
            if value == "limit":
                answer.update(status="incomplete", output=[], incomplete_details={"reason": "max_output_tokens"})
            if body.get("stream"):
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                event = dict(type="response."+answer["status"], response=answer)
                if value in ("failed", "incomplete"):
                    event["type"] = "response." + value
                if value != "lost":
                    self.wfile.write(b"data: " + json.dumps(event).encode() + b"\r\n\r\n")
                if value != "bare":
                    self.wfile.write(b"data: [DONE]\n\n")
                return
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(answer).encode())


def exercise(root, app):
    with gateway(root, {"a": app}, extra=text) as (data, admin, op, log):
        grant = issue(admin, op, models=["demo/embed@r1", "demo/respond@r1"],
                      operations=["text.embed", "llm.responses"], providers=["a"])
        token = grant["secret"]
        catalog = {m["id"]: m for m in call(data, MODELS, token)["data"]}
        assert catalog["embed"]["output_fingerprint"] == FINGERPRINT
        plan = dict(key_id=grant["key_id"], model="embed", operation="text.embed",
                    profile="openai.embeddings.v1", parameters={"dimensions": 2},
                    features=["float"], input_bytes=64)
        call(admin, PREVIEW, op, dict(plan, fingerprint="wrong"), 400)
        assert call(admin, PREVIEW, op, dict(plan, fingerprint=FINGERPRINT))["selected"] == "a.embed"
        for changes in (dict(previous_response_id="resp_1"), dict(previous_response_id=None),
                        dict(conversation="old"), dict(store=True), dict(background=True)):
            error = call(data, RESPONSES, token, dict(REPLY, **changes), 400)
            assert error["error"]["code"] == "stateless_only"
        for changes in (dict(store=None), dict(input=[]), dict(input=[{"type": "item_reference"}]),
                        dict(input=[dict(role="user", content=[{"type": "input_file"}])]),
                        dict(tools=[]), dict(max_output_tokens=1.5)):
            call(data, RESPONSES, token, dict(REPLY, **changes), 400)
        for changes in (dict(input=[]), dict(input=[1]), dict(input=[""]*2),
                        dict(input=["a"]*33), dict(dimensions=1), dict(encoding_format="f16"),
                        dict(dimensions=None), dict(stream=True)):
            call(data, EMBED, token, dict(VECTOR, **changes), 400)
        call(data, EMBED, token, VECTOR, 400, {HEADER: "different"})
        call(data, RESPONSES, token, REPLY, 400, {HEADER: FINGERPRINT})
        assert not app.calls
        c, r = request(data, EMBED, token, dict(VECTOR, input=["a", "b"], dimensions=2,
                         provider={"only": ["a"]}), {HEADER: FINGERPRINT})
        assert r.status == 200 and r.headers[HEADER] == FINGERPRINT
        assert [row["index"] for row in json.loads(r.read())["data"]] == [0, 1]
        c.close()
        _, h, args = app.calls[-1]
        assert args == dict(model="embed-internal", input=["a", "b"], dimensions=2)
        assert h.get_all("X-Forwarded-For") == ["127.0.0.1"]
        assert not h.get("Authorization") and not h.get(HEADER)
        last = lambda: call(admin, CONSOLE, op)["requests"][0]
        u = last()["usage"]
        assert u["complete"] and u["prompt_tokens"] == 5 and u["completion_tokens"] is None
        call(data, EMBED, token, dict(VECTOR, encoding_format="base64"))
        for bad in ("width", "index", "wrong", "missing", "fp"):
            call(data, EMBED, token, dict(VECTOR, input=bad), 502)
            # Each malformed case is independent of the circuit-breaker suite.
            call(data, EMBED, token, VECTOR)
        call(data, EMBED, token, dict(VECTOR, input="nan", encoding_format="base64"), 502)
        call(data, RESPONSES, token, REPLY)
        assert app.calls[-1][1].get_all("X-Forwarded-For") == ["127.0.0.1"]
        assert app.calls[-1][2] == dict(model="respond-internal", input=MARKER, store=False)
        call(data, RESPONSES, token, dict(REPLY, input=[dict(role="user", content=MARKER)],
             instructions="ok", store=False, max_output_tokens=32))
        for value in (None, 0, -1, 513, 2**33):
            call(data, RESPONSES, token, dict(REPLY, max_output_tokens=value))
            assert app.calls[-1][2]["max_output_tokens"] == value
            if value in (None, 0, -1):
                assert last()["output_limit_exceeded"] is None
        limited = call(data, RESPONSES, token, dict(REPLY, input="limit"))
        assert limited["status"] == "incomplete" and last()["outcome"] == "incomplete"
        c, r = request(data, RESPONSES, token, dict(REPLY, input="limit", stream=True))
        assert b"response.incomplete" in r.read()
        c.close()
        assert last()["outcome"] == "incomplete" and last()["usage"]["complete"]
        for bad in ("stored", "wrong", "empty"):
            call(data, RESPONSES, token, dict(REPLY, input=bad), 502)
            call(data, RESPONSES, token, REPLY)
        for value in ("bare", "lost", "ok", "failed", "ok", "incomplete", "ok", "wrong", "ok", "stored"):
            c, r = request(data, RESPONSES, token, dict(REPLY, input=value, stream=True))
            valid = value in ("ok", "bare")
            try:
                assert b"response.completed" in r.read() and valid
            except http.client.IncompleteRead:
                assert not valid
            finally:
                c.close()
            assert last()["outcome"] == ("ok" if valid else "incomplete")
            if valid:
                u = last()["usage"]
                assert u["complete"] and u["input_uncached"] == 4 and u["output_text"] == 3
        assert all(secret not in log.read_text() for secret in (token, op, MARKER, FINGERPRINT))
    print("PASS text, scope, stateless, batch, encoding, usage, invalid vectors, SSE terminal")


def revisions(root, app):
    def stage(configure=None, extra=text):
        next_dir = root / "staged/next"
        next_dir.mkdir(parents=True)
        digest = bundle(next_dir, {"a": app}, configure, extra=extra)
        next_dir.rename(next_dir.with_name(digest))
        return {"digest": digest}

    def replace(r, new_id=False, new_alias=False, width=2):
        m, offer = r["models"][-1], r["deployments"][0]["offerings"][-1]
        if width == 2:
            m["output_fingerprint"] = offer["output_fingerprint"] = "new-space"
        offer["domains"]["dimensions"] = dict(min=width, max=width)
        if new_id:
            m["id"] = offer["model"] = "demo/embed@r2"
            del r["aliases"]["embed"]
            r["aliases"]["embed2" if new_alias else "embed"] = m["id"]

    base = bundle(root, {"a": app}, extra=text)
    removed = stage(extra=None)
    conflicts = [stage(replace), stage(lambda r: replace(r, True)),
                 stage(lambda r: replace(r, width=3))]
    migration = stage(lambda r: replace(r, True, True))
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, _):
        rev = call(admin, CONFIG, op)["revision"]
        rev = change(admin, op, rev, CONFIG+"/activate", removed)["revision"]
    with serve(root, db, env) as (admin, _):
        for bad in conflicts:
            preview = call(admin, CONFIG+"/validate", op, bad)
            assert not preview["valid"] and preview["errors"] == ["embedding_space_conflict"]
            change(admin, op, rev, CONFIG+"/activate", bad, 409)
            assert call(admin, CONFIG, op)["revision"] == rev
        rev = change(admin, op, rev, CONFIG+"/activate", migration)["revision"]
        change(admin, op, rev, CONFIG+"/activate", {"digest": base})
    print("PASS immutable space across removal, restart, new version and rollback")


def fixed_width(root, app):
    def fixed(registry, routes, bindings):
        text(registry, routes, bindings)
        registry["deployments"][0]["offerings"][-1]["features"].append("fixed_dimensions")

    with gateway(root, {"a": app}, extra=fixed) as (data, admin, op, _):
        key = issue(admin, op, models=["demo/embed@r1"], operations=["text.embed"],
                    providers=["a"])["secret"]
        call(data, EMBED, key, dict(VECTOR, dimensions=3), 400)
        assert not app.calls
        call(data, EMBED, key, dict(VECTOR, dimensions=2))
        assert app.calls[-1][2] == dict(model="embed-internal", input=MARKER)
        call(data, EMBED, key, dict(VECTOR, input="width", dimensions=2), 502)
    print("PASS fixed-width adapter checks both request and response")


def cold_start():
    with backend(handler=Text) as app, tempfile.TemporaryDirectory() as temp:
        with gateway(Path(temp), {"a": app}, extra=text) as (data, admin, op, _):
            key = issue(admin, op, operations=["text.embed"], models=["demo/embed@r1"],
                        providers=["a"])["secret"]
            c, r = request(data, EMBED, key, dict(VECTOR, input="cold-start"), timeout=65)
            try:
                assert r.status == 200 and len(json.load(r)["data"][0]["embedding"]) == 2
                assert len(app.calls) == 1
            finally:
                c.close()
    print("PASS 34 s cold embedding, single dispatch")


if __name__ == "__main__":
    if os.environ.get("ZATO_TEST_COLD") == "1":
        cold_start()
    with backend(handler=Text) as server, tempfile.TemporaryDirectory() as temp:
        fixed_width(Path(temp), server)
    with backend(handler=Text) as server, tempfile.TemporaryDirectory() as temp:
        exercise(Path(temp), server)
    with backend(handler=Text) as server, tempfile.TemporaryDirectory() as temp:
        revisions(Path(temp), server)
