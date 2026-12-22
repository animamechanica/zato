"""Live binary handoff with real TCP, SQLite and a paused SSE generation."""
from concurrent.futures import ThreadPoolExecutor
from http.client import IncompleteRead
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import tempfile
import threading
import time

from activation import change
from core import ADMIN, CONSOLE, KEYS, MODELS, ROUTE, call, chat, issue, request, wait_until
from mock_chat import App, BIN, backend, bundle


class Slow(App):
    def stream(self, result, prompt, body):
        if prompt == "hold":
            self.wfile.write(b": waiting\n\n")
            self.server.release.wait(timeout=30)
        try:
            super().stream(result, prompt, body)
        except (BrokenPipeError, ConnectionResetError):
            self.server.cancelled.set()


def exercise(root, app):
    bundle(root, {"a": app})
    db = root / "control.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ZATO_", "OTEL_"))}
    env.update(ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_STDERR_LOGS="0")

    def cli(*args, fail=False):
        result = subprocess.run([BIN, *args], env=env, capture_output=True, timeout=20)
        if fail:
            assert result.returncode, result.stdout
        else:
            assert not result.returncode, result.stderr
            return json.loads(result.stdout)

    operator = cli("bootstrap", db)["secret"]
    env["TEST_BINARY"] = str(BIN)
    proc = subprocess.Popen([BIN, "supervise", "serve", root, db, "0", "0"],
                            env=env, stdout=subprocess.PIPE)
    try:
        info = json.loads(proc.stdout.readline())
        admin, data = info["admin"], info["data"]
        node = lambda: call(admin, ADMIN + "/deployments", operator)[0]
        status = lambda: cli("status", root)
        wait_until(lambda: node()["state"] == "ready")
        key = issue(admin, operator, providers=["a"])
        another = issue(admin, operator, providers=["a"])["secret"]
        token = key["secret"]
        change(admin, operator, 1, ADMIN + "/logging", dict(local=True, otel=False))
        first = status()
        assert (root / "control.db.sock").stat().st_mode & 0o777 == 0o600
        cli("serve", root, db, "0", "0", fail=True)
        cli("upgrade", db, "/usr/bin/false" if Path("/usr/bin/false").exists() else "/bin/false", fail=True)
        incompatible = root / "old-protocol"
        incompatible.write_text('#!/bin/sh\nexport ZATO_WORKER_PROTOCOL=old\nexec "$TEST_BINARY" "$@"\n')
        incompatible.chmod(0o700)
        cli("upgrade", db, incompatible, fail=True)
        assert status() == first
        cert = root / "certificates/a.chat.json"
        original = cert.read_bytes()
        cert.write_text("{}")
        cli("upgrade", db, BIN, fail=True)
        cert.write_bytes(original)
        assert status() == first
        c, response = request(data, ROUTE, token, chat("hold", stream=True), timeout=12)
        assert response.status == 200 and b"waiting" in response.readline()
        done = threading.Event()

        def traffic():
            n = 0
            while not done.is_set():
                call(data, MODELS, another)
                node()
                n += 1
            return n

        with ThreadPoolExecutor(1) as pool:
            future = pool.submit(traffic)
            try:
                current = cli("upgrade", db, BIN)
                assert first["pid"] == current["draining"] != current["pid"]
                cli("upgrade", db, BIN, fail=True)
                time.sleep(3.2)
                assert status() == current and node()["inflight"] == 1
                change(admin, operator, 2, ADMIN + "/logging",
                       dict(local=False, otel=False), 409)
                call(data, ROUTE, token, chat(), 429)
                call(data, ROUTE, another, chat(), 503)
                assert len(app.calls) == 1
                app.release.set()
                assert b"[DONE]" in response.read()
                c.close()
                wait_until(lambda: status()["draining"] is None)
                assert node()["inflight"] == 0
                call(data, ROUTE, token, chat())
                assert any(row["outcome"] == "ok" and row["key_id"] == key["key_id"]
                           for row in call(admin, CONSOLE, operator)["requests"])
            finally:
                done.set()
            count = future.result()
            assert count > 0
        app.release.clear()
        c, response = request(data, ROUTE, token, chat("hold", stream=True))
        assert response.status == 200 and b"waiting" in response.readline()
        active = cli("upgrade", db, BIN)
        os.kill(active["pid"], signal.SIGKILL)
        wait_until(lambda: status()["pid"] != active["pid"])
        assert status()["draining"] == active["draining"]
        call(data, ROUTE, token, chat(), 429)
        assert len(call(admin, CONSOLE, operator)["streams"]) == 1
        result = call(admin, KEYS + "/" + key["key_id"] + "/revoke", operator,
                      dict(reason="test", stop_streams=True))
        assert result["streams_signalled"] == 1
        try:
            tail = response.read()
        except IncompleteRead as e:
            tail = e.partial
        assert b"[DONE]" not in tail
        c.close()
        wait_until(lambda: not status()["draining"])
        call(data, MODELS, token, status=401)
        change(admin, operator, 2, ADMIN + "/logging", dict(local=False, otel=False))
        cli("serve", root, db, "0", "0", fail=True)
        print(f"PASS upgrade, rollback, SSE >3s, limits, revoke, {count} data/admin pairs")
    finally:
        app.release.set()
        proc.terminate()
        proc.communicate(timeout=10)
        assert proc.returncode == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=Slow) as app:
        exercise(Path(temp), app)
