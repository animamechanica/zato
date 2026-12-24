"""Run local HTTP acceptance."""
import contextlib
import http.client
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
KEY = secrets.token_hex(32)
CHAT = {"model": "chat/default", "max_tokens": 16,
        "messages": [{"role": "user", "content": "synthetic-pilot-marker"}]}


@contextlib.contextmanager
def mock(adapter=False):
    calls = []

    class App(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            calls.append((self.path, self.headers, data))
            prompt = data["messages"][0]["content"]
            if prompt == "drop":
                self.close_connection = True
                return
            if prompt == "busy":
                self.send_response(429)
                self.send_header("Retry-After", "7")
                self.end_headers()
                self.wfile.write(b"sensitive")
                return
            if prompt == "redirect":
                self.send_response(307)
                self.send_header("Location", "/elsewhere")
                self.end_headers()
                return
            if adapter:
                # Translate to the mock engine's text-only input and back.
                reply = {"text": "adapted " + prompt.upper()}
                content = reply["text"]
            else:
                content = "direct"
            result = {"id": "test", "object": "chat.completion", "created": 1,
                      "model": data["model"], "choices": [{"index": 0,
                      "message": {"role": "assistant", "content": content},
                      "finish_reason": "stop"}]}
            result["error"] = None
            if prompt == "wrong":
                result["model"] = "unexpected"
            if prompt == "error":
                result["error"] = {"message": "sensitive"}
            if not adapter:
                result["usage"] = {"prompt_tokens": 2, "completion_tokens": 1}
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps(result).encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), App) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"127.0.0.1:{server.server_port}", calls
        finally:
            server.shutdown()
            thread.join()


def target(name, addr, upstream):
    return {"provider": name, "deployment": name + "-01", "address": addr,
            "upstream_model": upstream, "max_tokens": 32, "processing_chain_private": True}


@contextlib.contextmanager
def gateway(targets):
    policy = json.loads((ROOT / "docs/ZATO/examples/api/key-policy.json").read_text())
    snapshot = {"alias": CHAT["model"], "model": policy["models"][0],
                "policy": policy, "targets": targets}
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "snapshot.json"
        path.write_text(json.dumps(snapshot))
        args = [ROOT / "target/debug/zato", "pilot", path]
        with subprocess.Popen(args, env=dict(os.environ, ZATO_PILOT_KEY=KEY, ZATO_STDERR_LOGS="1"),
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True) as proc:
            try:
                base = proc.stdout.readline().strip()
                assert base.startswith("http://127.0.0.1:"), proc.stderr.read()
                events = []
                yield base.removeprefix("http://"), events
            finally:
                proc.terminate()
                _, logs = proc.communicate(timeout=5)
                assert KEY not in logs and "synthetic-pilot-marker" not in logs
                events.extend(json.loads(line) for line in logs.splitlines())


def request(host, payload=None, status=200, **headers):
    with contextlib.closing(http.client.HTTPConnection(host, timeout=35)) as c:
        h = {"Authorization": "Bearer " + KEY, "Content-Type": "application/json"}
        h.update(headers)
        if payload is None:
            c.request("GET", "/v1/models", headers=h)
        else:
            c.request("POST", "/v1/chat/completions", json.dumps(payload), h)
        res = c.getresponse()
        data = json.loads(res.read())
        assert res.status == status, (res.status, data.get("error"))
        assert res.getheader("X-Request-ID")
        return data


def local():
    with mock() as (a, first), mock(True) as (b, second):
        targets = [target("home", a, "local-chat"), target("private-lab", b, "adapter")]
        with gateway(targets) as (host, events):
            assert request(host)["data"][0]["id"] == CHAT["model"]
            request(host, CHAT, 401, Authorization="Bearer invalid")
            request(host, CHAT | {"model": "hidden"}, 404)
            request(host, CHAT | {"stream": True}, 400)
            request(host, CHAT | {"unsupported": 1}, 400)
            request(host, CHAT | {"max_tokens": 33}, 400)
            request(host, CHAT | {"provider": {"allow_fallbacks": True}}, 400)
            request(host, CHAT, 503, **{"X-Zato-Deployment": "missing"})
            request(host, CHAT | {"provider": {"only": ["home"]}}, 400,
                    **{"X-Zato-Provider": "private-lab"})
            request(host, CHAT | {"messages": [{"role":"user","content":"x"*65536}]},413)
            assert not first and not second
            assert request(host, CHAT)["model"] == "local-chat"
            reply = request(host, CHAT | {"provider": {"order": ["private-lab"]}})
            assert reply["choices"][0]["message"]["content"].startswith("adapted ")
            assert len(first) == len(second) == 1
            for path, headers, body in first + second:
                assert path == "/v1/chat/completions"
                assert headers.get_all("X-Forwarded-For") == ["127.0.0.1"]
                assert not headers.get("Authorization") and "provider" not in body
            for text in ("drop", "redirect", "wrong", "error"):
                request(host, CHAT | {"messages": [{"role":"user","content":text}]},502)
            error = request(host, CHAT | {"messages": [{"role":"user","content":"busy"}]},429)
            assert error["error"]["code"] == "provider_rate_limited"
            assert len(first) == 6 and len(second) == 1
        assert len(events) == 7 and len({e["request_id"] for e in events}) == 7
        assert events[0]["usage_complete"] and not events[1]["usage_complete"]
        assert events[1]["usage"]["prompt_tokens"] is None
        print("PASS: direct + adapter, 9 pre-dispatch rejections, no replay, safe logs")


if __name__ == "__main__":
    local()
