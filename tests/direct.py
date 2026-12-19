"""Direct port restrictions use TCP peers before any client IP headers."""
import os
from pathlib import Path
import tempfile
from activation import serve
from core import CONSOLE, MODELS, call, request
from mock_chat import BIN
import subprocess


def test(root):
    subprocess.check_call([BIN, "init", root])
    env = dict(os.environ, ZATO_MASTER_KEY=(root / "master.key").read_text())
    op = (root / "operator.key").read_text()
    with serve(root, root/"control.db", dict(env, ZATO_DATA_IPS="100.96.42.122",
               ZATO_ADMIN_IPS="127.0.0.1", ZATO_GUEST_ORIGIN="https://guest.invalid:5443")) as (a,d):
        assert call(a, CONSOLE, op)["guest_origin"] == "https://guest.invalid:5443"
        conn, resp = request(d, MODELS, op, headers={"X-Forwarded-For":"100.96.42.122"})
        assert resp.status == 403
        conn.close()
    with serve(root, root/"control.db", dict(env, ZATO_GUEST_IPS="127.0.0.1")) as (a,d):
        for origin, path in [(a,"/"),(a,CONSOLE),(d,MODELS)]:
            conn, resp = request(origin,path,op,headers={"X-Forwarded-For":"100.96.42.121"})
            assert resp.status == 403
            conn.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        test(Path(work)/"state")
    print("PASS guest socket restriction and operator-supplied origin")
