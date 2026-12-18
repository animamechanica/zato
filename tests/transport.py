"""Offline test CA, private upstream authentication and address binding."""

import json
import os
from pathlib import Path
import secrets
import ssl
import subprocess
import tempfile
import threading
from unittest.mock import patch

from core import ADMIN, MODELS, call, chat, gateway, issue, wait_until
from mock_chat import App, BIN, ROUTE, backend, bundle


def tls(root):
    def openssl(*command):
        subprocess.run(["openssl", *command], cwd=root, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    openssl("req", "-x509", "-nodes", "-newkey", "rsa:2048", "-keyout", "ca.key",
            "-out", "ca.pem", "-subj", "/CN=ZATO test root", "-days", "1",
            "-addext", "basicConstraints=critical,CA:TRUE")
    openssl("req", "-nodes", "-newkey", "rsa:2048", "-keyout", "app.key",
            "-out", "app.csr", "-subj", "/CN=local-app.invalid")
    (root / "app.ext").write_text("subjectAltName=DNS:local-app.invalid\n"
                                  "basicConstraints=critical,CA:FALSE\n")
    openssl("x509", "-req", "-in", "app.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-out", "app.pem", "-days", "1", "-extfile", "app.ext")
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(root / "app.pem", root / "app.key")
    return ctx


def scenario(root, app, name, trust, mismatch=False, external=False, portable=False):
    root.mkdir()
    token = secrets.token_hex(32)
    key = root / "app.key"
    key.write_text(token + "\n")
    origin = f"https://{name}.invalid:{app.server_port}"
    pin = dict(deployment="a-01", origin=origin, ip="127.0.0.1", bearer_file=str(key))
    if external:
        pin["external_provider"] = "a"
    if trust:
        pin["ca_file"] = str(root.parent / "ca.pem")
    pins = root / "pins.json"
    pins.write_text(json.dumps([pin]))

    def configure(registry):
        if external:
            registry["providers"][0].update(data_policy="external", processing_chain_private=False)
        registry["deployments"][0].update(
            base_url=origin, auth={"mode": "file", "ref": "file:" + (
                "/run/secrets/" + key.name if external or portable else str(key))})

    bundle(root, {"a": app}, configure)
    db = root / "db"
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_ORIGINS=str(pins),
               ZATO_TRUSTED_PROXIES="")
    operator = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    args = [BIN, "serve", root, db, "0", "0"]
    before = len(app.probes), len(app.calls)
    proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        info = json.loads(proc.stdout.readline())
        admin = info["admin"]
        states = lambda: call(admin, ADMIN + "/deployments", operator)[0]["state"]
        wait_until(lambda: states() != "unknown")
        if not trust or mismatch:
            assert states() == "unavailable"
            assert (len(app.probes), len(app.calls)) == before
            return
        assert states() == "ready"
        client = issue(admin, operator, providers=["a"])["secret"]
        if external:
            revision=call(admin, ADMIN + "/config", operator)["revision"]
            for action in (dict(action="mode",mode="auto"),dict(action="prepare",id="new")):
                call(admin, ADMIN+"/discovery",operator,dict(node="a-01",**action),400,
                     {"If-Match":f'"{revision}"'})
            probes = len(app.probes)
            assert not call(info["data"], MODELS, client)["data"]
            call(info["data"], ROUTE, client, chat(), 503)
            client = issue(admin, operator, providers=["a"], private_only=False)["secret"]
            call(info["data"], ROUTE, client, chat(), 503, {"X-Zato-Policy": "private-only"})
            assert len(app.calls) == before[1] and len(app.probes) == probes
        call(info["data"], ROUTE, client, chat(), headers={
            "X-Forwarded-For": "spoofed", "Proxy-Authorization": "spoofed",
            "X-Api-Key": "spoofed", "X-Zato-Provider": "a"})
        path, headers, body = app.calls[-1]
        assert path == "/engine/chat" and body["model"] == "a-internal"
        assert headers["Authorization"] == "Bearer " + token
        assert headers.get_all("X-Forwarded-For") == ["127.0.0.1"]
        assert headers["Host"] == origin.split("//")[1]
        assert all(v not in str(headers) for v in ("spoofed", client, "client-cookie"))
        call(info["data"], ROUTE, client, chat("redirect"), 502)
        assert len(app.calls) == before[1]+2
    finally:
        proc.terminate()
        assert token.encode() not in proc.communicate(timeout=5)[1]
    for change in (dict(ip="169.254.169.254"), dict(origin=origin+"/other"),
                   dict(bearer_file=str(root / "other")), dict(external_provider="b"),
                   dict(external_provider=None if external else "a")):
        pins.write_text(json.dumps([pin | change]))
        check = subprocess.run(args, env=env, capture_output=True, timeout=4)
        assert check.returncode and not check.stdout and token.encode() not in check.stderr


