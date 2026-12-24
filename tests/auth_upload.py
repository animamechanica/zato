"""Hold a real request after admission. Edits must win before inference."""
from contextlib import contextmanager
import json
from pathlib import Path
import tempfile
import time

from activation import CONFIG, change
from core import ADMIN, KEYS, MODELS, POLICY, call, chat, connect, gateway, issue
from mock_chat import ROUTE, backend


def head(data, key, status):
    conn = connect(data)
    try:
        conn.request("HEAD", MODELS, headers={"Authorization": "Bearer " + key})
        response = conn.getresponse()
        assert response.status == status and response.read() == b""
    finally:
        conn.close()


@contextmanager
def uploading(data, key):
    conn = connect(data)
    payload = json.dumps(chat()).encode()
    try:
        conn.putrequest("POST", ROUTE)
        conn.putheader("Authorization", "Bearer " + key)
        conn.putheader("Content-Type", "application/json")
        conn.putheader("Content-Length", str(len(payload)))
        conn.putheader("Expect", "100-continue")
        conn.endheaders()
        # Hyper only sends this once the authenticated handler polls the upload.
        with conn.sock.makefile("rb") as reader:
            assert reader.readline().startswith(b"HTTP/1.1 100 ")
            assert reader.readline() == b"\r\n"
        yield
        conn.send(payload)
        response = conn.getresponse()
        assert response.status == 401, response.status
        assert json.loads(response.read())["error"]["code"] == "invalid_key"
    finally:
        conn.close()


def exercise(data, admin, op):
    key = issue(admin, op)
    token = key["secret"]
    head(data, token, 200)
    head(data, token + "wrong", 401)
    with uploading(data, token):
        change(admin, op, call(admin, CONFIG, op)["revision"], KEYS + "/" + key["key_id"] + "/settings",
               dict(previous=dict(policy=POLICY, expires_at=None),
                    settings=dict(policy=dict(POLICY, max_inflight=2), expires_at=None),
                    reason="adjust capacity"))
    head(data, token, 200)
    with uploading(data, token):
        call(admin, ADMIN + "/tenants/access", op, dict(tenant="test", enabled=False, reason="pause"))
    head(data, token, 401)
    call(admin, ADMIN + "/tenants/access", op, dict(tenant="test", enabled=True, reason="resume"))
    expiry = int(time.time()) + 2
    expiring = call(admin, KEYS, op, dict(policy=POLICY, tenant_id="test", expires_at=expiry))
    with uploading(data, expiring["secret"]):
        time.sleep(max(0, expiry - time.time() + .1))
    head(data, expiring["secret"], 401)
    with uploading(data, token):
        call(admin, KEYS + "/" + key["key_id"] + "/revoke", op, dict(reason="rotate"))
    head(data, token, 401)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend() as a, backend() as b:
        with gateway(Path(work), {"a": a, "b": b}) as (data, admin, op, _):
            exercise(data, admin, op)
            assert not a.calls and not b.calls
    print("PASS authenticated HEAD, edit, tenant pause, expiry and revoke during upload, zero dispatches")
