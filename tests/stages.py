"""End-to-end diagnostics and compressed request bounds on a disposable gateway."""
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
import gzip
import http.client
import json
from pathlib import Path
import tempfile
import time
import zlib

import brotli

from buffers import Buffers, configure
from core import ADMIN, CONSOLE, MARKER, call, chat, connect, gateway, issue, request, wait_until
from mock_chat import ALIAS, MODEL, ROUTE, App, backend
from text import EMBED, REPLY, RESPONSES, VECTOR, Text, text


class Pooled(App):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.close_connection = True
        self.send_response(200)
        self.send_header("Connection", "close")
        self.end_headers()

    def stream(self, *args):
        self.close_connection = True
        super().stream(*args)


def negotiated(data, admin, op, key, app, row):
    for accept, expected in (("br, gzip", "br"), ("br;q=0.1, GZip;q=0.8", "gzip"),
                             ("*;q=1, br;q=0", "gzip"), ("br;q=0, gzip;q=0", None),
                             ("identity;q=1, gzip;q=0.4", None), ("", None)):
        for url, path, token, body in [(data, ROUTE, key, chat()), (admin, CONSOLE, op, None)]:
            conn, res = request(url, path, token, body, {"Accept-Encoding": accept})
            with closing(conn):
                wire = res.read()
                assert res.status == 200 and res.getheader("Content-Encoding") == expected
                assert "Accept-Encoding" in res.getheader("Vary")
                if res.getheader("Content-Length"):
                    assert int(res.getheader("Content-Length")) == len(wire)
                decoded = {"br": brotli.decompress, "gzip": gzip.decompress, None: bytes}[expected](wire)
                assert ("choices" if body else "nodes") in json.loads(decoded)
                if body:
                    entry = row()
                    assert entry.get("response_encoding") == expected
                    if expected:
                        assert entry["wire_output_bytes"] == len(wire)
                        assert "compress" in entry["stage_ms"]
                    assert app.calls[-1][1].get("Accept-Encoding", "identity") == "identity"
    before = len(app.calls)
    conn, res = request(data, ROUTE, key, chat(), {"Accept-Encoding": "identity;q=0, *;q=0"})
    with closing(conn):
        assert res.status == 406 and len(app.calls) == before
    conn, res = request(admin, ADMIN + "/console/session", op, {},
                        {"Accept-Encoding": "br, gzip", "X-Zato-Console": "1"})
    with closing(conn):
        assert res.status == 200 and not res.getheader("Content-Encoding")
        res.read()
    conn, res = request(admin, ADMIN + "/keys", op, {}, {"Accept-Encoding": "br, identity;q=0"})
    with closing(conn):
        assert res.status == 406
    for coding in ("br", "gzip"):
        # The fixture cannot send its second event until we decode the first.
        app.release.clear()
        conn, res = request(data, ROUTE, key, chat("pause", stream=True),
                            {"Accept-Encoding": coding}, timeout=3)
        with closing(conn):
            assert res.status == 200 and res.getheader("Content-Encoding") == coding
            assert res.getheader("X-Accel-Buffering") == "no" and not res.getheader("Content-Length")
            decoder = brotli.Decompressor() if coding == "br" else zlib.decompressobj(31)
            decompress = decoder.process if coding == "br" else decoder.decompress
            try:
                first = res.read1(65536)
                start = decompress(first)
                assert "ёж" in json.loads(start.removeprefix(b"data: "))["choices"][0]["delta"]["content"]
            finally:
                app.release.set()
            rest = res.read()
            payload = start + decompress(rest)
            assert (decoder.is_finished() if coding == "br" else decoder.eof)
            assert payload.endswith(b"data: [DONE]\r\n\r\n")
            entry = row()
            assert entry["sse_events"] == 2 and entry["outcome"] == "ok"
            assert entry["output_bytes"] == len(payload)
            assert entry["wire_output_bytes"] == len(first) + len(rest)
            assert entry["response_encoding"] == coding and "compress" in entry["stage_ms"]


