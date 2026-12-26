"""Check live revisions, the operator boundary, admission, drain and recovery."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from core import ADMIN, CONSOLE, KEYS, chat, call, connect, issue, request, wait_until
from mock_chat import BIN, ROUTE, backend, bundle

CONFIG = ADMIN + "/config"
DRAIN = ADMIN + "/deployments/a-01/drain"


@contextmanager
def serve(root, db, env):
    proc = subprocess.Popen([BIN, "serve", root, db, "0", "0"], env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        info = json.loads(proc.stdout.readline())
        yield info["admin"], info["data"]
    finally:
        proc.kill()
        proc.communicate(timeout=5)


def reviewed(admin, op, body):
    impact = call(admin, ADMIN + "/console/inspect", op, body)["impact"]
    return dict(body, confirmation=impact["confirmation"])


def change(admin, op, revision, path, body, status=200):
    if status == 200 and path == CONFIG + "/activate":
        body = reviewed(admin, op, body)
    match = {"If-Match": f'"{revision}"'}
    return call(admin, path, op, body, status, match)


def test(root, a, b):
    digest = bundle(root, {"a": a, "b": b})
    folder = root / "staged" / "new"
    folder.mkdir(parents=True)
    replacement = bundle(folder, {"b": b})
    folder.rename(folder.with_name(replacement))
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, data):
        read = lambda: call(admin, CONSOLE, op)
        wait_until(lambda: all(n["state"] == "ready" for n in read()["nodes"]))
        old = read()["config"]["revision"]
        token = issue(admin, op)["secret"]
        other = issue(admin, op, providers=["b"])["secret"]
        call(admin, CONFIG + "/validate", op, {"digest": "../tmp"}, 400)
        change(admin, op, old, CONFIG + "/activate", {"digest": "1"*64}, 400)
        assert call(admin, CONFIG + "/validate", op, {"digest": replacement})["valid"]
        call(admin, DRAIN, op, {"reason": "test"}, 428)
        assert not a.calls and not b.calls

        # A data grant, not the operator, is required even with the console origin.
        for origin, expected in ((admin, admin), ("https://other.invalid", None)):
            c = connect(data)
            c.request("OPTIONS", ROUTE, headers={"Origin": origin})
            res = c.getresponse()
            assert res.headers.get("Access-Control-Allow-Origin") == expected
            assert ("content-encoding" in res.headers.get("Access-Control-Allow-Headers", "").lower()) == bool(expected)
            c.close()
        call(data, ROUTE, op, chat(), 401, {"Origin": admin})

        def compete(target):
            key, node = target
            return request(data, ROUTE, key, chat("pause", stream=True),
                           {"X-Zato-Deployment": node})
        with ThreadPoolExecutor(2) as pool:
            clients = list(pool.map(compete, [(token, "a-01"), (other, "b-01")]))
        assert sorted(r.status for _, r in clients) == [200, 503]
        assert len(a.calls) + len(b.calls) == 1
        a.release.set()
        b.release.set()
        for c, r in clients:
            r.read()
            c.close()
        a.release.clear()
        c, stream = request(data, ROUTE, token, chat("pause", stream=True))
        assert stream.status == 200 and b"data:" in stream.readline()

        def drain(_):
            conn, res = request(admin, DRAIN, op, {"reason": "maintenance"},
                                {"If-Match": f'"{old}"'})
            res.read()
            conn.close()
            return res.status
        with ThreadPoolExecutor(2) as pool:
            assert sorted(pool.map(drain, [1, 2])) == [200, 412]
        current = read()
        assert current["nodes"][0]["state"] == "draining"
        assert current["nodes"][0]["inflight"] == 1
        rev = current["config"]["revision"]
        change(admin, op, rev, CONFIG+"/activate", {"digest":replacement}, 412)
        swapped = change(admin, op, rev, CONFIG+"/activate", {"digest": replacement})
        wait_until(lambda: read()["nodes"][0]["state"] == "ready")
        call(data, ROUTE, other, chat(), 503)
        a.release.set()
        assert b"[DONE]" in stream.read()
        c.close()
        call(data, ROUTE, token, chat())
        assert read()["requests"][0]["node"] == "b-01"

    with serve(root, db, env) as (admin, data):
        assert call(admin, CONFIG, op) == swapped
        assert len(call(admin, CONSOLE, op)["nodes"]) == 1
        snapshot = root / "backup.db"
        report = json.loads(subprocess.check_output([BIN, "backup", db, snapshot], env=env))
        assert report == dict(swapped, revoked=0)
        review = reviewed(admin, op, {"digest":digest})
        change(admin, op, swapped["revision"], CONFIG+"/activate", {"digest":digest}, 412)
        issue(admin, op, providers=["b"])
        change(admin, op, swapped["revision"], CONFIG+"/activate", review, 412)
        restored = change(admin, op, swapped["revision"], CONFIG+"/activate", {"digest": digest})
        assert restored["revision"] > swapped["revision"] > rev > old
        change(admin, op, old, DRAIN, {"reason": "stale"}, 412)
        drained = change(admin, op, restored["revision"], DRAIN, {"reason": "keep offline"})
        obsolete = issue(admin, op)
        call(admin, KEYS + "/" + obsolete["key_id"] + "/revoke", op, {"reason": "test"})
        latest = root / "latest.db"
        latest_report = json.loads(subprocess.check_output([BIN, "backup", db, latest], env=env))
        assert latest_report == dict(drained, revoked=1)
    with serve(root, db, env) as (admin, data):
        assert call(admin, CONFIG, op) == drained
        assert call(admin, CONSOLE, op)["nodes"][0]["state"] == "draining"
        call(data, "/v1/models", obsolete["secret"], status=401)
        call(data, "/v1/models", token)
    restored_db = root / "restored.db"
    restored = subprocess.check_output([BIN, "restore", latest, restored_db], env=env)
    assert json.loads(restored) == latest_report
    with serve(root, restored_db, env) as (admin, data):
        assert call(admin, CONFIG, op) == drained
        assert call(admin, CONSOLE, op)["nodes"][0]["state"] == "draining"
        call(data, "/v1/models", obsolete["secret"], status=401)
        call(data, "/v1/models", token)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b:
        test(Path(temp), a, b)
    print("PASS CAS race, staged activation, ABA, live drain, group slot across revisions, restart")
