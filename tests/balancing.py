"""Live admission, selection previews and conversation affinity on loopback."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile
from unittest.mock import patch
from uuid import uuid4

from activation import CONFIG, change
from core import ADMIN, PLAN, PREVIEW, call, chat, gateway, issue, request, wait_until
from mock_chat import ROUTE, backend
from nodes import A, EDIT


def exercise(root, a, b, same_provider):
    def configure(registry, routes, bindings):
        registry["capacity_groups"]["shared"] = 8
        left, right = registry["deployments"]
        if same_provider:
            right["provider"] = left["provider"]
        for node in (left, right):
            node["offerings"][0]["limits"]["max_inflight"] = 6
        if not same_provider:
            left["offerings"][0]["limits"]["max_inflight"] = 2

    rules = root / "sharing.json"
    rules.write_text(json.dumps({"affinity": True}))
    with patch.dict(os.environ, ZATO_SHARING_FILE=str(rules)), gateway(
            root, {"a": a, "b": b}, extra=configure) as (data, admin, op, _):
        if same_provider:
            revision = call(admin, CONFIG, op)["revision"]
            change(admin, op, revision, A, dict(EDIT, max_inflight=2, timeout_secs=30))
        grant = issue(admin, op, max_inflight=10)
        key = grant["secret"]
        plan = dict(PLAN, key_id=grant["key_id"])

        def preview():
            return call(admin, PREVIEW, op, plan)["selected"]

        def selected(headers=None, **controls):
            return call(data, ROUTE, key, chat(provider=controls), headers=headers)["model"]

        for node in "abababab":
            assert preview() == preview() == node + ".chat"
            assert selected() == node + "-internal"

        def pause(headers=None):
            return request(data, ROUTE, key, chat("pause", stream=True), headers)

        def active():
            return [n["inflight"] for n in call(admin, ADMIN + "/deployments", op)]

        streams = []
        def finish():
            a.release.set()
            b.release.set()
            for conn, response in streams:
                try:
                    assert response.status == 200 and b"[DONE]" in response.read()
                finally:
                    conn.close()
            streams.clear()
            wait_until(lambda: active() == [0, 0])
            a.release.clear()
            b.release.clear()

        conversation = {"X-Zato-Conversation": str(uuid4())}
        sticky = selected(conversation)
        try:
            streams.append(pause(conversation))
            assert selected(conversation) == sticky
            assert selected() != sticky
            if not same_provider:
                assert selected(order=["a"]) == "a-internal"
                assert selected({"X-Zato-Provider": "a"}) == "a-internal"
                assert selected(only=["b"]) == "b-internal"
            assert selected({"X-Zato-Deployment": "a-01"}) == "a-internal"
        finally:
            finish()

        try:
            with ThreadPoolExecutor(4) as pool:
                streams.extend(pool.map(pause, [None] * 4))
                assert active() == [1, 3], active()
                streams.extend(pool.map(pause, [None] * 4))
            assert active() == [2, 6]
            assert preview() is None
            before = len(a.calls), len(b.calls)
            call(data, ROUTE, key, chat(), 503)
            assert before == (len(a.calls), len(b.calls))
        finally:
            finish()


if __name__ == "__main__":
    for replica in (False, True):
        with tempfile.TemporaryDirectory() as work, backend() as a, backend() as b:
            exercise(Path(work), a, b, replica)
    print("PASS idle rotation, previews, 2:6 capacity, parallel admission, pins, order and affinity")
