"""Exercise opt-in storage and OTLP delivery against disposable loopback servers."""
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile

from activation import change
from analytics import Counters, QUERY, REPLY, REPORT
from core import ADMIN, CONSOLE, MARKER, call, chat, issue, request, wait_until
from mock_chat import App, BIN, ROUTE, backend, bundle

LOGGING = ADMIN + "/logging"
ERROR = "private-collector-error"
CLIENT_IP = "192.0.2.33"


@contextmanager
def serve(root, db, env):
    with subprocess.Popen([BIN, "serve", root, db, "0", "0"], env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            info = json.loads(proc.stdout.readline())
            yield info["admin"], info["data"]
        finally:
            proc.kill()
            _, stderr = proc.communicate(timeout=5)
        assert not stderr, "gateway wrote to stderr without opt-in"


class Collector(App):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        mode = self.server.mode
        self.server.calls.append((self.path, self.headers, body))
        if mode == "hold":
            self.server.release.wait(timeout=5)
        reply = {
            "partial": {"partialSuccess": {"rejectedLogRecords": "1", "errorMessage": ERROR}},
            "failed": {"message": ERROR},
        }.get(mode, {})
        self.send_response(503 if mode == "failed" else 200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(reply).encode())


def verify_delivery(calls, ids, key_id, bearer, private):
    received = []
    for path, headers, raw in calls:
        assert path == "/v1/logs" and headers["Content-Type"] == "application/json"
        assert headers.get_all("Authorization") == ["Bearer " + bearer]
        assert not any(h in headers for h in ("Cookie", "X-Request-ID", "X-Forwarded-For"))
        assert all(value.encode() not in raw for value in private + ["127.0.0.1"])
        resource, = json.loads(raw)["resourceLogs"]
        assert resource["resource"]["attributes"] == [
            {"key": "service.name", "value": {"stringValue": "zato"}}]
        scope, = resource["scopeLogs"]
        for record in scope["logRecords"]:
            assert record["body"] == {"stringValue": "zato.request.finished"}
            assert int(record["timeUnixNano"]) > 0 and record["severityText"] == "INFO"
            attrs = {item["key"]: item["value"] for item in record["attributes"]}
            assert attrs["key_id"] == {"stringValue": key_id}
            assert attrs["tenant"] == {"stringValue": "test"}
            assert attrs["code"] == {"intValue": "200"}
            if not received:
                assert attrs["usage.gufo.cache_hit"] == {"boolValue": True}
                assert attrs["usage.input_cache_read"] == {"intValue": "20"}
            received.append(attrs["id"]["stringValue"])
    assert received == ids


def test(root, app, sink, other):
    bundle(root, {"a": app})
    db = root / "control.db"
    history = root / "control.db.history.db"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ZATO_", "OTEL_"))}
    env["ZATO_MASTER_KEY"] = secrets.token_hex(32)
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    bearer = secrets.token_hex(32)
    auth_file = root / "collector.token"
    auth_file.write_text(bearer + "\n")
    auth_file.chmod(0o600)
    sink.mode = other.mode = "ok"
    requests = 0

    def read():
        return call(admin, CONSOLE, op)

    def options():
        return read()["logging"]

    def configure(local, otel):
        before = options()["revision"]
        result = change(admin, op, before, LOGGING, dict(local=local, otel=otel))
        assert result == options() and result["revision"] == before + 1
        assert result["local"] is local and result["otel"] is otel
        return result

    def disk():
        with closing(sqlite3.connect(history)) as sql:
            return [json.loads(body) for body, in sql.execute("SELECT body FROM requests")]

    def send(prompt=MARKER):
        nonlocal requests
        wait_until(lambda: read()["nodes"][0]["state"] == "ready")
        conn, response = request(data, ROUTE, token, chat(prompt), {"X-Forwarded-For": CLIENT_IP})
        with closing(conn):
            assert response.status == 200 and REPLY.encode() in response.read()
            rid = response.headers["X-Request-ID"]
        wait_until(lambda: any(r["id"] == rid for r in read()["requests"]))
        requests += 1
        return rid

    def counted():
        wait_until(lambda: call(admin, REPORT, op, QUERY)["total"]["requests"] == requests)

    enable = dict(local=False, otel=True)
    with serve(root, db, env) as (admin, data):
        key = issue(admin, op, providers=["a"])
        token = key["secret"]
        initial = dict(available=True, node_history=False, revision=1, local=False, otel=False, stderr=False,
                       destination=None, sent=0, dropped=0, failed_batches=0)
        assert options() == initial
        change(admin, op, 1, LOGGING, enable, 400)
        assert options() == initial

    private = [MARKER, REPLY, ERROR, CLIENT_IP, "client-cookie", "untrusted", "private_metric",
               bearer, token, op, env["ZATO_MASTER_KEY"]]
    endpoint = f"http://127.0.0.1:{sink.server_port}/v1/logs"
    env.update(ZATO_OTLP_LOGS_ENDPOINT=endpoint, ZATO_OTLP_BEARER_FILE=str(auth_file))
    with serve(root, db, env) as (admin, data):
        change(admin, token, 1, LOGGING, enable, 401)
        change(data, op, 1, LOGGING, enable, 404)
        call(admin, LOGGING, op, enable, 428)
        for bad in (dict(local=True), dict(otel=True), dict(enable, local=1),
                    dict(enable, otel="true"), dict(enable, destination=endpoint)):
            change(admin, op, 1, LOGGING, bad, 400)
        assert options() == dict(initial, revision=2, destination=endpoint)
        change(admin, op, 1, LOGGING, enable, 412)
        send()
        counted()
        assert disk() == []
        local = configure(True, False)
        change(admin, op, 1, LOGGING, enable, 412)
        assert options() == local
        rid = send()
        counted()
        row, = disk()
        assert row["id"] == rid and not sink.calls
        assert all(value not in json.dumps(row) for value in private)

    with serve(root, db, env) as (admin, data):
        assert options() == local and read()["requests"] == [row]
        configure(False, True)
        assert disk() == [] and read()["requests"] == [row]

        # While an export is in flight, Chat and settings must still work.
        sink.mode = "hold"
        exported = [send("hit")]
        wait_until(lambda: len(sink.calls) == 1)
        send()
        configure(False, False)
        send()
        configure(False, True)
        # Two fresh records in the next batch. Only one should be rejected.
        exported.extend([send(), send()])
        sink.mode = "partial"
        sink.release.set()
        wait_until(lambda: options()["failed_batches"] == 1)
        assert options()["sent"] == 2 and options()["dropped"] == 2
        assert len(sink.calls) == 2

        sink.mode = "failed"
        exported.append(send())
        wait_until(lambda: options()["failed_batches"] == 2)
        assert options()["dropped"] == 3 and options()["sent"] == 2
        counted()
        assert disk() == []
        sink.mode = "ok"
        configure(True, True)
        exported.append(send())
        wait_until(lambda: options()["sent"] == 3)
        counted()
        last, = disk()
        assert last["id"] == exported[-1]
        saved = options()
        assert all(value not in json.dumps(read()) for value in private)

    with serve(root, db, env) as (admin, data):
        assert options() == dict(saved, sent=0, dropped=0, failed_batches=0)
        assert read()["requests"] == [last]
        exported.append(send())
        wait_until(lambda: options()["sent"] == 1)
        counted()
        verify_delivery(sink.calls, exported, key["key_id"], bearer, private)

    destination = f"http://127.0.0.1:{other.server_port}/v1/logs"
    env["ZATO_OTLP_LOGS_ENDPOINT"] = destination
    with serve(root, db, env) as (admin, data):
        assert options() == dict(initial, local=True, destination=destination,
                                 revision=saved["revision"] + 1)
        change(admin, op, saved["revision"], LOGGING, enable, 412)
        send()
        counted()
        assert len(disk()) == 3 and not other.calls
        configure(False, True)
        fresh = send("hit")
        wait_until(lambda: options()["sent"] == 1)
        verify_delivery(other.calls, [fresh], key["key_id"], bearer, private)
        configure(False, False)
        send()
        counted()
        assert disk() == [] and len(read()["requests"]) == 5

    with serve(root, db, env) as (admin, data):
        assert not read()["requests"] and not options()["local"] and not options()["otel"]
        counted()
        assert len(other.calls) == 1 and len(sink.calls) == 5


if __name__ == "__main__":
    with (tempfile.TemporaryDirectory() as temp, backend(handler=Counters) as app,
          backend(handler=Collector) as sink, backend(handler=Collector) as other):
        test(Path(temp), app, sink, other)
    print("PASS logging opt-in, revisions, privacy, OTLP loss and recovery, restart, no replay")
