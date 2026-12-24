"""Loopback buffer admission. --stress sends full 8 MiB inputs and 32 MiB replies."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import resource
import sys
import tempfile
import time
from unittest.mock import patch

from chat_media import OUTPUT
from core import call, chat, connect, gateway, issue, request
from mock_chat import App, ROUTE, backend

MIB = 1024 * 1024


def configure(registry, routes, bindings):
    registry["capacity_groups"]["shared"] = 16
    offer = registry["deployments"][0]["offerings"][0]
    offer["limits"].update(max_input_bytes=8*MIB, max_inflight=16)
    offer["parameters"] += ["audio", "modalities"]
    offer["features"].append("output_audio")


class Buffers(App):
    def do_POST(self):
        size = int(self.headers["Content-Length"])
        value = json.loads(self.rfile.read(size))
        media = "audio" in value
        kind = "large" if size > MIB else "media" if media else "light"
        self.server.calls.append(kind)
        if kind != "light":
            assert self.server.release.wait(timeout=20)
        payload = dict(object="chat.completion", model=value["model"],
                       choices=[dict(message=dict(role="assistant", content="ok"))])
        raw = json.dumps(payload).encode()
        if media and self.server.stress:
            # Large extension field, including JSON framing exactly 32 MiB.
            prefix = raw[:-1] + b',"data":"'
            raw = prefix + b'x' * (32*MIB - len(prefix) - 2) + b'"}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


def until(test):
    deadline = time.monotonic() + 15
    while not test():
        assert time.monotonic() < deadline, "timed out waiting for capacity"
        time.sleep(0.02)


def upload(url, key, chunked=False):
    conn = connect(url)
    conn.putrequest("POST", ROUTE)
    conn.putheader("Authorization", "Bearer " + key)
    conn.putheader("Content-Type", "application/json")
    if chunked:
        conn.putheader("Transfer-Encoding", "chunked")
    else:
        conn.putheader("Content-Length", str(8*MIB))
    conn.endheaders()
    return conn


def busy(res):
    assert res.status == 503 and json.load(res)["error"]["code"] == "buffer_capacity"


def run(app, url, key, stress):
    size = 8*MIB if stress else 8*MIB - 1024
    big = chat("x" * (size - len(json.dumps(chat("")))))
    audio = chat(**OUTPUT)
    with ThreadPoolExecutor(6) as pool:
        # Fill both budgets concurrently before the mock returns headers.
        large = [pool.submit(request, url, ROUTE, key, big, timeout=30) for _ in range(4)]
        media = [pool.submit(request, url, ROUTE, key, audio, timeout=30) for _ in range(2)]
        try:
            until(lambda: app.calls.count("large") == 4 and app.calls.count("media") == 2)
            for chunked in (False, True):
                conn = upload(url, key, chunked)
                busy(conn.getresponse())
                conn.close()
            assert call(url, ROUTE, key, audio, 503)["error"]["code"] == "buffer_capacity"
            call(url, ROUTE, key, chat())
            assert len(app.calls) == 7 and app.calls[-1] == "light"
        finally:
            app.release.set()
        for future in large:
            conn, res = future.result()
            assert res.status == 200 and json.load(res)["model"] == "a-internal"
            conn.close()
        readers = [future.result() for future in media]
        for _, res in readers:
            assert res.status == 200 and res.getheader("Content-Type") == "application/json"
            assert res.read(1) == b"{"
        if stress:
            busy_key = call(url, ROUTE, key, audio, 503)
            assert busy_key["error"]["code"] == "buffer_capacity"
            assert len(readers[0][1].read()) > 31*MIB
        for conn, res in readers:
            res.close()
            conn.close()
    # Cancelling downstream releases the retained serialized output.
    app.stress = False
    def recovered():
        conn, res = request(url, ROUTE, key, audio)
        res.read()
        conn.close()
        return res.status == 200
    until(recovered)
    # A client that abandons an upload must also release its reservation.
    pending = [upload(url, key, chunked=True) for _ in range(4)]
    time.sleep(.15)
    try:
        extra = upload(url, key)
        busy(extra.getresponse())
        extra.close()
    finally:
        for conn in pending:
            conn.close()
    time.sleep(.15)
    if stress:
        # Exercise the gateway's ten-second read deadline on the same budget.
        pending = [upload(url, key, chunked=True) for _ in range(4)]
        for conn in pending:
            conn.sock.settimeout(15)
            assert conn.getresponse().status == 400
            conn.close()
    conn, res = request(url, ROUTE, key, big, timeout=20)
    assert res.status == 200
    res.read()
    conn.close()


def bounded_offer():
    def capped(registry, routes, bindings):
        configure(registry, routes, bindings)
        registry["deployments"][0]["offerings"][0]["limits"]["max_output_bytes"] = 16

    with tempfile.TemporaryDirectory() as work, backend(handler=Buffers) as app, \
            gateway(Path(work), {"a": app}, extra=capped) as (url, admin, op, _):
        key = issue(admin, op, providers=["a"])["secret"]
        call(url, ROUTE, key, chat(), 502)
        assert app.calls == ["light"]
        row, = call(url, "/api/v1/catalog", key)["offers"]
        assert row["max_output_bytes"] == 16


def constrain():
    limit = 768*MIB
    resource.setrlimit(resource.RLIMIT_AS, (limit, limit))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stress", action="store_true")
    stress = parser.parse_args().stress
    bounded_offer()
    linux = sys.platform.startswith("linux")
    options = dict(preexec_fn=constrain) if linux and stress else {}
    with tempfile.TemporaryDirectory() as work, backend(handler=Buffers) as app, \
            patch.dict(os.environ, TOKIO_WORKER_THREADS="2", MALLOC_ARENA_MAX="2"), \
            gateway(Path(work), {"a": app}, extra=configure, **options) as (url, admin, op, _):
        app.stress = stress
        key = issue(admin, op, providers=["a"], max_inflight=16)["secret"]
        run(app, url, key, stress)
    peak = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss / (1024 if linux else MIB)
    print(f"PASS weighted admission, light traffic, disconnect, peak child RSS {peak:.1f} MiB")
