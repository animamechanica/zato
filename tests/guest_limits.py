"""Check actual upstream bodies and concurrent admission across rotated keys."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile
from threading import Barrier
from unittest.mock import patch

from core import (
    CONSOLE,
    KEYS,
    POLICY,
    ROUTE,
    backend,
    call,
    chat,
    gateway,
    issue,
    request,
    wait_until,
)
from mock_chat import App
from text import REPLY, RESPONSES, Text, text


def offers(registry, routes, bindings):
    text(registry, routes, bindings)
    registry["capacity_groups"]["shared"] = 2
    chat_offer, reply, _ = registry["deployments"][0]["offerings"]
    chat_offer["domains"]["max_tokens"]["max"] = 1024
    reply["domains"] = {"max_output_tokens": {"min": 1, "max": 1024}}


def race(data, admin, op, app, token):
    second = issue(admin, op, providers=["a"])["secret"]
    neighbor = call(
        admin,
        KEYS,
        op,
        dict(tenant_id="neighbor", expires_at=None, policy=dict(POLICY, providers=["a"])),
    )["secret"]
    barrier = Barrier(2)

    def start(key):
        barrier.wait(timeout=3)
        return request(data, ROUTE, key, chat("cancel", stream=True))

    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(start, [token, second]))
    (active, stream), (blocked, error) = sorted(results, key=lambda pair: pair[1].status)
    assert stream.status == 200 and stream.readline().startswith(b"data:")
    assert error.status == 429 and json.load(error)["error"]["code"] == "tenant_limit"
    blocked.close()
    call(data, ROUTE, neighbor, chat())
    stream.close()
    active.close()
    wait_until(app.cancelled.is_set)
    for key in [token, second]:
        call(data, ROUTE, key, chat())


def check(handler, path, body, field, policy):
    with tempfile.TemporaryDirectory() as work, backend(handler=handler) as app:
        root = Path(work)
        rules = root / "sharing.json"
        rules.write_text(json.dumps({"tenants": {"test": {"parallel": 1, "output": 512}}}))
        with (
            patch.dict(os.environ, ZATO_SHARING_FILE=str(rules)),
            gateway(root, {"a": app}, extra=offers) as (data, admin, op, _),
        ):
            token = issue(admin, op, providers=["a"], **policy)["secret"]
            for value in (None, 1, 512, 513):
                payload = body.copy()
                payload.pop(field, None)
                if value is not None:
                    payload[field] = value
                before = len(app.calls)
                if value == 513:
                    err = call(data, path, token, payload, 400)
                    assert err["error"]["code"] == "output_limit"
                    assert len(app.calls) == before
                else:
                    call(data, path, token, payload)
                    assert len(app.calls) == before + 1
                    assert app.calls[-1][2][field] == (512 if value is None else value)
                    row = call(admin, CONSOLE, op)["requests"][0]
                    assert row["output_limit"] == (512 if value is None else value)
                    assert row["usage"]["completion_tokens"] == 4
                    assert row["output_limit_exceeded"] is (value == 1)
            if path == ROUTE:
                race(data, admin, op, app, token)


if __name__ == "__main__":
    check(App, ROUTE, chat(), "max_tokens", {})
    check(
        Text,
        RESPONSES,
        REPLY,
        "max_output_tokens",
        dict(operations=["llm.responses"], models=["demo/respond@r1"]),
    )
    print("PASS Chat and Responses bounds, two-key race, neighbor and SSE disconnect")
