"""Exercise the private ingress ABI without a real tailnet or a Go dependency."""
import http.client
import ipaddress
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
from unittest.mock import patch

from core import ADMIN, MODELS, call, chat, gateway, issue
from mock_chat import BIN, ROUTE, backend
from upgrade import Slow


def request(sock, mode, path, key, payload=None, ip="100.95.1.2"):
    conn = http.client.HTTPConnection("gateway.test", timeout=5)
    conn.sock = socket.socket(socket.AF_UNIX)
    conn.sock.settimeout(5)
    conn.sock.connect(str(sock))
    addr = ipaddress.IPv6Address("::ffff:" + ip)
    conn.sock.sendall(struct.pack("!B16sH", mode, addr.packed, 1512))
    conn.request("GET" if payload is None else "POST", path,
                 None if payload is None else json.dumps(payload),
                 {"Authorization": "Bearer " + key, "Content-Type": "application/json",
                  "X-Forwarded-For": "127.0.0.1", "Connection": "close"})
    return conn, conn.getresponse()


def test(root, app):
    network = ADMIN + "/tailnet"
    dir_ = root / "control.db.tailnet"
    dir_.mkdir(mode=0o700)
    ingress = dir_ / "ingress.sock"
    with patch.dict(os.environ, {"ZATO_GUEST_IPS": "100.95.1.3"}), gateway(
            root, {"a": app}, supervised=True, stderr_logs=False) as (data, admin, op, _):
        key = issue(admin, op, providers=["a"])["secret"]
        call(data, network, key, status=404)
        call(admin, network, key, status=401)
        assert call(admin, network, op)["state"] == "unavailable"
        call(admin, network, op, {"action": "connect", "config": {"api": True}}, 400)
        call(admin, network, op, {"action": "logout", "auth_key": "unexpected"}, 400)
        call(admin, network, op, {"action": "connect"}, 503)

        def check(mode, path, token, want, **kw):
            conn, res = request(ingress, mode, path, token, **kw)
            try:
                assert res.status == want, (mode, path, res.status, want)
                res.read()
            finally:
                conn.close()

        check(1, MODELS, key, 200)
        check(1, MODELS, key, 403, ip="100.95.1.3")
        check(1, MODELS, "invalid", 401)
        check(1, network, op, 404)
        check(1, "/", op, 404)
        check(2, network, op, 200)
        check(2, MODELS, key, 404)
        check(3, "/", "", 200)
        check(3, network, key, 401)
        check(3, network, op, 200)
        check(3, MODELS, "invalid", 401)
        check(3, MODELS, key, 200)
        check(3, network, op, 403, ip="100.95.1.3")
        conn, resp = request(ingress, 1, ROUTE, key, chat("hold", stream=True))
        try:
            assert resp.status == 200 and b"waiting" in resp.readline()
            subprocess.run([BIN, "upgrade", root, BIN], check=True, capture_output=True, timeout=20)
            check(1, MODELS, key, 200)
            app.release.set()
            assert b"[DONE]" in resp.read()
        finally:
            app.release.set()
            conn.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp") as work, backend(handler=Slow) as app:
        test(Path(work), app)
    print("PASS shared and isolated tailnet routes, client policies, original peer and SSE upgrade")
