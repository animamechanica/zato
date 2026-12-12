"""Exercise the embedded console, with disposable keys and local Chat fixtures."""
import argparse
import base64
import json
import os
import shlex
import sqlite3
from pathlib import Path
import subprocess
import tempfile

from core import ADMIN, CONSOLE, backend, call, gateway
from media import audio
from mock_chat import bundle


def run_browser(args, admin, data, op, digest):
    source = Path(__file__).with_suffix(".cjs")
    command = ["node", source]
    shots = os.environ.get("ZATO_SHOTS")
    if args.remote:
        # Forward just the two disposable loopback listeners. Avoid unrelated
        # local port forwards in the user's normal SSH host configuration.
        host = args.remote
        if host.startswith("-"):
            raise ValueError("Invalid SSH host")
        resolved = subprocess.check_output(["ssh", "-G", "-T", host], text=True)
        name = next(s.split()[1] for s in resolved.splitlines() if s.startswith("hostname "))
        command = ["ssh", "-o", "BatchMode=yes", "-F", "none", "-o", "HostName=" + name,
                   "-o", "ExitOnForwardFailure=yes", "-T"]
        for port in (admin.rsplit(":", 1)[1], data.rsplit(":", 1)[1]):
            command.extend(["-R", f"127.0.0.1:{port}:127.0.0.1:{port}"])
        remote = ["env", "ZATO_SHOTS=" + ("-" if shots else "")]
        if os.environ.get("ZATO_BROWSER_NODE_PATH"):
            remote.append("NODE_PATH=" + os.environ["ZATO_BROWSER_NODE_PATH"])
        command.extend([host, shlex.join(remote + ["node", "-e", source.read_text()])])
    output = subprocess.check_output(
        command, input=json.dumps({"op": op, "admin": admin, "data": data,
                                   "digest": digest, "browser": args.browser}),
        text=True, timeout=100)
    for line in output.splitlines():
        if line.startswith("PNG ") and shots:
            _, name, payload = line.split()
            if not name.replace("-", "").isalnum():
                raise ValueError("invalid screenshot name")
            (Path(shots) / (name + ".png")).write_bytes(base64.b64decode(payload))
        else:
            print(line)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--remote", metavar="SSH_HOST")
    parser.add_argument("--browser", choices=["chromium", "webkit"], default="chromium")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b:
        root = Path(temp)
        with gateway(root, {"a": a}) as (data, admin, op, path):
            initial = call(admin, ADMIN + "/config", op)
            stage = root / "staged" / "next"
            stage.mkdir(parents=True)
            digest = bundle(stage, {"a": a, "b": b}, extra=audio)
            stage.rename(stage.with_name(digest))
            run_browser(args, admin, data, op, digest)
            state = call(admin, CONSOLE, op)
            assert not state["keys"] and len(state["nodes"]) == 2
            assert state["config"]["digest"] == digest
            assert state["config"]["revision"] > initial["revision"]
            with sqlite3.connect(root / "control.db") as db:
                actions = db.execute("SELECT action FROM audit_events WHERE event_id > ? "
                                     "ORDER BY event_id", (initial["revision"],))
                assert [row[0] for row in actions] == [
                    "key.issue", "key.revoke", "deployment.drain",
                    "config.activate", "config.activate", "key.issue", "key.revoke"]
            assert len(a.calls) == 1 and not b.calls
            assert op not in path.read_text() and "browser-fixture" not in path.read_text()


if __name__ == "__main__":
    main()
