"""Loopback job owner with a synthetic executable. No weights or external hosts."""
from contextlib import closing, contextmanager
import http.client
import io
import json
import os
from pathlib import Path
import runpy
import sqlite3
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch
import wave

from mock_chat import ROOT

app = runpy.run_path(str(ROOT / "bundles/media/music.py"))
CREATE, JOBS = app["CREATE"], app["JOBS"]
MODEL = "musicgen-small"
SENSITIVE = "private-test-prompt"
RUNNER = """import io, json, os, sys, time, wave
from pathlib import Path
assert len(sys.argv) == 1 and 'ZATO_MASTER_KEY' not in os.environ
req = json.load(sys.stdin)
assert set(req) == {'prompt', 'duration'}
prompt = req['prompt']
if prompt == 'hold':
    Path(__file__).with_suffix('.pid').write_text(str(os.getpid()))
    time.sleep(120)
if prompt == 'bad':
    sys.stdout.buffer.write(b'bad audio')
    sys.exit(0)
if prompt == 'large':
    sys.stdout.buffer.write(bytes(5 << 20))
    sys.exit(0)
buf = io.BytesIO()
with wave.open(buf, 'wb') as out:
    out.setparams((1, 2, 32000, 0, 'NONE', 'not compressed'))
    out.writeframes(b'AB' * round(32000 * req['duration']))
sys.stdout.buffer.write(buf.getvalue())
"""


def wait(f):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if f():
            return
        time.sleep(0.02)
    raise AssertionError("music app timed out")


def key(i):
    return f"job_{i:032x}"


