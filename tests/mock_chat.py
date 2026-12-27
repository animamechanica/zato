"""Local-only backend and disposable v3 file bundle. No production reports."""

import contextlib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import socket
import struct
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug/zato"
PROFILE = "openai.chat.v1"
ALIAS = "chat/default"
MODEL = "demo/chat@r1"
ROUTE = "/v1/chat/completions"
USAGE = {
    "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14,
    "prompt_tokens_details": {"cached_tokens": 3},
    "completion_tokens_details": {"reasoning_tokens": 1},
}


class App(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.probes.append(self.path)
        self.send_response(200 if self.path == "/health" else 404)
        self.end_headers()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, self.headers, body))
        prompt = body["messages"][0]["content"]
        if prompt == "drop":
            # TCP reset after reading the complete POST.
            self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                       struct.pack("ii", 1, 0))
            self.close_connection = True
            return
        if prompt == "stall":
            time.sleep(35)
            return
        if prompt in ("redirect", "overload", "failed"):
            self.send_response({"redirect": 307, "overload": 429, "failed": 503}[prompt])
            self.send_header("Location", "/elsewhere")
            self.end_headers()
            self.wfile.write(b"sensitive-upstream-error")
            return
        result = {"id": "test", "object": "chat.completion", "created": 1,
                  "model": body["model"]}
        self.send_response(200)
        self.send_header("Set-Cookie", "should-not-escape")
        if body.get("stream"):
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.end_headers()
            try:
                self.stream(result, prompt, body)
            except (BrokenPipeError, ConnectionResetError):
                if prompt != "pause":
                    raise
                self.server.cancelled.set()
            return
        self.send_header("Content-Type", "application/json")
        if prompt == "invalid":
            self.end_headers()
            self.wfile.write(b"invalid sensitive-upstream-error")
            return
        result["choices"] = [{"index": 0, "finish_reason": "stop",
                              "message": {"role": "assistant", "content": "ok"}}]
        if prompt != "missing":
            result["usage"] = USAGE
        raw = json.dumps(result).encode()
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def stream(self, result, prompt, body):
        result["object"] = "chat.completion.chunk"

        def event(**fields):
            raw = json.dumps(dict(result, **fields), ensure_ascii=False).encode()
            return b"data: " + raw + b"\r\n\r\n"

        first = event(choices=[{"index": 0, "finish_reason": None,
                               "delta": {"role": "assistant", "content": "ёж"}}])
        n = first.index("ё".encode()) + 1
        self.wfile.write(first[:n])
        time.sleep(0.01)
        self.wfile.write(first[n:])
        if prompt == "cancel":
            try:
                for _ in range(150):
                    self.wfile.write(b": alive\n\n")
                    time.sleep(0.02)
            except OSError:
                self.server.cancelled.set()
            return
        if prompt in ("pause", "partial"):
            if not self.server.release.wait(timeout=5) or prompt == "partial":
                return
        self.wfile.write(event(choices=[{"index": 0, "delta": {},
                                         "finish_reason": "stop"}]))
        if body.get("stream_options", {}).get("include_usage"):
            usage = event(choices=[], usage=USAGE)
            for i in range(0, len(usage), 7):
                self.wfile.write(usage[i:i + 7])
        self.wfile.write(b"data: [DO")
        time.sleep(0.01)
        self.wfile.write(b"NE]\r\n\r\n")


@contextlib.contextmanager
def backend(tls=None, handler=App, *, port=0):
    with ThreadingHTTPServer(("127.0.0.1", port), handler) as server:
        if tls:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
        server.calls = []
        server.probes = []
        server.release = threading.Event()
        server.cancelled = threading.Event()
        thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.release.set()
            server.shutdown()
            thread.join()


def bundle(root, servers, configure=None, *, extra=None, app_id="test"):
    (root / "apps").mkdir()
    (root / "certificates").mkdir()
    binding = {"profile": PROFILE, "method": "POST", "request": "json",
               "response": "json-or-sse"}
    app = {"api_version": "zato.app/v1alpha1", "kind": "AppManifest",
           "id": app_id, "version": "test-only",
           "management": {"mode": "external", "health_path": "/health"},
           "operations": [dict(binding, id="llm.chat", path="/engine/chat")]}
    routes = {"api_version": "zato.routes/v1alpha1", "routes": [
        dict(binding, operation="llm.chat", path=ROUTE, model_selector="json.model")]}
    registry = {
        "api_version": "zato.registry/v1alpha1", "fixture_only": False,
        "providers": [], "capacity_groups": {"shared": 1},
        "models": [{"id": MODEL, "revision": "test-r1",
                    "operations": ["llm.chat"], "output_fingerprint": None}],
        "aliases": {ALIAS: MODEL}, "deployments": [],
    }
    for name, server in servers.items():
        registry["providers"].append({
            "id": name, "label": name, "data_policy": "private",
            "processing_chain_private": True,
        })
        offer = {
            "id": name + ".chat", "model": MODEL, "operation": "llm.chat",
            "domains": {"max_tokens": {"min": 1, "max": 32}},
            "profile": PROFILE, "upstream_model": name + "-internal",
            "parameters": ["messages", "stream", "stream_options", "max_tokens",
                           "temperature"],
            "features": ["sse"], "output_fingerprint": None,
            "limits": {"max_input_bytes": 4096, "max_inflight": 2}, "approved": True,
        }
        registry["deployments"].append({
            "id": name + "-01", "provider": name, "app": app_id,
            "base_url": f"http://127.0.0.1:{server.server_port}",
            "auth": {"mode": "none", "ref": None}, "enabled": True,
            "capacity_group": "shared", "offerings": [offer],
        })
    if extra:
        extra(registry, routes["routes"], app["operations"])
        app["management"]["health_path"] = getattr(extra, "health_path", "/health")
    if configure:
        configure(registry)
    for name, doc in [("registry", registry), ("routes", routes), (f"apps/{app_id}.app", app)]:
        (root / (name + ".yaml")).write_text(json.dumps(doc))
    digest = json.loads(subprocess.check_output([BIN, "validate", root]))["digest"]
    for offer in (o for d in registry["deployments"] for o in d["offerings"]):
        revision = next(m["revision"] for m in registry["models"] if m["id"] == offer["model"])
        report = {"offering": offer["id"], "model_revision": revision,
                  "profile": offer["profile"], "runtime": "mock", "sdk": "mock",
                  "suite": "synthetic-only", "checked_at": "2026-09-26T12:00:00Z",
                  "environment": "local-test", "contract_sha256": digest,
                  "tests_passed": True}
        (root / "certificates" / (offer["id"] + ".json")).write_text(json.dumps(report))
    return digest