def unix_transport(root, tcp):
    from socketserver import UnixStreamServer
    from job_fixture import music

    sock = root / "audio.sock"
    pins = root / "pins.json"
    origin = f"http://speech.example.invalid:{tcp.server_port}"
    pin = dict(deployment="a-01", origin=origin, ip="127.0.0.1", unix_socket=str(sock))
    env = dict(os.environ, ZATO_ORIGINS=str(pins), ZATO_MASTER_KEY=secrets.token_hex(32),
               ZATO_TRUSTED_PROXIES="")
    db = root / "db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]

    def prepare(name, address=origin, extra=None):
        source = root / name
        source.mkdir()
        bundle(source, {"a": tcp}, lambda r: r["deployments"][0].update(base_url=address),
               extra=extra)
        return [BIN, "serve", source, db, "0", "0"]

    args = prepare("chat")

    def rejected(command=args, **changes):
        pins.write_text(json.dumps([pin | changes]))
        check = subprocess.run(command, env=env, capture_output=True, timeout=4)
        assert check.returncode and not check.stdout, (command, changes)

    (root / "link").symlink_to(sock)
    (root / "alias").symlink_to(root)
    public = root / "public"
    public.mkdir()
    public.chmod(0o755)
    for path in ("relative", pins, root / "link", root / "alias" / "audio.sock",
                 public / "audio.sock", str(public) + "/../audio.sock"):
        rejected(unix_socket=str(path))
    for changes in (dict(ip="100.96.42.121"), dict(origin=origin + "/other"),
                    dict(tunnel_port=tcp.server_port), dict(external_provider="a"),
                    dict(ca_file=str(pins)), dict(bearer_file=str(pins)),
                    dict(unix_socket=None), dict(deployment="other")):
        rejected(**changes)
    for name, address in (("literal", f"http://127.0.0.1:{tcp.server_port}"),
                          ("tls", "https://speech.example.invalid"),
                          ("domain", "http://speech.example")):
        rejected(prepare(name, address), origin=address)
    rejected(prepare("jobs", extra=music))

    # Even with a real listener at the exact pinned IP and port, an absent
    # tunnel must leave the deployment unavailable and never contact TCP.
    pins.write_text(json.dumps([pin]))
    proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        info = json.loads(proc.stdout.readline())
        wait_until(lambda: call(info["admin"], ADMIN + "/deployments", op)[0]["state"]
                   == "unavailable")
        key = issue(info["admin"], op, providers=["a"])["secret"]
        call(info["data"], ROUTE, key, chat(), 503)
    finally:
        proc.terminate()
        proc.communicate(timeout=5)

    with UnixStreamServer(str(sock), App) as server:
        server.calls, server.probes = [], []
        thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            info = json.loads(proc.stdout.readline())
            wait_until(lambda: call(info["admin"], ADMIN + "/deployments", op)[0]["state"]
                       == "ready")
            call(info["data"], ROUTE, key, chat())
            path, headers, body = server.calls[0]
            assert server.probes and path == "/engine/chat" and body["model"] == "a-internal"
            assert headers["Host"] == origin.split("//")[1]
            assert headers["X-Forwarded-For"] == "127.0.0.1"
            assert not headers.get("Authorization") and not headers.get("Cookie")
            # A vanished tunnel fails closed and can be reconnected in place.
            moved = sock.with_name("offline.sock")
            sock.rename(moved)
            call(info["data"], ROUTE, key, chat(), 502)
            moved.rename(sock)
            call(info["data"], ROUTE, key, chat())
            assert len(server.calls) == 2
        finally:
            proc.terminate()
            proc.communicate(timeout=5)
            server.shutdown()
            thread.join()
    assert not tcp.probes and not tcp.calls
    print("ok  private Unix socket, no TCP fallback, bearer isolation, jobs blocked")


def forwarded(root, trusted):
    root.mkdir()
    with patch.dict(os.environ, ZATO_TRUSTED_PROXIES=trusted), backend() as app, gateway(
            root, {"a": app}) as (data, admin, op, log):
        key = issue(admin, op, providers=["a"])["secret"]
        h = {"X-Forwarded-For": "192.0.2.1, 2001:db8::7, 10.1.1.3",
             "X-Real-IP": "192.0.2.2", "Forwarded": "for=192.0.2.3"}
        call(data, ROUTE, key, chat(), headers=h)
        headers = app.calls[-1][1]
        assert headers.get_all("X-Forwarded-For") == ["2001:db8::7" if trusted else "127.0.0.1"]
        assert not headers.get("Forwarded") and not headers.get("X-Real-IP")
        if trusted:
            call(data, ROUTE, key, chat(), 400, {"X-Forwarded-For": "10.0.0.1, unknown"})
            assert len(app.calls) == 1
        assert "2001:db8::7" not in log.read_text()


if __name__ == "__main__":
    if os.name == "posix":
        with tempfile.TemporaryDirectory(dir="/tmp") as temp, backend() as tcp:
            unix_transport(Path(temp), tcp)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        forwarded(root / "direct", "")
        forwarded(root / "proxy", "127.0.0.1/32,10.1.1.0/24")
        with backend(tls(root)) as server:
            scenario(root / "trusted", server, "local-app", True)
            scenario(root / "portable", server, "local-app", True, portable=True)
            scenario(root / "wrong-name", server, "wrong", True, True)
            scenario(root / "untrusted", server, "local-app", False)
            scenario(root / "external", server, "local-app", True, external=True)
    print("PASS TLS CA and hostname, pinned IP, private-only, external bearer, redirect, client IP and header isolation")
