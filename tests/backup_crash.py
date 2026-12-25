"""Linux syscall ordering, directory I/O failure and process crash at publication."""
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile

from mock_chat import BIN


def exercise(root, command, source):
    def trace(name, inject=None):
        opts = ["-e", "inject=" + inject] if inject else []
        proc = subprocess.run(
            ["strace", "-qq", "-y", "-o", "calls", "-e",
             "trace=fsync,link,linkat,unlink,unlinkat,write", *opts,
             BIN, command, source, name],
            cwd=root, capture_output=True, timeout=15)
        lines = [" ".join(line.split()) for line in (root / "calls").read_text().splitlines()]
        return proc, lines

    result, calls = trace("good.db")
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    link = next(i for i, line in enumerate(calls) if line.startswith(("link(", "linkat(")))
    assert ' "good.db"' in calls[link] and calls[link].endswith("= 0")
    assert calls[link-1].startswith("fsync(") and ".tmp>) = 0" in calls[link-1]
    assert calls[link+1].startswith(("unlink(", "unlinkat(")) and '.tmp"' in calls[link+1]
    sync = link + 2
    assert calls[sync].startswith("fsync(") and calls[sync].endswith(f"<{root}>) = 0")
    ack = next(i for i, line in enumerate(calls) if line.startswith("write(1<"))
    assert sync < ack
    # SQLite's own sync count can differ by platform. Target the observed
    # directory barrier, and verify that the fault landed on the intended fd.
    nth = sum(line.startswith("fsync(") for line in calls[:sync+1])
    failed, events = trace("error.db", f"fsync:error=EIO:when={nth}")
    assert failed.returncode != 0 and not failed.stdout
    assert f"<{root}>) = -1 EIO" in events[sync] and "INJECTED" in events[sync]

    # Interrupt the process at its first acknowledgement, after publication.
    nth = sum(line.startswith("write(") for line in calls[:ack+1])
    killed, events = trace("crash.db", f"write:signal=SIGKILL:when={nth}")
    assert killed.returncode != 0 and any("SIGKILL" in line for line in events)
    assert not list(root.glob(".zato-*.tmp*"))
    with sqlite3.connect((root / "crash.db").as_uri() + "?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert not db.execute("PRAGMA foreign_key_check").fetchall()
        assert db.execute("SELECT COUNT(*) FROM operator").fetchone() == (1,)
    assert json.loads(subprocess.check_output(
        [BIN, "restore", "crash.db", "verified.db"], cwd=root)) == report


if __name__ == "__main__":
    os.environ["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        source = root / "source.db"
        subprocess.run([BIN, "bootstrap", source], stdout=subprocess.DEVNULL, check=True)
        for command in ("backup", "restore"):
            dest = root / command
            dest.mkdir()
            exercise(dest, command, source)
            source = dest / "good.db"
    print("PASS backup and restore, directory fsync before ack, EIO and SIGKILL")