def gone(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


@contextmanager
def serve(state, runner):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    with tempfile.TemporaryDirectory() as tmp:
        cert = Path(tmp) / "tls"
        runpy.run_path(str(ROOT / "scripts/media_apps.py"))["certificate"](cert, "music.invalid")
        ctx = ssl.create_default_context(cafile=str(cert / "ca.pem"))
        token = cert / "token"
        token.write_text("test-only")
        proc = subprocess.Popen([sys.executable, "-B", ROOT / "bundles/media/music.py",
                                 "--state", state, "--runner", runner, "--cert", cert / "app.pem",
                                 "--key", cert / "app.key", "--token", token, "--port", str(port)])

        def call(i, path=CREATE, code=200, **extra):
            conn = http.client.HTTPSConnection("127.0.0.1", port, context=ctx, timeout=5)
            create = path == CREATE
            headers = {"Content-Type": "application/json"}
            if code != 401:
                headers["Authorization"] = "Bearer test-only"
            if i is not None:
                headers["Idempotency-Key" if create else "X-Zato-Job-Id"] = key(i)
            body = dict(model=MODEL, prompt=SENSITIVE, duration=1.25)
            body.update(extra)
            try:
                conn.request("POST" if create or path.endswith("/cancel") else "GET",
                             path, json.dumps(body) if create else None, headers)
                res = conn.getresponse()
                data = res.read()
                assert res.status == code, (path, code, res.status)
                if code == 401:
                    return True
                if res.getheader("Content-Type") == "audio/wav":
                    return data
                assert SENSITIVE.encode() not in data and key(i or 0).encode() not in data
                return json.loads(data)
            finally:
                conn.close()

        def ready():
            assert proc.poll() is None
            try:
                return call(None, "/healthz", 401)
            except ConnectionRefusedError:
                return False

        try:
            wait(ready)
            yield call
        finally:
            proc.terminate()
            assert proc.wait(timeout=5) == 0


def exercise(tmp):
    state, runner = tmp / "state", tmp / "run"
    runner.write_text(f"#!{sys.executable}\n" + RUNNER)
    runner.chmod(0o700)
    pid = runner.with_suffix(".pid")
    with serve(state, runner) as call:
        call(None, "/healthz")
        try:
            with app["application"](state, runner):
                raise AssertionError("a second job owner started")
        except BlockingIOError:
            pass
        for invalid in [dict(model="other"), dict(lyrics="unsupported"), dict(prompt=" "),
                        dict(duration=True), dict(duration=0.9), dict(duration=15.1)]:
            call(1, code=400, **invalid)
        call(None, code=400)
        first = call(1, code=202, prompt="hold")
        one = JOBS + first["id"]
        wait(lambda: pid.exists() and pid.stat().st_size)
        child = int(pid.read_text())
        assert call(1, one)["status"] == "running"
        assert call(1, code=202, prompt="hold")["id"] == first["id"]
        call(1, code=409)
        for path in (one, one + "/cancel", one + "/result", JOBS + "by-key/" + key(1)):
            call(2, path, 404)
            call(None, path, 404)
        assert not gone(child)
        call(1, one + "/result", 409)
        two = JOBS + call(2, code=202)["id"]
        three = JOBS + call(3, code=202)["id"]
        assert call(2, two)["status"] == call(3, three)["status"] == "queued"
        full = call(4, code=202)
        assert full["status"] == "failed" and call(4, JOBS + "by-key/" + key(4)) == full
        assert call(2, two + "/cancel")["status"] == "cancelled"
        assert call(1, one + "/cancel")["status"] == "cancelled" and gone(child)
        wait(lambda: call(3, three)["status"] == "succeeded")
        result = call(3, three + "/result")
        with wave.open(io.BytesIO(result)) as wav:
            assert wav.getnframes() == 40000 and wav.getframerate() == 32000
        assert call(3, three + "/cancel")["status"] == "succeeded"
        pid.unlink()
        five = JOBS + call(5, code=202, prompt="hold")["id"]
        wait(lambda: pid.exists() and pid.stat().st_size)
        child = int(pid.read_text())
        six = JOBS + call(6, code=202)["id"]
        assert call(6, six)["status"] == "queued"
    assert gone(child)
    with serve(state, runner) as call:
        assert call(5, five)["status"] == "failed"
        assert call(1, one)["status"] == call(2, two)["status"] == "cancelled"
        assert call(3, three + "/result") == result
        assert call(3, code=202)["id"] == three[len(JOBS):]
        wait(lambda: call(6, six)["status"] == "succeeded")
        for i, prompt in enumerate(("bad", "large"), 7):
            job = JOBS + call(i, code=202, prompt=prompt)["id"]
            wait(lambda: call(i, job)["status"] == "failed")
            call(i, job + "/result", 409)
    with app["application"](state, runner) as handler:
        jobs = handler.jobs
        with patch.dict(app["Jobs"].submit.__globals__, MAX_AUDIO=0):
            assert jobs.submit(key(9), b"{}")[1]["status"] == "failed"
        with patch.dict(app["audio"].__globals__, TIMEOUT=0):
            pid.unlink()
            task = jobs.submit(key(10), b'{"prompt":"hold","duration":1}')[1]
            wait(lambda: jobs.follow(key(10), JOBS + task["id"], "GET")[1]["status"] == "failed")
            assert gone(int(pid.read_text()))
    assert state.stat().st_mode & 0o777 == 0o700
    assert SENSITIVE.encode() not in (state / "jobs.db").read_bytes()
    with closing(sqlite3.connect(state / "jobs.db")) as db:
        assert db.execute("SELECT count(request), count(wav) FROM jobs").fetchone() == (0, 2)


def retention(root):
    runner = root / "run"
    runner.write_text(f"#!{sys.executable}\n" + RUNNER)
    runner.chmod(0o700)
    state = root / "state"
    body = b'{"prompt":"test","duration":1}'
    quota = 2 * app["MAX_WAV"]
    with patch.dict(app["Jobs"].submit.__globals__, MAX_AUDIO=quota, MAX_JOBS=2):
        with app["application"](state, runner, wav_ttl=3600) as handler:
            jobs = handler.jobs
            assert jobs.capacity()["free_bytes"] == quota
            _, first = jobs.submit(key(1), body)
            path = JOBS + first["id"]
            wait(lambda: jobs.follow(key(1), path, "GET")[1]["status"] == "succeeded")
            code, wav = jobs.follow(key(1), path + "/result", "GET")
            assert code == 200 and jobs.capacity()["free_bytes"] == quota - len(wav)
            _, active = jobs.submit(key(2), b'{"prompt":"hold","duration":1}')
            active_path = JOBS + active["id"]
            wait(lambda: jobs.follow(key(2), active_path, "GET")[1]["status"] == "running")
            assert jobs.capacity()["warning"] and not jobs.capacity()["remaining_receipts"]
            assert jobs.submit(key(3), body) == (503, {"error":"receipt_limit"})
            assert jobs.submit(key(1), body)[1]["id"] == first["id"]
            # Advance only this disposable result's deadline.
            with jobs.cv:
                jobs.db.execute("UPDATE jobs SET expires=1 WHERE public=?", (key(1),))
            assert jobs.capacity()["free_bytes"] == quota - app["MAX_WAV"]
            assert jobs.follow(key(2), active_path, "GET")[1]["status"] == "running"
            assert jobs.follow(key(2), path + "/result", "GET")[0] == 404
            assert jobs.follow(key(1), path + "/result", "GET")[0] == 410
            assert jobs.follow(key(1), path, "GET")[1]["result_expired"]
            assert jobs.submit(key(1), body)[1]["id"] == first["id"]
            assert jobs.submit(key(1), b"{}")[0] == 409
        with app["application"](state, runner) as handler:
            jobs = handler.jobs
            assert jobs.submit(key(1), body)[1]["id"] == first["id"]
            assert jobs.follow(key(1), path + "/result", "GET")[0] == 410
            assert jobs.capacity()["free_bytes"] == quota
            assert jobs.capacity()["remaining_receipts"] == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        retention(Path(tmp))
    with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, ZATO_MASTER_KEY="private"):
        exercise(Path(tmp))
    print("PASS music TLS, cancel, ownership, replay, quota, WAV validation and SIGTERM restart")
