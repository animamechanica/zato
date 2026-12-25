"""Compare internal gateway_ms across builds on identical loopback requests."""
from concurrent.futures import ThreadPoolExecutor
from multiprocessing import Pipe, Process
from pathlib import Path
import subprocess
import tempfile
import threading

import chat
import results
from core import ADMIN, call, issue, wait_until


def run(app, profile, clients):
    chat.mock_chat.BIN = chat.BIN = chat.ROOT / "target" / profile / "zato"
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        chat.mock_chat.bundle(root, {"a": app}, chat.configure)
        with chat.router(root, subprocess.DEVNULL) as (_, url, warm, admin, op):
            chat.client(url, warm, False, 100, threading.Barrier(1))
            key = issue(admin, op, providers=["a"], max_inflight=32)
            barrier = threading.Barrier(clients)
            with ThreadPoolExecutor(max_workers=clients) as workers:
                requests = [workers.submit(chat.client, url, key["secret"], False,
                                          1000 // clients, barrier) for _ in range(clients)]
                assert sum(len(f.result()) for f in requests) == 1000

            def read():
                query = dict(hours=1, group="key_id", filters=dict(key_id=key["key_id"]))
                return call(admin, ADMIN + "/analytics", op, query)["total"]

            wait_until(lambda: read()["gateway_samples"] == 1000)
            total = read()
            assert total["requests"] == 1000 and not total["errors"]
            ms = [total["gateway_p50_ms"], total["gateway_p95_ms"]]
            print(profile, clients, *ms)
            return {"ms": ms}


if __name__ == "__main__":
    parent, child = Pipe(duplex=False)
    app = Process(target=chat.upstream, args=(child,))
    app.start()
    try:
        assert parent.poll(5)
        app.server_port = parent.recv()
        print("profile clients gateway_p50_ms gateway_p95_ms")
        cases = {}
        for clients in (1, 8):
            for turn, profile in enumerate(("debug", "release", "release", "debug")):
                cases[f"{profile}/{clients}/{turn+1}"] = run(app, profile, clients)
        for profile in ("debug", "release"):
            rows = {name: row for name, row in cases.items() if name.startswith(profile + "/")}
            results.save("profiles-" + profile, rows, chat.ROOT / "target" / profile / "zato",
                         [1, 8], 100, 1000)
    finally:
        app.terminate()
        app.join(timeout=4)
