"""Loopback HTTP and TLS only. No provider, real prompts or model weights."""
import base64
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
import json
from pathlib import Path
import runpy
import ssl
import tempfile
import time
from unittest.mock import patch

from images import ROUTE, png
from mock_chat import App, ROOT, backend
from transport import tls

app = runpy.run_path(str(ROOT / "bundles/media/images.py"))
Handler = app["Handler"]
BODY = dict(model="image-generate", prompt="Синий квадрат")
TASK = "/v1/images/tasks/private_task-123"


class Provider(App):
    def reply(self, body, status=200):
        blob = isinstance(body, bytes)
        raw = body if blob else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "image/png" if blob else "application/json")
        self.send_header("Set-Cookie", "private-cookie")
        self.send_header("Location", "https://untrusted.invalid/private")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        srv = self.server
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        srv.calls.append((self.path, self.headers, data))
        if srv.mode == "drop":
            return
        if srv.mode == "block":
            srv.cancelled.set()
            srv.release.wait(3)
        if srv.mode == "stall":
            time.sleep(0.7)
            return
        if srv.mode in (307, 429, 503):
            return self.reply({"detail": "private-error"}, srv.mode)
        srv.statuses = iter(["queued", "processing", "finished"])
        srv.ready = False
        srv.size = data["options"]["width"]
        uid = "../private" if srv.mode == "path" else "private_task-123"
        self.reply(dict(task_uid=uid, queue_position=1, eta_sec=2), 202)

    def do_GET(self):
        srv = self.server
        srv.calls.append((self.path, self.headers, None))
        if self.path == TASK:
            status = srv.mode if srv.mode in ("failed", "other") else next(srv.statuses, "finished")
            return self.reply(dict(status=status, url="https://untrusted.invalid/private"))
        if self.path != TASK + "/result":
            return self.reply({}, 404)
        if not srv.ready:
            srv.ready = True
            return self.reply(b"", 202)
        size = 256 if srv.mode == "size" else srv.size
        data = png(f"{size}x{size}")
        if srv.mode == "crc":
            data = data[:32] + bytes([data[32] ^ 1]) + data[33:]
        self.reply(data)


def request(server, status, path=ROUTE, **options):
    conn = HTTPConnection("127.0.0.1", server.server_port, timeout=5)
    headers = {"Content-Type": "application/json", "Authorization": "Bearer client",
               "Cookie": "client-cookie", "X-Forwarded-For": "2001:db8::3"}
    try:
        body = json.dumps(BODY | options).encode() if path == ROUTE else None
        conn.request("POST" if body else "GET", path, body, headers)
        res = conn.getresponse()
        data = res.read()
        assert res.status == status, (res.status, status)
        assert not res.getheader("Location") and not res.getheader("Set-Cookie")
        assert b"private" not in data and b"client" not in data
        if status != 200:
            assert json.loads(data) == {}
        return json.loads(data)
    finally:
        conn.close()


def exercise(server, provider):
    assert request(server, 200, "/healthz")["ok"]
    request(server, 404, TASK)
    for fields in (dict(model="other"), dict(prompt=" "), dict(prompt="a" * 4001),
                   dict(size="256x256"), dict(n=True), dict(n=2), dict(response_format="url"),
                   dict(options={"width": 512})):
        request(server, 400, **fields)
    request(server, 413, prompt="x" * 65536)
    assert not provider.calls

    provider.mode = "ok"
    for fields, size in (({}, 1024), (dict(size="512x512", n=1, response_format="b64_json"), 512)):
        data = request(server, 200, **fields)
        assert set(data) == {"created", "data"} and data["created"] > 0
        row, = data["data"]
        assert set(row) == {"b64_json"}
        assert base64.b64decode(row["b64_json"], validate=True) == png(f"{size}x{size}")
        assert [p for p, _, _ in provider.calls] == [
            "/v1/images/generate", TASK, TASK, TASK, TASK+"/result", TASK, TASK+"/result"]
        assert provider.calls[0][2] == dict(prompt=BODY["prompt"], options=dict(
            width=size, height=size, num_images=1))
        for _, headers, _ in provider.calls:
            assert headers["Host"] == "local-app.invalid"
            assert headers.get_all("Authorization") == ["Bearer private-provider"]
            assert headers.get_all("X-Forwarded-For") == ["2001:db8::3"]
            assert "Cookie" not in headers
        provider.calls.clear()
    for mode in ("drop", 307, 429, 503, "failed", "other", "path", "size", "crc"):
        provider.mode = mode
        request(server, mode if mode in (429, 503) else 502)
        assert sum(data is not None for _, _, data in provider.calls) == 1
        assert all(path in ("/v1/images/generate", TASK, TASK+"/result")
                   for path, _, _ in provider.calls)
        provider.calls.clear()
    provider.mode = "block"
    with ThreadPoolExecutor(max_workers=1) as pool:
        first = pool.submit(request, server, 200)
        assert provider.cancelled.wait(2)
        try:
            request(server, 429)
            assert len(provider.calls) == 1
        finally:
            provider.release.set()
        first.result()
    provider.mode = "stall"
    with patch.dict(Handler.do_POST.__globals__, TIMEOUT=0.15):
        request(server, 504)
    provider.mode = "ok"
    with patch.dict(Handler.do_POST.__globals__, MAX_PNG=40):
        request(server, 502)


def run(root):
    token = root / "provider"
    token.write_text("private-provider\n")
    with backend(tls(root), Provider) as provider, backend(handler=Handler) as server:
        Handler.provider_token = token
        Handler.tunnel_port = provider.server_port
        # The transport fixture uses a minimal CA without authorityKeyIdentifier.
        trusted = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        trusted.load_verify_locations(cafile=str(root / "ca.pem"))
        assert trusted.check_hostname and trusted.verify_mode == ssl.CERT_REQUIRED
        with patch.dict(Handler.do_POST.__globals__, TLS=trusted):
            request(server, 502)  # Hostname mismatch.
        with patch.dict(Handler.do_POST.__globals__, HOST="local-app.invalid", POLL=0.005):
            request(server, 502)  # Untrusted test CA.
            with patch.dict(Handler.do_POST.__globals__, TLS=trusted):
                exercise(server, provider)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        run(Path(temp))
    print("PASS image translator, TLS, single submission, bounded polling, PNG and privacy")
