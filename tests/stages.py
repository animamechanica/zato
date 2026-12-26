"""End-to-end diagnostics and compressed request bounds on a disposable gateway."""
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
import gzip
import http.client
import json
from pathlib import Path
import tempfile
import time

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
        for coding in ("br", "gzip, gzip", "gzip|gzip"):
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

        done = send(gzip.compress(json.dumps(chat(stream=True)).encode()), 200)
        assert done["outcome"] == "ok" and done["sse_events"] == 2
        assert done["sse_full_parse"] <= done["sse_events"]
        conn, res = request(data, ROUTE, key, chat("partial", stream=True))
        assert res.status == 200 and res.readline().startswith(b"data:")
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
        conn, res = request(data, ROUTE, key, chat("cancel", stream=True))
        assert res.status == 200 and res.readline().startswith(b"data:")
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
    print("ok  gzip caps, projection, cold/warm timing, stage rollups, SSE disconnects, privacy")


if __name__ == "__main__":
    run()
