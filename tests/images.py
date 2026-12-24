"""Synchronous Images contract. No models or external image sources."""
import base64
import json
from pathlib import Path
import struct
import tempfile
import zlib

from core import CONSOLE, MARKER, MODELS, call, gateway, issue
from media import add
from mock_chat import App, backend

ROUTE = "/v1/images/generations"
OP = "image.generate"
MODEL = "demo/image@r1"
BODY = dict(model="image", prompt=MARKER)


def png(size):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))
    w, h = map(int, size.split("x"))
    header = struct.pack(">IIBBBBB", w, h, 8, 0, 0, 0, 0)
    pixels = (b"\x00" + b"\x7f" * w) * h  # Filter 0 followed by grayscale samples.
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) +
            chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def images(registry, routes, bindings):
    add(registry, routes, bindings, "image", OP, "openai.images.v1", ROUTE,
        "json", "json", ["prompt", "size", "n", "response_format"], ["base64"])
    registry["deployments"][0]["offerings"][-1]["limits"]["max_input_bytes"] = 8388608


class Images(App):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body, self.headers))
        mode = self.server.mode
        image = png("512x512" if mode == "width" else body.get("size", "256x256"))
        if mode == "truncated":
            image = image[:33]  # Signature and IHDR, no image payload.
        if mode == "format":
            image = b"not a PNG"
        item = {"b64_json": base64.b64encode(image).decode()}
        if mode == "url":
            item = {"url": "http://127.0.0.1/sensitive"}
        if mode == "encoding":
            item = {"b64_json": "!bad!"}
        result = dict(created=123456, data=[item] * body.get("n", 1))
        if mode == "count":
            result["data"].append(item)
        if mode == "job":
            result = {"id": "sensitive-job", "status": "queued"}
        self.send_response(202 if mode == "job" else 200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Set-Cookie", "sensitive")
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


def exercise(data, admin, op, log, app):
    key = issue(admin, op, operations=[OP], models=[MODEL], providers=["a"])["secret"]
    assert {m["id"] for m in call(data, MODELS, key)["data"]} == {MODEL, "image"}
    call(data, ROUTE, op, BODY, 401)
    call(data, ROUTE, issue(admin, op, providers=["a"])["secret"], BODY, 403)
    for fields in (dict(prompt=""), dict(size="128x128"), dict(size="auto"),
                   dict(n=0), dict(n=5), dict(n=1.5), dict(n=None),
                   dict(response_format="url"), dict(response_format=None),
                   dict(url="http://127.0.0.1/sensitive"), dict(file="file:///tmp/private"),
                   dict(image="data:image/png;base64,abc"), dict(workflow={"nodes": []})):
        call(data, ROUTE, key, dict(BODY, **fields), 400)
    assert not app.calls
    app.mode = ""
    for fields in ({}, dict(size="256x256", n=4, response_format="b64_json"),
                   dict(size="512x512"), dict(size="1024x1024"),
                   dict(size="1024x1536"), dict(size="1536x1024")):
        answer = call(data, ROUTE, key, dict(BODY, **fields))
        path, sent, h = app.calls[-1]
        assert path == "/engine/image" and sent["model"] == "image-internal"
        assert sent["prompt"] == MARKER and sent["response_format"] == "b64_json"
        assert all(sent[k] == v for k, v in fields.items())
        assert not h.get("Authorization") and not h.get("Cookie")
        assert h.get_all("X-Forwarded-For") == ["127.0.0.1"]
        expected = png(sent.get("size", "256x256"))
        assert answer["created"] == 123456 and len(answer["data"]) == fields.get("n", 1)
        assert all(set(row) == {"b64_json"} and
                   base64.b64decode(row["b64_json"], validate=True) == expected
                   for row in answer["data"])
    for app.mode in ("job", "url", "encoding", "format", "width", "count", "truncated"):
        before = len(app.calls)
        call(data, ROUTE, key, dict(BODY, size="256x256"), 502)
        assert len(app.calls) == before + 1
        app.mode = ""
        call(data, ROUTE, key, BODY)
    visible = log.read_text() + json.dumps(call(admin, CONSOLE, op)["requests"])
    assert not any(value in visible for value in (key, op, MARKER, "iVBORw0KGgo", "sensitive"))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=Images) as app:
        with gateway(Path(temp), {"a": app}, extra=images) as args:
            exercise(*args, app)
    print("PASS Images, sync-only, PNG shape, count, input validation, privacy")
