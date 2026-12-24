"""HTTP ownership, durable submission and recovery against loopback adapters."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time

from activation import CONFIG, DRAIN, change
from core import ADMIN, CONSOLE, KEYS, call, connect, request, wait_until
from job_fixture import CREATE, JOBS, MODEL, OP, PRIVATE, RESULT, SUBMIT, adapter, music
from mock_chat import BIN, MODEL as CHAT, bundle

IDEM = "Idempotency-Key"
# Recovery scenarios deliberately change A's state. Keep B eligible as a spare.
BODY = dict(model="music/default", prompt="private-job-prompt", duration=30,
            lyrics="private-job-lyrics", provider={"order": ["a"]})
HIDDEN = (PRIVATE, "music-internal", "native_", BODY["prompt"], BODY["lyrics"])


@contextmanager
def serve(root, db, env, log):
    # Keep stderr outside the pipe. A forced shutdown may interrupt a log line.
    with log.open("wb") as stream:
        proc = subprocess.Popen([BIN, "serve", root, db, "0", "0"], env=env,
                                stdout=subprocess.PIPE, stderr=stream)
        try:
            info = json.loads(proc.stdout.readline())
            yield info["admin"], info["data"]
        finally:
            proc.kill()
            proc.communicate(timeout=5)


def finished(log):
    events = map(json.loads, log.read_text().split("\n")[:-1])
    return [e for e in events if e["event"] == "request_finished"]


def grant(admin, operator, tenant="alpha", providers=("a", "b"), model=MODEL):
    policy = dict(models=[model], operations=[OP], providers=list(providers),
                  private_only=True, allow_fallbacks=True, max_inflight=6)
    return call(admin, KEYS, operator, dict(tenant_id=tenant, policy=policy, expires_at=None))


def wire(data, path, key, status=200, payload=None, headers=None):
    conn, response = request(data, path, key, payload, headers, timeout=6)
    try:
        body = response.read()
        assert response.status == status, (path, status, response.status)
        assert response.headers["Cache-Control"] == "no-store"
        assert response.headers["X-Request-ID"]
        assert not response.headers.get("Set-Cookie") and not response.headers.get("X-Internal")
        for value in (*HIDDEN, key):
            assert value.encode() not in body and value not in str(response.headers)
        if status == 200 and path.endswith("/result"):
            assert response.headers.get_content_type() == "audio/wav"
            assert body == RESULT
            return
        value = json.loads(body)
        if status >= 400:
            assert set(value["error"]) == {"code", "message"}
            if value["error"]["code"] == "submission_indeterminate":
                location = response.headers["Location"]
                assert re.fullmatch(JOBS + r"job_[a-f0-9]{32}", location)
                return location
            return value["error"]["code"]
        public = value["id"]
        assert re.fullmatch(r"job_[a-f0-9]{32}", public)
        assert value["model"] == MODEL and value["status_url"] == JOBS + public
        if status == 202:
            assert response.headers["Location"] == value["status_url"]
        assert value["status"] in ("queued", "running", "succeeded", "cancelled",
                                   "failed", "indeterminate")
        result = JOBS + public + "/result" if value["status"] == "succeeded" else None
        assert value["result_url"] == (None if value.get("result_expired") else result)
        return value
    finally:
        conn.close()


def submit(data, key, idem, status=202, body=BODY, **headers):
    if idem is not None:
        headers[IDEM] = idem
    return wire(data, CREATE, key, status, body, headers)


def hidden(data, path, key, code):
    error = wire(data, path, key, code)
    wire(data, path + "/result", key, code)
    wire(data, path + "/cancel", key, code, {})
    return error


def ready(admin, op):
    wait_until(lambda: all(n["state"] == "ready" for n in call(admin, ADMIN + "/deployments", op)))


def race(data, key, a):
    a.mode = "hold"
    a.received.clear()
    a.release.clear()
    with ThreadPoolExecutor(1) as pool:
        first = pool.submit(submit, data, key, "same-request")
        try:
            assert a.received.wait(3)
            duplicate = submit(data, key, "same-request", body=dict(reversed(BODY.items())))
            submit(data, key, "same-request", 409, dict(BODY, duration=31))
        finally:
            a.release.set()
        created = first.result(timeout=3)
    a.mode = ""
    assert created["id"] == duplicate["id"] and created["status"] == "queued"
    assert len(a.submits) == len(a.jobs) == 1
    public, sent, h = a.submits[0]
    expected = dict(BODY, model="music-internal")
    del expected["provider"]
    assert public == created["id"] and sent == expected
    assert h.get_all("X-Forwarded-For") == ["127.0.0.1"]
    assert not h.get("Authorization") and not h.get("Cookie")
    return created


def access(data, admin, op, a, b):
    initial = grant(admin, op)
    key = initial["secret"]
    submit(data, op, "operator", 401)
    submit(data, key, "wrong-type", 400, **{"Content-Type": "text/plain"})
    for bad in (None, "", "invalid key", "k" * 129):
        submit(data, key, bad, 400)
    for fields in (dict(prompt=""), dict(duration=0), dict(duration=3601),
                   dict(duration="30"), dict(reference_audio="file:///not-allowed")):
        submit(data, key, "bad-request", 400, dict(BODY, **fields))
    assert not a.calls and not b.calls
    job = race(data, key, a)
    path = job["status_url"]
    wire(data, path + "?provider=b", key, 400)
    wire(data, path + "%2Fresult", key, 404)
    wire(data, path, key, 400, headers={"X-Zato-Deployment": "b-01"})
    wire(data, path, key, 400, headers={"X-Zato-Policy": "public"})
    wire(data, path + "/cancel", key, 400, {"id": "native_1"})
    wire(data, path + "/cancel", key, 400, {}, {"Content-Type": "text/plain"})
    submit(data, key, "same-request", 409, dict(BODY, provider={"only": ["b"]}))
    other = grant(admin, op, "beta")["secret"]
    missing = wire(data, JOBS + "job_" + "f" * 32, other, 404)
    assert hidden(data, path, other, 404) == missing
    for narrowed in (grant(admin, op, providers=["b"]), grant(admin, op, model=CHAT)):
        assert hidden(data, path, narrowed["secret"], 404) == missing
        submit(data, narrowed["secret"], "same-request", 404)
    call(admin, KEYS + "/" + initial["key_id"] + "/revoke", op, {"reason": "rotate"})
    hidden(data, path, key, 401)
    submit(data, key, "same-request", 401)
    assert a.calls == [("POST", SUBMIT)] and not b.calls
    replacement = grant(admin, op)["secret"]
    assert submit(data, replacement, "same-request")["id"] == job["id"]
    second = submit(data, other, "same-request")
    assert second["id"] != job["id"] and len(a.jobs) == len(a.submits) == 2
    hidden(data, second["status_url"], replacement, 404)
    assert not b.calls
    return replacement, job, second, other


def failures(data, admin, op, key, a, b):
    revision = call(admin, CONFIG, op)["revision"]
    settings = dict(name="", draining=False, max_inflight=8, timeout_secs=1,
                    reason="exercise lost submit replies")
    change(admin, op, revision, ADMIN + "/deployments/a-01/settings", settings)
    for mode in ("hold", "lost", "bad", "path", "collision"):
        before = len(a.submits)
        a.mode = mode
        a.release.clear()
        name = "reply-" + mode
        start = time.monotonic()
        try:
            path = submit(data, key, name, 503)
        finally:
            a.release.set()
        if mode == "hold":
            assert time.monotonic() - start >= 0.8
        pending = submit(data, key, name)
        assert path == pending["status_url"] and pending["status"] == "indeterminate"
        public = pending["id"]
        assert public in a.jobs
        wire(data, path + "/cancel", key, 409, {})
        wire(data, path + "/result", key, 409)
        a.mode = "missing"
        assert wire(data, path, key)["status"] == "indeterminate"
        assert a.calls[-1] == ("GET", JOBS + "by-key/" + public)
        a.mode = ""
        found = wire(data, path, key)
        assert found["status"] == "queued" and found["id"] == public
        assert wire(data, path, key)["status"] == "queued"
        assert a.calls[-1] == ("GET", JOBS + a.jobs[public]["id"])
        assert len(a.submits) == before + 1 and not b.calls


def resources(data, admin, op, key, job, other, second, a, b):
    path = job["status_url"]
    native = a.jobs[job["id"]]
    native_path = JOBS + native["id"]
    before = len(a.submits)
    assert submit(data, key, "same-request")["id"] == job["id"]
    submit(data, key, "same-request", 409, dict(BODY, lyrics="different"))
    assert len(a.submits) == before
    # The same adapter may have lost its store and reused a native ID.
    # Require the original public binding before reads, cancellation or audio.
    stale = "job_" + "f" * 32
    a.jobs[stale] = a.jobs.pop(job["id"])
    wire(data, path, key, 503)
    wire(data, path + "/cancel", key, 503, {})
    assert native["status"] == "queued"
    a.jobs[job["id"]] = a.jobs.pop(stale)
    a.mode = "mismatch"
    wire(data, path, key, 502)
    a.mode = ""
    native["status"] = "running"
    assert wire(data, path, key, headers={"X-Zato-Policy": "private-only",
        "X-Zato-App": "music-player"})["status"] == "running"
    assert any(r.get("app") == "music-player" for r in call(admin, CONSOLE, op)["requests"])
    wire(data, path + "/result", key, 409)
    assert ("GET", native_path + "/result") not in a.calls

    # Draining blocks new work but never moves resources or their downloads.
    rev = call(admin, CONFIG, op)["revision"]
    current = change(admin, op, rev, DRAIN, {"reason": "finish existing jobs"})
    native["status"] = "succeeded"
    done = wire(data, path, key)
    assert done["id"] == job["id"] and done["status"] == "succeeded"
    a.jobs[stale] = a.jobs.pop(job["id"])
    wire(data, done["result_url"], key, 503)
    a.jobs[job["id"]] = a.jobs.pop(stale)
    for a.mode in ("redirect", "json"):
        wire(data, done["result_url"], key, 502)
    a.mode = ""
    wire(data, done["result_url"], key)
    assert a.calls[-1] == ("GET", native_path + "/result")
    a.mode = "expired"
    expired = wire(data, path, key)
    assert expired["result_expired"] and expired["result_expires_at"] == 12345
    assert wire(data, done["result_url"], key, 410) == "result_expired"
    assert wire(data, done["result_url"], other, 404) == "job_not_found"
    assert submit(data, key, "same-request")["id"] == job["id"] and len(a.submits) == before
    a.mode = ""
    # Stale polls from an adapter cannot move a terminal job backwards.
    native["status"] = "running"
    assert wire(data, path, key)["status"] == "succeeded"
    cancel = second["status_url"] + "/cancel"
    a.mode = "bad_cancel"
    wire(data, cancel, other, 502, {})
    a.mode = ""
    cancelled = wire(data, cancel, other, 200, {})
    assert cancelled["id"] == second["id"] and cancelled["status"] == "cancelled"
    assert a.calls[-1] == ("POST", JOBS + a.jobs[second["id"]]["id"] + "/cancel")
    assert not b.calls and not any(PRIVATE in path for _, path in a.calls)
    body = dict(model=MODEL, prompt=BODY["prompt"], duration=1.5, provider={"only": ["a", "b"]})
    new = submit(data, key, "after-drain", body=body, **{"X-Zato-Policy": "private-only"})
    assert new["id"] in b.jobs and len(a.submits) == before
    _, sent, headers = b.submits[0]
    assert sent == dict(model="music-internal", prompt=BODY["prompt"], duration=1.5)
    assert not headers.get("X-Zato-Policy")
    return current["revision"]


def check_logs(first, second, swapped, restored, secrets):
    wait_until(lambda: any(e["config_revision"] == restored and e["outcome"] == "ok"
                           for e in finished(second)))
    raw = first.read_text() + second.read_text()
    assert not re.search(r"job_[a-f0-9]{32}", raw)
    assert all(value not in raw for value in (*HIDDEN, *secrets, "same-request",
                                             "restart-in-flight", "after-drain", "reply-hold"))
    events = finished(first) + finished(second)
    creates = {(e["http_status"], e["outcome"], e["attempts"])
               for e in events if e["operation"] == OP and e["route"] == CREATE}
    assert {(202, "ok", 1), (202, "ok", 0), (503, "submission_indeterminate", 1)} <= creates
    jobs = {"job.status": JOBS + "{id}", "job.cancel": JOBS + "{id}/cancel",
            "job.result": JOBS + "{id}/result"}
    for action, route in jobs.items():
        rows = [e for e in events if e["operation"] == action and e["route"] == route]
        assert any(e["http_status"] == 200 and e["outcome"] == "ok" for e in rows)
        assert any(e["config_revision"] == swapped and e["http_status"] == 503 and
                   e["outcome"] == "owner_unavailable" and not e["attempts"] for e in rows)


def exercise(root, a, b):
    digest = bundle(root, {"a": a, "b": b}, extra=music)
    # Retain exactly the deployment IDs and change the actual address.
    folder = root / "staged/next"
    folder.mkdir(parents=True)
    swapped = bundle(folder, {"a": b, "b": a}, extra=music)
    folder.rename(folder.with_name(swapped))
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZATO_")}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    env["ZATO_STDERR_LOGS"] = "1"
    first, second_log = root / "before.log", root / "after.log"
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env, first) as (admin, data):
        ready(admin, op)
        key, job, second, other = access(data, admin, op, a, b)
        failures(data, admin, op, key, a, b)
        # Kill the gateway after the app records a job, before a response.
        a.received.clear()
        a.release.clear()
        a.mode = "hold"
        conn = connect(data)
        conn.request("POST", CREATE, json.dumps(BODY), {"Authorization": "Bearer " + key,
                     "Content-Type": "application/json", IDEM: "restart-in-flight"})
        assert a.received.wait(3)
    conn.close()
    a.mode = ""
    a.release.set()
    before = len(a.submits)
    with serve(root, db, env, second_log) as (admin, data):
        ready(admin, op)
        pending = submit(data, key, "restart-in-flight")
        assert pending["id"] in a.jobs and len(a.submits) == before
        path = pending["status_url"]
        assert wire(data, path, key)["status"] == "queued"
        assert a.calls[-1] == ("GET", JOBS + "by-key/" + pending["id"])
        rev = resources(data, admin, op, key, job, other, second, a, b)
        rev = change(admin, op, rev, CONFIG + "/activate", dict(digest=swapped))["revision"]
        ready(admin, op)
        prev = (len(a.calls), len(b.calls))
        assert wire(data, path, key, 503) == "owner_unavailable"
        assert wire(data, path + "/cancel", key, 503, {}) == "owner_unavailable"
        assert wire(data, job["status_url"] + "/result", key, 503) == "owner_unavailable"
        assert (len(a.calls), len(b.calls)) == prev
        restored = change(admin, op, rev, CONFIG + "/activate", dict(digest=digest))
        ready(admin, op)
        assert wire(data, path, key)["id"] == pending["id"]
        assert len(b.calls) == prev[1]
        view = json.dumps(call(admin, CONSOLE, op))
        assert all(marker not in view for marker in (*HIDDEN, key, op, other))
        check_logs(first, second_log, rev, restored["revision"], (key, op, other))
    for file in root.glob("control.db*"):
        raw = file.read_bytes()
        markers = (BODY["prompt"], BODY["lyrics"], "restart-in-flight", "same-request", key, op)
        assert all(marker.encode() not in raw for marker in markers)
        assert RESULT not in raw


def count_work(root, app):
    from core import gateway
    with gateway(root, {"a":app}, extra=music) as (data,admin,op,_):
        key = grant(admin,op,providers=["a"])["secret"]
        first = submit(data,key,"one")
        assert submit(data,key,"one")["id"] == first["id"]
        path = first["status_url"]
        app.jobs[first["id"]]["status"]="succeeded"
        for _ in range(58):
            assert wire(data,path,key)["status"]=="succeeded"
        wire(data,path+"/result",key)
        def totals():
            return call(admin,ADMIN+"/analytics",op,dict(hours=1,group="operation"))["total"]
        wait_until(lambda:totals()["requests"]==61)
        result=totals()
        assert result["attempts"]==result["model_calls"]==result["generations"]==1, result
        assert result["model_success"]==1
        assert len(app.submits)==1


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, adapter() as a:
        count_work(Path(temp),a)
    with tempfile.TemporaryDirectory() as temp, adapter() as a, adapter() as b:
        exercise(Path(temp), a, b)
    print("PASS music jobs, idempotency, timeout, restart, owner pin, privacy, cancellation, WAV")
