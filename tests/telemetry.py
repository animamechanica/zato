"""Private node discovery, status scope and anonymous Prometheus samples."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import tempfile
import time
from unittest.mock import patch

from core import ADMIN, CONSOLE, call, chat, gateway, issue, wait_until
from mock_chat import App, ROUTE, backend


class Window(App):
    def do_GET(self):
        if self.path != "/v1/status":
            return super().do_GET()
        self.server.probes.append(self.path)
        if self.headers.get("Authorization") != "Bearer " + self.server.token:
            self.send_response(401)
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(dict(active_requests=1, requests=[
            dict(status=200, elapsed_ms=120, key_id="hidden-key", id="hidden-id"),
            dict(status=500, elapsed_ms=510, endpoint="hidden-path"),
            dict(status=200, elapsed_ms=100),
            dict(status=None, elapsed_ms=None)])).encode())


class Metrics(App):
    def do_GET(self):
        if self.path != "/metrics":
            return super().do_GET()
        self.server.probes.append(self.path)
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'''# TYPE batch_capacity gauge
batch_capacity 42
work_total 1500
# TYPE user count
work_total{tenant="hidden-label"} 123
''')


@contextmanager
def stack(root):
    with backend(handler=Window) as a, backend(handler=Metrics) as b, backend() as c:
        a.token = secrets.token_hex(24)
        secret = root / 'synthetic.key'
        secret.write_text(a.token)
        pin = dict(deployment='a-01', origin=f'http://127.0.0.1:{a.server_port}',
                   ip='127.0.0.1', bearer_file=str(secret), allow_loopback_bearer=True)
        pins = root / "origins.json"
        pins.write_text(json.dumps([pin]))

        def configure(registry, routes, bindings):
            registry["deployments"][0]["auth"] = dict(mode="file", ref="file:" + str(secret))

        with patch.dict(os.environ, ZATO_ORIGINS=str(pins)), gateway(
                root, {"a": a, "b": b, "c": c}, extra=configure) as (data, admin, op, log):
            from activation import change
            config = call(admin, CONSOLE, op)["logging"]
            assert not config["node_history"]
            change(admin, op, config["revision"], ADMIN + "/logging",
                   dict(local=False, otel=False, node_history=True))

            def nodes():
                view = call(admin, CONSOLE, op)
                assert a.token not in json.dumps(view) and "hidden-" not in json.dumps(view)
                return {n["id"]: n for n in view["nodes"]}

            wait_until(lambda: sum("telemetry" in n for n in nodes().values()) == 2)
            result = nodes()
            assert all(n["app"] == "test" and n["state"] == "ready" for n in result.values())
            assert result["a-01"]["telemetry"]["values"] == dict(
                active=1, records=4, completed=3, errors=1, timed=3, p50_ms=120, p95_ms=510)
            assert result["b-01"]["telemetry"]["series"] == dict(batch_capacity=42, work_total=1500)
            assert "telemetry" not in result["c-01"]
            assert not any(n.get("gufo") for n in result.values())
            assert call(admin, ADMIN + "/analytics", op, dict(hours=1, group="node"))["total"]["requests"] == 0
            time.sleep(5.2)
            wait_until(lambda: len(call(admin, ADMIN + "/analytics", op,
                                        dict(hours=1, group="node"))["node_history"]) == 2)
            yield data, admin, op, (a, b, c)
            assert a.token not in log.read_text() and "hidden-" not in log.read_text()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, stack(Path(temp)) as (data, admin, op, servers):
        a, b, c = servers
        time.sleep(5.2)
        assert a.probes.count("/metrics") == 1 and a.probes.count("/v1/status") >= 2
        assert b.probes.count("/metrics") >= 2 and "/v1/status" not in b.probes
        assert c.probes.count("/metrics") == c.probes.count("/v1/status") == 1
        assert not any("/props" in s.probes or s.calls for s in servers)
        query = dict(hours=24, group="node", filters={"tenant":"absent"})
        view = call(admin, ADMIN + "/analytics", op, query)
        assert not view["total"]["requests"] and not view["node_dropped"]
        assert set(view["node_history"]) == {"a-01", "b-01"}
        metrics = view["node_history"]["a-01"]["metrics"]
        assert sum(p[2] for p in metrics["records"] if p) >= 2
        assert all(p[0] == 4 and p[1] == 4 for p in metrics["records"] if p)
        assert all(abs(p[0] - 1/3) < 1e-8 for p in metrics["error_ratio"] if p)
        assert all(p is None for p in metrics["active"][:-2])
        assert "prom.batch_capacity" in view["node_history"]["b-01"]["metrics"]
        assert "rate.work_total" in view["node_history"]["b-01"]["metrics"]
        query["filters"] = {"node":"b-01"}
        assert set(call(admin, ADMIN + "/analytics", op, query)["node_history"]) == {"b-01"}
        for path in Path(temp).glob("control.db.history.db*"):
            assert b"hidden-" not in path.read_bytes() and a.token.encode() not in path.read_bytes()
        key = issue(admin, op, providers=["c"])["secret"]
        call(data, ROUTE, key, chat())
    print("PASS automatic status and metrics, authorization, privacy, cached discovery and backoff")
