"""Loopback TLS probes against the actual media listener. No model or weights."""
from http.client import HTTPSConnection
from http.server import BaseHTTPRequestHandler
from multiprocessing import Process
from pathlib import Path
import resource
import runpy
import socket
import ssl
import sys
import tempfile
import time

from mock_chat import ROOT

sys.path.insert(0, str(ROOT / "bundles/media"))
from listener import serve


class Health(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"ok")

    do_POST = do_GET


def cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_stime + usage.ru_utime


def exercise(root, baseline):
    root = root / "tls"
    runpy.run_path(str(ROOT / "scripts/media_apps.py"))["certificate"](root, "local-app.invalid")
    token = root / "token"
    token.write_bytes(b"local-probe")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    ctx = ssl.create_default_context(cafile=str(root / "ca.pem"))
    proc = Process(target=serve, args=(Health, port, root / "app.pem", root / "app.key", token))
    start = cpu()
    proc.start()

    def connect():
        conn = HTTPSConnection("127.0.0.1", port, context=ctx, timeout=3)
        conn.connect()
        return conn

    def probe(conn, secret="local-probe", method="GET", body=None):
        conn.request(method, "/healthz", body, {"Authorization": "Bearer " + secret})
        response = conn.getresponse()
        data = response.read()
        if secret == "local-probe":
            assert response.status == 200 and data == b"ok"
        else:
            assert response.status == 401 and conn.sock is None

    clients = []
    try:
        for _ in range(100):
            try:
                first = connect()
                break
            except ConnectionRefusedError:
                time.sleep(.02)
        else:
            raise AssertionError("listener not started")
        handshakes = 1
        for _ in range(200):
            if first.sock is None:
                first = connect()
                handshakes += 1
            probe(first)
        first.close()
        if not baseline:
            assert handshakes <= 8, handshakes
            for _ in range(8):
                client = connect()
                probe(client)
                clients.append(client)
            idle = [c for c in clients if c.sock is not None]
            assert 0 < len(idle) <= 4
            probe(idle[0], secret="wrong")
            # No keep-alive when the body may not have been consumed.
            for method in ["GET", "POST"]:
                c = connect()
                probe(c, method=method, body=b"unread")
                assert c.sock is None
            probe(connect(), secret="wrong")
    finally:
        for client in clients:
            client.close()
        proc.terminate()
        proc.join(5)
        assert proc.exitcode == 0
    print(f"PASS 200 polls, TLS handshakes={handshakes} listener CPU={cpu()-start:.4f}s")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        exercise(Path(work), "--baseline" in sys.argv)
