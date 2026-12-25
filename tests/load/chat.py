"""Chat latency against a loopback-only upstream. Run after cargo build --release."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from multiprocessing import Pipe, Process
import os
from pathlib import Path
import platform
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time

import psutil
import results

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mock_chat
from core import ADMIN, call, chat, connect, issue, wait_until
from mock_chat import ALIAS, ROOT, ROUTE, USAGE

BIN = Path(os.environ.get("ZATO_BENCH_BIN", ROOT / "target/release/zato")).resolve()
CLIENTS, WARM, SAMPLES = 8, 100, 1000
MODEL = "a-internal"
DIRECT = "/engine/chat"
ANSWER = json.dumps({"model": MODEL, "usage": USAGE, "object": "chat.completion",
                     "choices": [{"index": 0, "finish_reason": "stop",
                                  "message": {"role": "assistant", "content": "ok"}}]}).encode()
EVENT = b"data: " + json.dumps({"object": "chat.completion.chunk", "model": MODEL, "usage": USAGE, "choices": [
    {"index": 0, "delta": {"content": "ok"}, "finish_reason": "stop"}]}).encode() + b"\n\n"


class Upstream(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True

    def log_message(self, *args):
        pass

    def reply(self, body, kind):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", kind)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply(b"ok", "text/plain")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.path == DIRECT and body["model"] == MODEL
        if body.get("stream"):
            self.reply(EVENT + b"data: [DONE]\n\n", "text/event-stream")
        else:
            self.reply(ANSWER, "application/json")


class TestServer(ThreadingHTTPServer):
    # Accept both the group of fresh clients and the router's connection pool.
    request_queue_size = 64


def upstream(pipe):
    with TestServer(("127.0.0.1", 0), Upstream) as httpd:
        pipe.send(httpd.server_port)
        httpd.serve_forever()


def configure(registry):
    registry["capacity_groups"]["shared"] = 32
    registry["deployments"][0]["offerings"][0]["limits"]["max_inflight"] = 32


@contextmanager
def router(root, stderr, *, refused_port=None, **policy):
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_STDERR_LOGS="1")
    env.pop("ZATO_OTLP_LOGS_ENDPOINT", None)
    env.pop("ZATO_OTLP_BEARER_FILE", None)
    if refused_port:
        env["ZATO_OTLP_LOGS_ENDPOINT"] = f"http://127.0.0.1:{refused_port}/v1/logs"
    env.pop("ZATO_ORIGINS", None)
    db = root / "state.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    cores = env.pop("ZATO_BENCH_CPUS", None)
    prefix = ["taskset", "-c", cores] if cores else []
    proc = subprocess.Popen([*prefix, BIN, "serve", root, db, "0", "0"], env=env,
                            stdout=subprocess.PIPE, stderr=stderr)
    try:
        info = json.loads(proc.stdout.readline())
        admin = info["admin"]
        wait_until(lambda: call(admin, ADMIN + "/deployments", op)[0]["state"] == "ready")
        key = issue(admin, op, providers=["a"], max_inflight=32, **policy)["secret"]
        yield proc, info["data"], key, admin, op
    finally:
        proc.terminate()
        proc.wait(timeout=4)
        proc.stdout.close()
        if proc.stderr:
            proc.stderr.close()


def client(url, key, stream, count, barrier):
    payload = chat("", model=ALIAS if key else MODEL, stream=stream)
    payload["messages"][0]["content"] = "x" * (1024 - len(json.dumps(payload)))
    body = json.dumps(payload).encode()
    assert len(body) == 1024
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Authorization"] = "Bearer " + key
    conn = connect(url, timeout=5)
    results = []
    try:
        conn.connect()
        conn.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        barrier.wait(timeout=5)
        for _ in range(count):
            start = time.perf_counter_ns()
            conn.request("POST", ROUTE if key else DIRECT, body, headers)
            res = conn.getresponse()
            assert res.status == 200, (res.status, res.getheader("X-Request-ID"))
            if stream:
                first = res.readline() + res.readline()
                assert first == EVENT, (len(first), first[:80], res.getheader("X-Request-ID"))
                results.append(time.perf_counter_ns() - start)
                assert res.read().strip() == b"data: [DONE]"
            else:
                raw = res.read()
                results.append(time.perf_counter_ns() - start)
                assert json.loads(raw)["choices"][0]["message"]["content"] == "ok"
    finally:
        conn.close()
    return results


def measure(url, key, stream, process, count=SAMPLES, worker=client):
    def cpu():
        usage = process.cpu_times()
        return usage.user + usage.system

    peak_rss = peak_fd = 0
    data = []
    with ThreadPoolExecutor(CLIENTS) as pool:
        barrier = threading.Barrier(CLIENTS)
        start = cpu()
        started = time.perf_counter()
        futures = [pool.submit(worker, url, key, stream, len(range(i, count, CLIENTS)),
                               barrier) for i in range(CLIENTS)]
        while True:
            peak_rss = max(peak_rss, process.memory_info().rss)
            peak_fd = max(peak_fd, process.num_fds())
            if all(f.done() for f in futures):
                break
            time.sleep(.01)
        elapsed = time.perf_counter() - started
        used = cpu() - start
        for future in futures:
            data.extend(future.result())
    assert len(data) == count
    data.sort()
    percentiles = [round(data[count * p // 100 - 1] / 1e6, 3) for p in (50, 95, 99)]
    return dict(ms=percentiles, cpu_s=round(used, 3), rss_MiB=round(peak_rss / 2**20, 1),
                fds=peak_fd, wall_s=round(elapsed, 4))


def compare(root, app, cases):
    with tempfile.TemporaryFile() as logs, router(root, logs) as (proc, url, key, admin, op):
        for stream in (False, True):
            for address, credential, pid in [(f"http://127.0.0.1:{app.server_port}", "", app.pid),
                                              (url, key, proc.pid)]:
                target = psutil.Process(pid)
                measure(address, credential, stream, target, WARM)
                result = measure(address, credential, stream, target)
                cases[("sse" if stream else "json") + ("/gateway" if credential else "/direct")] = result
                print("SSE" if stream else "JSON", "gateway" if credential else "direct", result)
        # Writer may trail the last response. Wait for 3 events per request.
        time.sleep(.25)
        logs.seek(0)
        events = [json.loads(line) for line in logs]
        n = 2 * (SAMPLES + WARM)
        assert len(events) == 3 * n
        assert sum(e["event"] == "attempt_finished" for e in events) == n
        assert all(e["attempts"] == 1 and e["outcome"] == "ok"
                   for e in events if e["event"] == "request_finished")
        assert not any(e["dropped_events"] for e in events)
        def report():
            return call(admin, ADMIN + "/analytics", op, dict(hours=1, group="tenant"))

        wait_until(lambda: report()["total"]["requests"] == n)
        assert not report()["dropped"]
        print("PASS", n, "proxied and aggregated, no errors, retries or dropped events")


def blocked(root):
    # A full stderr pipe must not hold any HTTP worker or slot.
    with router(root, subprocess.PIPE) as (proc, url, key, admin, op):
        metrics = measure(url, key, False, psutil.Process(proc.pid), 2200)
        dropped = threading.Event()

        def drain():
            for line in proc.stderr:
                if json.loads(line)["dropped_events"] > 0:
                    dropped.set()
                    break

        thread = threading.Thread(target=drain, daemon=True)
        thread.start()
        for _ in range(50):
            if dropped.wait(.04):
                break
            client(url, key, False, 1, threading.Barrier(1))
        assert dropped.is_set()
        thread.join(timeout=2)
        print("PASS blocked collector, 2200 successful calls, loss reported", metrics)
        return metrics


def main():
    if not __debug__:
        raise SystemExit("Assertions required")
    print(platform.system(), platform.release(), platform.machine(), os.cpu_count(), "CPUs")
    parent, child = Pipe(duplex=False)
    app = Process(target=upstream, args=(child,))
    app.start()
    try:
        assert parent.poll(5)
        app.server_port = parent.recv()
        mock_chat.BIN = BIN
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mock_chat.bundle(root, {"a": app}, configure)
            cases = {}
            compare(root, app, cases)
            (root / "pressure").mkdir()
            mock_chat.bundle(root / "pressure", {"a": app}, configure)
            cases["blocked"] = blocked(root / "pressure")
            results.save("chat", cases, BIN, CLIENTS, WARM, SAMPLES)
    finally:
        app.terminate()
        app.join(timeout=4)


if __name__ == "__main__":
    main()
