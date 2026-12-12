"""Exercise the embedded console, with disposable keys and local Chat fixtures."""
import json
import sqlite3
from pathlib import Path
import subprocess
import tempfile

from core import ADMIN, CONSOLE, backend, call, gateway
from mock_chat import bundle


def main():
    with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b:
        root = Path(temp)
        with gateway(root, {"a": a}) as (data, admin, op, path):
            initial = call(admin, ADMIN + "/config", op)
            stage = root / "staged" / "next"
            stage.mkdir(parents=True)
            digest = bundle(stage, {"a": a, "b": b})
            stage.rename(stage.with_name(digest))
            subprocess.run(["node", Path(__file__).with_suffix(".cjs")],
                           input=json.dumps({"op": op, "admin": admin, "data": data,
                                             "digest": digest}),
                           text=True, check=True, timeout=90)
            state = call(admin, CONSOLE, op)
            assert not state["keys"] and len(state["nodes"]) == 2
            assert state["config"]["digest"] == digest
            assert state["config"]["revision"] > initial["revision"]
            with sqlite3.connect(root / "control.db") as db:
                actions = db.execute("SELECT action FROM audit_events WHERE event_id > ? "
                                     "ORDER BY event_id", (initial["revision"],))
                assert [row[0] for row in actions] == [
                    "key.issue", "key.revoke", "deployment.drain",
                    "config.activate", "config.activate"]
            assert len(a.calls) == 1 and not b.calls
            assert op not in path.read_text() and "browser-fixture" not in path.read_text()


if __name__ == "__main__":
    main()
