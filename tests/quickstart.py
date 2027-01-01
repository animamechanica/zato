"""Fresh standalone installation, no sample bundle or default credentials."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile

from activation import CONFIG, change
from connect import CONNECT, Provider, models
from core import ADMIN, CONSOLE, KEYS, call, chat, issue, request, wait_until
from mock_chat import BIN, ROUTE, backend

EXE = Path(os.environ.get("ZATO_TEST_BIN", BIN)).resolve()


@contextmanager
def start(root, overrides=None):
    server = subprocess.Popen([EXE, "start", root, "0", "0"], stdout=subprocess.PIPE,
                              env={"PATH": "/nonexistent", **(overrides or {})}, cwd=root.parent)
    try:
        info = json.loads(server.stdout.readline())
        yield info["admin"], info["data"]
    finally:
        server.terminate()
        server.wait(timeout=8)


def exercise(root, app, launch=start):
    app.scans, app.wrong, app.catalog = 0, False, models("tiny")
    token = (root / "operator.key").read_text()
    assert token
    for name in ("master.key", "operator.key"):
        assert (root / name).stat().st_mode & 0o777 == 0o600
    with launch(root) as (admin, data):
        if EXE.with_name("zato-tailnet").is_file():
            # The packaged helper must answer before any network enrollment.
            wait_until(lambda: call(admin, ADMIN + "/tailnet", token)["state"] == "off")
        view = call(admin, CONSOLE, token)
        assert not view["models"] and not view["nodes"]
        revision = view["config"]["revision"]
        card = dict(node="local", origin=f"http://127.0.0.1:{app.server_port}")
        assert change(admin, token, revision, CONNECT, card)["models"][0]["id"] == "tiny"
        draft = change(admin, token, revision, CONNECT,
                       dict(card, model="tiny", operation="llm.chat", stream=True))
        assert not call(admin, CONSOLE, token)["models"]
        change(admin, token, revision, CONFIG + "/activate", dict(digest=draft["digest"]))
        wait_until(lambda: call(admin, CONSOLE, token)["nodes"][0]["state"] == "ready")
        key = issue(admin, token, providers=["local"], models=["tiny"])
        call(data, ROUTE, "invalid", chat(model="tiny"), 401)
        call(data, ROUTE, key["secret"], chat(model="tiny"))
        conn, resp = request(data, ROUTE, key["secret"], chat(model="tiny", stream=True))
        assert resp.status == 200 and b"[DONE]" in resp.read()
        conn.close()
    with launch(root) as (admin, data):
        wait_until(lambda: call(admin, CONSOLE, token)["nodes"][0]["state"] == "ready")
        call(data, ROUTE, key["secret"], chat(model="tiny"))
        call(admin, KEYS + "/" + key["key_id"] + "/revoke", token, {"reason": "test"})
        call(data, ROUTE, key["secret"], chat(model="tiny"), 401)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Provider) as app:
        root = Path(work) / "new"
        result = subprocess.check_output([EXE, "init", root], env={"PATH": "/nonexistent"})
        assert (root / "operator.key").read_bytes() not in result
        assert subprocess.run([EXE, "init", root], capture_output=True).returncode
        exercise(root, app)
    print("PASS standalone init, review, JSON, SSE, restart and revoke")
