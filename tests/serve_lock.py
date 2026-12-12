"""One live gateway per control DB, including after an unclean shutdown."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from activation import serve
from core import CONSOLE, call
from mock_chat import BIN, backend, bundle


def test(root, app):
    bundle(root, {"a": app})
    db = root / "control.db"
    lock = root / "control.db.serve.lock"
    snapshot = root / "snapshot.db"
    restored = root / "restored.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ZATO_", "OTEL_"))}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)

    def cli(*args):
        return json.loads(subprocess.check_output([BIN, *args], env=env, timeout=5))

    op = cli("bootstrap", db)["secret"]
    with serve(root, db, env) as (admin, _):
        first = call(admin, CONSOLE, op)
        inode = lock.stat().st_ino
        # Both listeners ask for fresh ports. Only the DB lock can conflict.
        second = subprocess.run([BIN, "serve", root, db, "0", "0"], env=env,
                                capture_output=True, timeout=5)
        assert second.returncode and not second.stdout
        assert b"another zato serve process owns this control database" in second.stderr
        assert first["config"] == call(admin, CONSOLE, op)["config"]

        # Operator rotation and online backups must remain possible.
        op = cli("rotate-operator", db)["secret"]
        report = cli("backup", db, snapshot)
        assert cli("restore", snapshot, restored) == report
        with serve(root, restored, env) as (other, _):
            assert call(other, CONSOLE, op)["config"] == call(admin, CONSOLE, op)["config"]

    # serve() kills the process. The OS releases the lock, not the file.
    with serve(root, db, env) as (admin, _):
        assert lock.stat().st_ino == inode
        assert call(admin, CONSOLE, op)["config"] == first["config"]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend() as app:
        test(Path(temp), app)
    print("PASS single serve, operator rotation, live backup, separate restored DB, crash restart")
