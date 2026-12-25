"""Loopback RUN06 stress cases. Database writes target the disposable fixture."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from multiprocessing import Pipe, Process
from pathlib import Path
import socket
import sqlite3
import tempfile
import threading
import time

import chat
import results
import core
import wire

DAY = 86400000
REPORT = core.ADMIN + "/analytics"


def seed(db):
    today = int(time.time() * 1000) // DAY * DAY
    with closing(sqlite3.connect(db)) as sql, sql:
        row, = sql.execute("SELECT stats FROM rollups LIMIT 1").fetchone()
        assert json.loads(row)["totals"]["requests"] == 1

        def rows():
            for n in range(729 * 60):
                labels = ["load", f"synth-{n % 999}", "a-01", chat.ALIAS]
                yield DAY, today - (n // 60 + 1) * DAY, json.dumps(labels), row
            yield DAY, today - DAY, json.dumps(["load", "rare", "a-01", chat.ALIAS]), row

        sql.executemany("INSERT INTO rollups(width,at,labels,stats) VALUES(?,?,?,?)", rows())
    return 729 * 60 + 1


def slow_reader(url, key, ready):
    body = json.dumps(dict(wire.media.SPEECH, model="tts")).encode()
    conn = core.connect(url, timeout=10)
    try:
        conn.connect()
        conn.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8192)
        conn.request("POST", wire.media.TTS, body, {"Authorization": "Bearer " + key,
                                                  "Content-Type": "application/json"})
        response = conn.getresponse()
        assert response.status == 200
        ready.set()
        output = bytearray()
        while block := response.read(4096):
            output.extend(block)
            time.sleep(.015)
        assert output == wire.CHUNK
    finally:
        conn.close()


def run(root, app, cases):
    chat.mock_chat.bundle(root, {"a": app}, wire.setup, extra=wire.media.audio)
    policy = dict(models=[chat.mock_chat.MODEL, "demo/tts@r1"],
                  operations=["llm.chat", "audio.speak"])
    with socket.socket() as refused, tempfile.TemporaryFile() as logs:
        refused.bind(("127.0.0.1", 0))
        with chat.router(root, logs, refused_port=refused.getsockname()[1], **policy) as handles:
            proc, url, key, admin, op = handles
            target = chat.psutil.Process(proc.pid)
            query = dict(hours=17520, group="key_id")

            def report(**filters):
                return core.call(admin, REPORT, op, dict(query, filters=filters))

            def run_report(sync, filters):
                sync.wait(4)
                start = time.perf_counter()
                conn, response = core.request(admin, REPORT, op, dict(query, filters=filters), timeout=30)
                try:
                    result = json.load(response)
                    return response.status, round(time.perf_counter()-start, 3), result
                finally:
                    conn.close()

            def batch(label):
                result = chat.measure(url, key, False, target)
                cases[label] = result
                print(label, result)

            core.call(url, chat.ROUTE, key, core.chat())
            core.wait_until(lambda: report()["total"]["requests"] == 1)
            db = root / "state.db.history.db"
            count = seed(db)
            assert report(key_id="rare")["total"]["requests"] == 1
            base = report()
            assert len(base["groups"]) == 200 and base["group_count"] == 1001
            assert base["total"]["requests"] == count + 1
            assert all(g["label"] != "rare" for g in base["groups"])
            with ThreadPoolExecutor(4) as pool:
                sync = threading.Barrier(4)
                tasks = [pool.submit(run_report, sync, {}) for _ in range(3)]
                sync.wait(4)
                batch("reports")
                reports = [r.result() for r in tasks]
                assert sorted(s for s, _, _ in reports) == [200, 200, 429]
                print("full", [(s, elapsed) for s, elapsed, _ in reports])
                status, elapsed, row = run_report(threading.Barrier(1), {"key_id":"rare"})
                assert status == 200 and row["total"]["requests"] == 1
                print("rare", elapsed)
                ready = threading.Event()
                task = pool.submit(slow_reader, url, key, ready)
                assert ready.wait(4)
                batch("slow reader")
                task.result()
                logging = lambda: core.call(admin, core.CONSOLE, op)["logging"]
                revision = logging()["revision"]
                core.call(admin, core.ADMIN+"/logging", op, dict(local=False, otel=True),
                          headers={"If-Match": f'"{revision}"'})
                batch("OTLP refused")
                core.wait_until(lambda: logging()["dropped"] > 0)
                print("export losses", logging()["dropped"])
            total = count + 2 + 3 * chat.SAMPLES
            core.wait_until(lambda: report()["total"]["requests"] == total)
            assert not report()["dropped"]
            print("PASS", total, {p.name:p.stat().st_size for p in root.glob(db.name+"*")})


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    chat.mock_chat.BIN = chat.BIN
    parent, child = Pipe(duplex=False)
    peer = Process(target=wire.upstream, args=(child, False))
    peer.start()
    try:
        assert parent.poll(5)
        peer.server_port = parent.recv()
        with tempfile.TemporaryDirectory() as work:
            cases = {}
            run(Path(work), peer, cases)
            results.save("stress", cases, chat.BIN, chat.CLIENTS, chat.WARM, chat.SAMPLES)
    finally:
        peer.terminate()
        peer.join(timeout=4)
