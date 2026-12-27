"""Run the actual admin UI against a disposable loopback test gateway."""

import argparse
from contextlib import ExitStack
from http.client import HTTPException
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile

from core import ADMIN, PLAN, PREVIEW, call, chat, connect, gateway, issue, request
from mock_chat import ALIAS, MODEL, ROUTE, backend

PROVIDERS = ("direct", "lab", "spare")
SNAPSHOT = ADMIN + "/console"


def handler(data, admin, op):
    # The browser can select either test grant, but receives no credentials.
    keys = {"all": issue(admin, op, providers=list(PROVIDERS)),
            "lab": issue(admin, op, providers=["lab"])}
    names = {key["key_id"]: name for name, key in keys.items()}

    class Console(BaseHTTPRequestHandler):
        timeout = 8

        def log_message(self, *args):
            pass

        def send(self, body, content_type="application/json", status=200):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Frame-Options", "DENY")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Security-Policy", "default-src 'self'; "
                             "frame-ancestors 'none'; object-src 'none'; "
                             "base-uri 'none'; form-action 'none'")
            self.end_headers()
            self.wfile.write(body)

        def allowed_host(self):
            return self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}"

        def do_GET(self):
            if not self.allowed_host():
                return self.send(b"", status=403)
            try:
                if (self.path.partition("?")[0] in ("/", "/console.css", "/console.js", "/map.js", "/i18n.js", "/forms.js", "/app-forms.js", "/analytics.js", "/ui")
                        or self.path.startswith("/ui/")):
                    conn = connect(admin)
                    try:
                        conn.request("GET", self.path)
                        response = conn.getresponse()
                        return self.send(response.read(), response.headers["Content-Type"],
                                         response.status)
                    finally:
                        conn.close()
                if self.path != SNAPSHOT or self.headers.get("X-Zato-Console") != "1":
                    return self.send(b"", status=404)
                state = call(admin, SNAPSHOT, op)
                state["stand"] = True
                state.pop("logging", None)
                for item in state["requests"]:
                    item["key_id"] = names.get(item["key_id"])
                for item in state["keys"]:
                    item["id"] = names[item["id"]]
                state["keys"].sort(key=lambda key: key["id"])
                self.send(json.dumps(state).encode())
            except (AssertionError, HTTPException, OSError, ValueError, KeyError):
                self.send(b"", status=502)

        def do_POST(self):
            if (not self.allowed_host() or self.path not in (PREVIEW, "/run")
                    or self.headers.get("Origin") != "http://" + self.headers["Host"]
                    or self.headers.get("Content-Type") != "application/json"):
                return self.send(b"", status=403)
            try:
                n = int(self.headers.get("Content-Length", "0"))
                if not 0 < n <= 1024:
                    raise ValueError
                args = json.loads(self.rfile.read(n))
                if (not isinstance(args, dict) or set(args) != set(PLAN) | {"key_id"}
                        or args["model"] not in (MODEL, ALIAS)
                        or args["key_id"] not in tuple(keys)
                        or args["operation"] != PLAN["operation"]
                        or args["profile"] != PLAN["profile"] or args["features"] != []
                        or not isinstance(args["parameters"], dict)):
                    raise ValueError
                limit = args["parameters"].get("max_tokens")
                if args["parameters"] != {"messages": None} and (
                        type(limit) is not int or args["parameters"] != {"messages": None, "max_tokens": limit}):
                    raise ValueError
            except (ValueError, KeyError):
                return self.send(b"", status=400)
            key = keys[args["key_id"]]
            body = chat("Local test", model=args["model"], max_tokens=limit)
            if limit is None:
                del body["max_tokens"]
            try:
                if self.path == PREVIEW:
                    query = dict(args, key_id=key["key_id"], input_bytes=len(json.dumps(body)))
                    result = call(admin, PREVIEW, op, query)
                else:
                    conn, response = request(data, ROUTE, key["secret"], body)
                    try:
                        response.read()
                        result = {"id": response.headers["X-Request-ID"], "code": response.status}
                    finally:
                        conn.close()
                self.send(json.dumps(result).encode())
            except (AssertionError, HTTPException, OSError, ValueError):
                self.send(b"", status=502)

    return Console


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=0)
    args = parser.parse_args()
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        servers = {p: stack.enter_context(backend()) for p in PROVIDERS}
        data, admin, op, _ = stack.enter_context(gateway(root, servers))
        http = stack.enter_context(ThreadingHTTPServer(
            ("127.0.0.1", args.port), handler(data, admin, op)))
        print(f"http://127.0.0.1:{http.server_port}/", flush=True)
        try:
            http.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
