"""Run with a disposable loopback router and pinned TLS fixture."""
from contextlib import contextmanager
import http.client
import json
from multiprocessing import Pipe, Process
import os
from pathlib import Path
import ssl
import tempfile
import time

import chat
import guest_https
import results
import wire


@contextmanager
def proxy(folder, url):
    with guest_https.ingress(folder, url) as (port, pem):
        ctx = ssl.create_default_context(cadata=pem)
        address = f"https://127.0.0.1:{port}"
        plain = chat.connect

        def connect(target, timeout):
            if target == address:
                return http.client.HTTPSConnection("127.0.0.1", port, timeout=timeout, context=ctx)
            return plain(target, timeout)

        try:
            chat.connect = wire.connect = connect
            yield address
        finally:
            chat.connect = wire.connect = plain


def run(root, app, cases):
    chat.mock_chat.bundle(root, {"a": app}, wire.setup, extra=wire.media.audio)
    policy = dict(models=[chat.mock_chat.MODEL, "demo/stt@r1"],
                  operations=["llm.chat", "audio.transcribe"])
    ok = True
    with tempfile.TemporaryFile() as logs, chat.router(root, logs, **policy) as handles:
        proc, url, key, admin, op = handles
        expected = 0
        with proxy(root / "tls", url) as edge:
            targets = [("direct", f"http://127.0.0.1:{app.server_port}", "", app.pid),
                       ("gateway", url, key, proc.pid), ("tls", edge, key, proc.pid)]
            for kind, worker, mode in [("JSON", chat.client, False), ("SSE", chat.client, True),
                                       ("multipart", wire.audio_client, "multipart")]:
                for turn in range(3 if kind != "multipart" else 1):
                    values = {}
                    for name, address, token, pid in targets[turn:] + targets[:turn]:
                        target = chat.psutil.Process(pid)
                        chat.measure(address, token, mode, target, chat.WARM, worker)
                        row = chat.measure(address, token, mode, target, chat.SAMPLES, worker)
                        print(json.dumps(dict(profile=kind, series=turn+1, path=name, **row)))
                        cases[f"{kind}/{turn+1}/{name}"] = row
                        values[name] = row["ms"]
                        if token:
                            expected += chat.WARM + chat.SAMPLES
                    if kind != "multipart":
                        for name in ("gateway", "tls"):
                            ok &= all(values[name][i] - values["direct"][i] <= limit
                                      for i, limit in [(1, 5), (2, 15)])
        time.sleep(.5)
        logs.seek(0)
        events = [json.loads(line) for line in logs]
        finished = [e for e in events if e["event"] == "request_finished"]
        assert len(finished) == expected and len(events) == 3 * expected
        assert all(e["outcome"] == "ok" and e["attempts"] == 1 for e in finished)
        assert not any(e["dropped_events"] for e in events)
        stats = chat.call(admin, chat.ADMIN + "/analytics", op, dict(hours=1, group="tenant"))
        assert stats["total"]["requests"] == expected and not stats["dropped"]
        print(json.dumps(dict(completed=expected, retries=0, failed=0, dropped=0, budget=ok)))
        return ok


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    os.umask(0o077)
    chat.mock_chat.BIN = chat.BIN
    parent, child = Pipe(duplex=False)
    app = Process(target=wire.upstream, args=(child, False))
    app.start()
    try:
        assert parent.poll(5)
        app.server_port = parent.recv()
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            cases = {}
            within_budget = run(root, app, cases)
            pressure = root / "pressure"
            pressure.mkdir()
            chat.mock_chat.bundle(pressure, {"a": app}, chat.configure)
            cases["blocked"] = chat.blocked(pressure)
            results.save("linux", cases, chat.BIN, chat.CLIENTS, chat.WARM, chat.SAMPLES)
            assert within_budget, "latency budget exceeded"
    finally:
        app.terminate()
        app.join(timeout=4)