def run():
    with tempfile.TemporaryDirectory() as work, backend(handler=Pooled) as app, \
            gateway(Path(work), {"a": app}) as (data, admin, op, log):
        key = issue(admin, op, providers=["a"])["secret"]

        def row():
            return call(admin, CONSOLE, op)["requests"][0]

        def send(raw, status, encoding="gzip", slow=False):
            conn = connect(data)
            try:
                conn.putrequest("POST", ROUTE)
                conn.putheader("Authorization", "Bearer " + key)
                conn.putheader("Content-Type", "application/json")
                for coding in encoding.split("|"):
                    conn.putheader("Content-Encoding", coding)
                conn.putheader("Content-Length", str(len(raw)))
                conn.endheaders(raw[:-1] if slow else raw)
                if slow:
                    time.sleep(.06)
                    conn.send(raw[-1:])
                res = conn.getresponse()
                res.read()
                assert res.status == status, (res.status, status)
            finally:
                conn.close()
            return row()

        raw = json.dumps(chat(MARKER * 90, provider={"only": ["a"]})).encode()
        packed = gzip.compress(raw)
        first = send(packed, 200, "GZip", slow=True)
        assert first["encoding"] == "gzip" and first["wire_bytes"] == len(packed)
        assert first["input_bytes"] == len(raw) and first["dialed"], first
        stages = first["stage_ms"]
        assert {"auth", "inflate", "parse", "routing", "serialize", "connect",
                "headers", "body", "response"} <= stages.keys(), first
        assert stages["upload"] >= 35 and stages["upload"] > first["gateway_ms"]
        assert abs(stages["headers"] + stages["body"] - first["upstream_ms"]) < .003
        _, headers, payload = app.calls[0]
        assert not headers.get("Content-Encoding") and not headers.get("Authorization")
        assert payload["messages"] == json.loads(raw)["messages"] and "provider" not in payload
        warm = send(packed, 200)
        assert not warm["dialed"] and "connect" not in warm["stage_ms"], warm
        for bad in (b"bad", packed[:-1], packed + b"x", packed * 2,
                    packed[:-8] + bytes(8)):
            assert send(bad, 400)["failure"] == "gzip_decode"
        for coding in ("deflate", "gzip, gzip", "gzip|gzip"):
            send(packed, 400, coding)
        too_big = send(gzip.compress(json.dumps(chat("z" * 4100)).encode()), 413)
        assert too_big["rejected"] == [["input_size", "a-01"]], too_big
        assert (too_big["model"], too_big["resolved"]) == (ALIAS, MODEL)
        assert send(gzip.compress(b" " * (2**23 + 1)), 413)["failure"] == "input_size"
        assert len(app.calls) == 2

        def totals():
            return call(admin, ADMIN + "/analytics", op, dict(hours=1, group="key_id"))["total"]

        wait_until(lambda: totals()["requests"] == 12)
        total = totals()
        assert total["failure_counts"]["gzip_decode"] == 5, total
        assert total["failure_counts"]["input_size"] == 2
        upload = total["stages"]["upload"]
        assert upload["samples"] >= 2 and upload["p50_ms"] <= upload["p95_ms"] <= upload["p99_ms"]
        assert total["stages"]["connect"]["samples"] == 1

        br = brotli.compress(json.dumps(chat("brotli-test", stream=True)).encode(), quality=4)
        streamed = send(br, 200, "BR")
        assert streamed["outcome"] == "ok" and streamed["sse_events"] == 2
        assert streamed["encoding"] == "br" and streamed["wire_bytes"] == len(br)
        assert streamed["input_bytes"] == len(json.dumps(chat("brotli-test", stream=True)))
        assert "inflate" in streamed["stage_ms"]
        _, headers, payload = app.calls[-1]
        assert not headers.get("Content-Encoding") and not headers.get("Authorization")
        assert payload["messages"] == chat("brotli-test")["messages"]
        for bad in (packed, br[:-1], br + b"x", br * 2):
            assert send(bad, 400, "br")["failure"] == "br_decode"
        for coding in ("gzip, br", "br|gzip", "br|br"):
            send(br, 400, coding)
        bomb = brotli.compress(b" " * (2**23 + 1), quality=4)
        assert send(bomb, 413, "br")["failure"] == "input_size"
        assert len(app.calls) == 3
        wait_until(lambda: totals()["failure_counts"].get("br_decode") == 4)
        negotiated(data, admin, op, key, app, row)

        done = send(gzip.compress(json.dumps(chat(stream=True)).encode()), 200)
        assert done["outcome"] == "ok" and done["sse_events"] == 2
        assert done["sse_full_parse"] <= done["sse_events"]
        conn, res = request(data, ROUTE, key, chat("partial", stream=True), {"Accept-Encoding":"gzip"})
        assert res.status == 200 and zlib.decompressobj(31).decompress(res.read1(4096)).startswith(b"data:")
        app.release.set()
        try:
            res.read()
        except http.client.IncompleteRead:
            pass
        else:
            raise AssertionError("truncated stream")
        conn.close()
        lost = row()
        assert lost["failure"] == "missing_terminal" and lost["upstream_status"] == 200
        assert "downstream" in lost["stage_ms"] and lost["outcome"] == "incomplete"
        conn, res = request(data, ROUTE, key, chat("cancel", stream=True), {"Accept-Encoding":"br"})
        assert res.status == 200 and brotli.Decompressor().process(res.read1(4096)).startswith(b"data:")
        res.close()
        conn.close()
        wait_until(lambda: row().get("failure") == "downstream_closed")
        info = log.read_text() + json.dumps(call(admin, CONSOLE, op)["requests"])
        assert all(marker not in info for marker in (MARKER, key, op))
    with tempfile.TemporaryDirectory() as work, backend(handler=Text) as app, \
            gateway(Path(work), {"a": app}, extra=text) as (data, admin, op, _):
        key = issue(admin, op, providers=["a"], models=["demo/embed@r1", "demo/respond@r1"],
                    operations=["text.embed", "llm.responses"])["secret"]
        for path, body in [(EMBED, VECTOR), (RESPONSES, REPLY)]:
            packed = gzip.compress(json.dumps(body).encode())
            with closing(connect(data)) as conn:
                conn.request("POST", path, packed, {"Authorization": "Bearer " + key,
                             "Content-Type": "application/json", "Content-Encoding": "gzip"})
                response = conn.getresponse()
                assert response.status == 200 and json.loads(response.read())["model"]
            assert app.calls[-1][2]["input"] == body["input"]
        for coding, decompress in (("gzip", gzip.decompress), ("br", brotli.decompress)):
            conn, res = request(data, RESPONSES, key, dict(REPLY, stream=True), {"Accept-Encoding": coding})
            with closing(conn):
                assert res.status == 200 and res.getheader("Content-Encoding") == coding
                assert b"response.completed" in decompress(res.read())
    # Four resident 2 MiB inputs must fit even though the temporary wire
    # and decode reservations for four parallel uploads would exceed 32 MiB.
    with tempfile.TemporaryDirectory() as work, backend(handler=Buffers) as app, \
            gateway(Path(work), {"a": app}, extra=configure) as (data, admin, op, _):
        key = issue(admin, op, providers=["a"], max_inflight=8)["secret"]
        packed = gzip.compress(json.dumps(chat("x" * 2**21)).encode(), compresslevel=1)

        def upload():
            with closing(connect(data, timeout=16)) as conn:
                conn.request("POST", ROUTE, packed, {"Authorization": "Bearer " + key,
                             "Content-Type": "application/json", "Content-Encoding": "gzip"})
                response = conn.getresponse()
                response.read()
                return response.status

        with ThreadPoolExecutor(4) as pool:
            jobs = []
            try:
                for i in range(4):
                    jobs.append(pool.submit(upload))
                    wait_until(lambda: len(app.calls) == i+1 or jobs[-1].done())
                    assert len(app.calls) == i+1
            finally:
                app.release.set()
            assert all(job.result() == 200 for job in jobs)
    print("ok  gzip and Brotli caps, projection, cold/warm timing, stage rollups, SSE disconnects, privacy")


if __name__ == "__main__":
    run()
