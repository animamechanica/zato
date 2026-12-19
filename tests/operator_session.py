"""Disposable console sign-in, restart, sign-out, expiry and key rotation."""
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile
import time

from activation import serve
from core import CONSOLE, MODELS, KEYS, POLICY, call
from mock_chat import BIN, backend, bundle


def test(root, app):
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    backup = root / "copy.db"
    bundle(root, {"a": app})
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    headers = {"X-Zato-Console": "1"}
    login = CONSOLE + "/session"
    logout = CONSOLE + "/logout"

    def remember():
        now = int(time.time())
        result = call(admin, login, op, {}, headers=headers)
        assert now <= result["expires_at"] - 30 * 86400 <= int(time.time())
        assert result["session"].startswith("zs_")
        return result["session"]

    with serve(root, db, env) as (admin, data):
        call(admin, login, op, {}, 400)
        call(admin, login, "bad", {}, 401, headers)
        session = remember()
        another = remember()
        call(admin, CONSOLE, session, status=401)
        call(admin, CONSOLE, session[:-1] + "!", None, 401, headers)
        call(admin, login, session, {}, 401, headers)
        call(data, MODELS, session, None, 401, headers)
        key = call(admin, KEYS, session, dict(tenant_id="test", expires_at=None,
                   policy=dict(POLICY, providers=["a"])), headers=headers)
        call(admin, login, key["secret"], {}, 401, headers)
        subprocess.check_output([BIN, "backup", db, backup], env=env)
        with sqlite3.connect(db) as sql:
            assert session not in "".join(sql.iterdump())

    with serve(root, db, env) as (admin, data):
        call(admin, CONSOLE, session, headers=headers)
        call(admin, logout, session, {}, headers=headers)
        call(admin, CONSOLE, session, None, 401, headers)
        call(admin, CONSOLE, another, headers=headers)
        with sqlite3.connect(db) as sql:
            sql.execute("UPDATE console_sessions SET expires_at=1")
        call(admin, CONSOLE, another, None, 401, headers)
        session = remember()
        subprocess.check_output([BIN, "rotate-operator", db], env=env)
        call(admin, CONSOLE, session, None, 401, headers)
        call(admin, login, op, {}, 401, headers)

    with serve(root, backup, env) as (admin, data):
        call(admin, CONSOLE, another, None, 401, headers)
        call(admin, CONSOLE, op)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend() as service:
        test(Path(work), service)
    print("PASS console sessions, restart, sign-out, expiry, rotation, backup")
