"""Reconcile from the final source DB after a stale backup, without two writers."""

import base64
import os
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
import time

from activation import serve
from core import KEYS, MODELS, call
from job_fixture import adapter, music
from jobs import grant, ready, submit, wire
from mock_chat import BIN, bundle


def test(root, app):
    source = root / "source"
    source.mkdir()
    bundle(source, {"a": app}, extra=music)
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZATO_")}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    db = source / "control.db"

    def command(*args):
        return json.loads(subprocess.check_output([BIN, *args], env=env))

    op = command("bootstrap", db)["secret"]
    with serve(source, db, env) as (admin, data):
        ready(admin, op)
        old = grant(admin, op, providers=["a"])
        key = grant(admin, op, providers=["a"])["secret"]
        assert command("backup", db, root / "initial.db")["revoked"] == 0
        call(admin, KEYS + "/" + old["key_id"] + "/revoke", op, dict(reason="rotation"))
        job = submit(data, key, "after-snapshot")
        app.jobs[job["id"]]["status"] = "succeeded"
    start = time.monotonic()
    # Never serve the stale copy. Prefer the whole final database over trying
    # to replay key and job changes separately.
    assert command("backup", db, root / "final.db")["revoked"] == 1
    files = {
        str(f.relative_to(source)): f.read_text()
        for f in source.rglob("*")
        if f.is_file() and f.suffix in (".yaml", ".json")
    }
    snapshot = dict(
        files=files,
        db=base64.b64encode((root / "final.db").read_bytes()).decode(),
        master=env["ZATO_MASTER_KEY"],
        op=op,
        old=old["secret"],
        key=key,
        job=job,
        port=app.server_port,
        jobs=app.jobs,
    )
    restore(root, app, snapshot)
    assert len(app.submits) == 1
    elapsed = time.monotonic() - start
    print("PASS final snapshot, revoke, owner, WAV and no replay in %.2fs" % elapsed)
    assert elapsed < 60


def restore(root, app, snapshot):
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZATO_")}
    env["ZATO_MASTER_KEY"] = snapshot["master"]
    target = root / "recovery"
    target.mkdir()
    for name, content in snapshot["files"].items():
        path = target / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
    backup = target / "snapshot.db"
    backup.write_bytes(base64.b64decode(snapshot["db"], validate=True))
    backup.chmod(0o600)
    db = target / "control.db"
    report = json.loads(subprocess.check_output([BIN, "restore", backup, db], env=env))
    assert report["revoked"] == 1
    before = len(app.submits)
    job, key = snapshot["job"], snapshot["key"]
    with serve(target, db, env) as (admin, data):
        ready(admin, snapshot["op"])
        call(data, MODELS, snapshot["old"], status=401)
        current = wire(data, job["status_url"], key)
        assert current["status"] == "succeeded"
        wire(data, current["result_url"], key)
        assert submit(data, key, "after-snapshot")["id"] == job["id"]
        assert len(app.submits) == before


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, adapter() as app:
        test(Path(temp), app)
