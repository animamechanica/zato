"""Verify Jobs use the authenticated HTTPS account on the loaded connection."""
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading

from activation import CONFIG, change
from core import CONSOLE, call, issue
from job_fixture import Adapter, MODEL, OP, PRIVATE, music
from jobs import ready, serve, submit, wire
from mock_chat import BIN, backend, bundle
from transport import tls


def exercise(root, app):
    app.lock = threading.Lock()
    app.received = threading.Event()
    app.jobs, app.submits, app.mode = {}, [], ""
    original, rotated = secrets.token_hex(32), secrets.token_hex(32)
    secret = root / "credential"
    secret.write_text(original + "\n")
    alternate = root / "other" / secret.name
    alternate.parent.mkdir()
    alternate.write_text(rotated)
    origin = f"https://local-app.invalid:{app.server_port}"
    pins = root / "pins.json"

    def pin(path):
        pins.write_text(json.dumps([dict(deployment="a-01", origin=origin, ip="127.0.0.1",
                                         bearer_file=str(path), external_provider="a",
                                         ca_file=str(root / "ca.pem"))]))

    def configure(registry):
        registry["providers"][0].update(data_policy="external", processing_chain_private=False)
        registry["deployments"][0].update(
            base_url=origin, auth={"mode": "file", "ref": "file:/run/secrets/credential"})

    pin(secret)
    digest = bundle(root, {"a": app}, configure, extra=music)
    db = root / "control.db"
    env = dict(ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_ORIGINS=str(pins), ZATO_STDERR_LOGS="1")
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]

    def activate():
        rev = call(admin, CONFIG, op)["revision"]
        change(admin, op, rev, CONFIG + "/activate", dict(digest=digest))
        ready(admin, op)

    def inaccessible():
        before = len(app.calls)
        assert wire(data, path, key, 503) == "owner_unavailable"
        assert wire(data, path + "/cancel", key, 503, {}) == "owner_unavailable"
        assert wire(data, result, key, 503) == "owner_unavailable"
        assert len(app.calls) == before

    with serve(root, db, env, root / "first.log") as (admin, data):
        ready(admin, op)
        key = issue(admin, op, operations=[OP], models=[MODEL], providers=["a"],
                    private_only=False)["secret"]
        path = submit(data, key, "pending")["status_url"]
        assert app.submits[-1][2]["Authorization"] == "Bearer " + original
        job = submit(data, key, "finished")
        app.jobs[job["id"]]["status"] = "succeeded"
        result = wire(data, job["status_url"], key)["result_url"]
        wire(data, result, key)

        # A non-null error only makes sense alongside a terminal failure.
        bad = submit(data, key, "failed")
        native = app.jobs[bad["id"]]
        native["error"] = {"message": PRIVATE, "description": "sensitive-owner-detail"}
        for state in ("queued", "running", "succeeded", "cancelled"):
            native["status"] = state
            wire(data, bad["status_url"], key, 502)
        native["status"] = "failed"
        failure = wire(data, bad["status_url"], key)
        assert failure["status"] == "failed" and "error" not in failure
        assert submit(data, key, "failed") == failure

        # Editing the file alone must not change the live transport identity.
        secret.write_text(rotated)
        assert wire(data, path, key)["status"] == "queued"
        activate()
        inaccessible()
        other = submit(data, key, "new-account")
        assert app.submits[-1][2]["Authorization"] == "Bearer " + rotated
        assert wire(data, other["status_url"], key)["status"] == "queued"

        secret.write_text(original + "\r\n")
        activate()
        assert wire(data, path, key)["status"] == "queued"
        assert wire(data, other["status_url"], key, 503) == "owner_unavailable"
        wire(data, result, key)

    # The bundle permits another directory with the same basename. The active
    # credential, not the configuration digest, still identifies the account.
    pin(alternate)
    with serve(root, db, env, root / "second.log") as (admin, data):
        ready(admin, op)
        inaccessible()
        assert wire(data, other["status_url"], key)["status"] == "queued"
        alternate.write_text(original)
        activate()
        assert wire(data, path + "/cancel", key, 200, {})["status"] == "cancelled"
        wire(data, result, key)
        assert submit(data, key, "failed") == failure and len(app.submits) == 4
        view = json.dumps(call(admin, CONSOLE, op))
        assert all(value not in view for value in (original, rotated, "sensitive-owner-detail"))

    for path in [*root.glob("control.db*"), *root.glob("*.log")]:
        raw = path.read_bytes()
        for value in (original, rotated, "sensitive-owner-detail", PRIVATE, key, op):
            assert value.encode() not in raw


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        with backend(tls(root), handler=Adapter) as app:
            exercise(root, app)
    print("PASS authenticated owner rotation and restore, failed status, error redaction")
