"""Run the console against a disposable, loopback-only Chat test stand."""

from collections import deque
from contextlib import ExitStack
from http.client import HTTPException
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
import threading
import time

from core import PLAN, PREVIEW, call, chat, gateway, issue, request
from mock_chat import ALIAS, MODEL, ROOT, ROUTE, backend

PROVIDERS = ("direct", "lab", "spare")


def result(path, offset, request_id):
    """Match the completed request. Never expose the raw log or any key ID."""
    until = time.monotonic() + 1
    while time.monotonic() < until:
        with path.open("rb") as events:
            events.seek(offset)
            for line in events:
                if not line.endswith(b"\n") or not line.startswith(b"{"):
                    continue
                event = json.loads(line)
                if event["request_id"] != request_id or event["event"] != "request_finished":
                    continue
                usage = event["usage"]
                total = None
                if usage["complete"]:
                    total = usage["prompt_tokens"] + usage["completion_tokens"]
                return {"id": request_id, "at": event["timestamp_ms"],
                        "ms": event["duration_ms"], "code": event["http_status"],
                        "node": event.get("deployment"), "tokens": total}
        time.sleep(0.01)
    raise TimeoutError("no matching completion")


def handler(data, admin, op, path):
    keys = [issue(admin, op, providers=list(PROVIDERS)),
            issue(admin, op, providers=["lab"])]
    history = deque(maxlen=30)
    lock = threading.Lock()
    html = (ROOT / "examples/console.html").read_bytes().replace(
        b'<html lang="ru"', b'<html data-local lang="ru"', 1)

    class Console(BaseHTTPRequestHandler):
        timeout = 8

        def log_message(self, *args):
            pass

        def send(self, body, content_type, status=200):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Frame-Options", "DENY")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.end_headers()
            self.wfile.write(body)

        def allowed_host(self):
            return self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}"

        def do_GET(self):
            if self.path != "/" or not self.allowed_host():
                return self.send(b"", "text/plain", 404)
            self.send(html, "text/html; charset=utf-8")

        def do_POST(self):
            if (not self.allowed_host() or self.path not in ("/preview", "/run")
                    or self.headers.get("Origin") != "http://" + self.headers["Host"]
                    or self.headers.get("Content-Type") != "application/json"):
                return self.send(b"", "text/plain", 403)
            try:
                n = int(self.headers.get("Content-Length", "0"))
                if not 0 < n <= 256:
                    raise ValueError
                args = json.loads(self.rfile.read(n))
                if (not isinstance(args, dict) or set(args) != {"model", "restricted"}
                        or args["model"] not in (MODEL, ALIAS)
                        or type(args["restricted"]) is not bool):
                    raise ValueError
            except ValueError:
                return self.send(b"", "text/plain", 400)
            try:
                with lock:
                    response = self.query(keys[args["restricted"]], args["model"])
            except (AssertionError, HTTPException, OSError, ValueError):
                return self.send(b"", "text/plain", 502)
            self.send(json.dumps(response).encode(), "application/json")

        def query(self, key, model):
            # Only the test stand supplies the prompt and the two upstream URLs.
            body = chat("Local test", model=model)
            query = dict(PLAN, model=model, key_id=key["key_id"],
                         input_bytes=len(json.dumps(body)),
                         parameters={"messages": None, "max_tokens": 16})
            plan = call(admin, PREVIEW, op, query)
            if self.path == "/run":
                offset = path.stat().st_size
                conn, response = request(data, ROUTE, key["secret"], body)
                try:
                    response.read()
                    row = result(path, offset, response.headers["X-Request-ID"])
                    history.appendleft(dict(row, model=model))
                finally:
                    conn.close()
            return dict(plan, history=list(history))

    return Console


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        servers = {p: stack.enter_context(backend()) for p in PROVIDERS}
        state = stack.enter_context(gateway(root, servers))
        http = stack.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), handler(*state)))
        print(f"http://127.0.0.1:{http.server_port}/", flush=True)
        try:
            http.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
