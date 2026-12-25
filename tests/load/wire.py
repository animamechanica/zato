"""Compare loopback, ZATO and Traefik + ZATO on the same fixtures."""
from multiprocessing import Pipe, Process
from pathlib import Path
import json
import os
import platform
import socket
import sys
import tempfile
import threading
import time

import psutil
from websockets.sync.client import connect as websocket

import chat
import results
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import media
import realtime
import mock_chat
from core import connect

CHUNK = bytes(range(256)) * 1024
ECHO = CHUNK[:1024]


class HTTP(chat.Upstream):
    def do_POST(self):
        if self.path == chat.DIRECT:
            return super().do_POST()
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/engine/stt":
            assert b"stt-internal" in body and CHUNK in body
            self.reply(b'{"text":"ok"}', "application/json")
        else:
            assert self.path == "/engine/tts" and json.loads(body)["model"] == "tts-internal"
            self.reply(CHUNK, "audio/wav")


def upstream(pipe, live):
    if live:
        with realtime.upstream() as server:
            pipe.send(server.server_port)
            threading.Event().wait()
    else:
        with chat.TestServer(("127.0.0.1", 0), HTTP) as server:
            pipe.send(server.server_port)
            server.serve_forever()


def audio_client(url, key, kind, count, barrier):
    if kind == "multipart":
        path = media.STT if key else "/engine/stt"
        body = media.encode(CHUNK)
        if not key:
            body = body.replace(b"\r\nstt\r\n", b"\r\nstt-internal\r\n")
        content = "multipart/form-data; boundary=" + media.BOUNDARY
        expected = b'{"text":"ok"}'
    else:
        path = media.TTS if key else "/engine/tts"
        body = json.dumps(dict(media.SPEECH, model="tts" if key else "tts-internal")).encode()
        content = "application/json"
        expected = CHUNK
    headers = {"Content-Type": content}
    if key:
        headers["Authorization"] = "Bearer " + key
    conn = connect(url, timeout=10)
    results = []
    try:
        conn.connect()
        conn.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        barrier.wait(timeout=5)
        for _ in range(count):
            start = time.perf_counter_ns()
            conn.request("POST", path, body, headers)
            res = conn.getresponse()
            raw = res.read()
            results.append(time.perf_counter_ns() - start)
            assert res.status == 200 and raw == expected, (res.status, len(raw))
    finally:
        conn.close()
    return results


def live_client(url, key, kind, count, barrier):
    path = realtime.ROUTE if key else "/engine/live?model=live-internal"
    # The direct control talks to the upstream fixture without the gateway.
    # Supply the two headers ZATO normally derives for it.
    headers = ({"Authorization": "Bearer " + key} if key else
               {"X-Request-ID": "direct", "X-Forwarded-For": "127.0.0.1"})
    results = []
    with websocket(url.replace("http://", "ws://") + path,
                   additional_headers=headers, proxy=None, compression=None,
                   open_timeout=5, close_timeout=2, ping_interval=None) as conn:
        assert conn.recv(5) == "ready"
        barrier.wait(timeout=5)
        for _ in range(count):
            start = time.perf_counter_ns()
            conn.send(ECHO)
            data = conn.recv(5)
            results.append(time.perf_counter_ns() - start)
            assert data == ECHO
    return results


def setup(registry):
    registry["capacity_groups"]["shared"] = 32
    for offer in registry["deployments"][0]["offerings"]:
        offer["limits"]["max_inflight"] = 32


def compare(root, app, live, measurements):
    if live:
        operations, models = [realtime.OP], ["demo/live@r1"]
        cases = [("ws", live_client, "ws")]
    else:
        operations = ["llm.chat", "audio.transcribe", "audio.speak"]
        models = [mock_chat.MODEL, "demo/stt@r1", "demo/tts@r1"]
        cases = [("json", chat.client, False), ("sse", chat.client, True),
                 ("binary", audio_client, "binary"), ("multipart", audio_client, "multipart")]
    mock_chat.bundle(root, {"a": app}, setup, extra=realtime.realtime if live else media.audio)
    with tempfile.TemporaryFile() as logs, chat.router(
            root, logs, models=models, operations=operations) as (proc, url, key, _, _), \
            realtime.ingress(root, url) as edge:
        expected = 0
        for label, fn, param in cases:
            for path, target in [("direct", f"http://127.0.0.1:{app.server_port}"),
                                 ("gateway", url), ("edge", edge)]:
                direct = path == "direct"
                process = psutil.Process(app.pid if direct else proc.pid)
                token = "" if direct else key
                chat.measure(target, token, param, process, chat.WARM, fn)
                row = chat.measure(target, token, param, process, chat.SAMPLES, fn)
                if label == "multipart":
                    row["file_MiB_s"] = round(chat.SAMPLES * len(CHUNK) / 2**20 / row["wall_s"], 1)
                measurements[f"{label}/{path}"] = row
                print(json.dumps(dict(profile=label, path=path, **row)), flush=True)
                if not direct:
                    expected += 2 * chat.CLIENTS if live else chat.WARM + chat.SAMPLES
        time.sleep(1.2 if live else .25)
        logs.seek(0)
        events = [json.loads(line) for line in logs]
        finished = [e for e in events if e["event"] == "request_finished"]
        assert len(finished) == expected and len(events) == 3 * expected, (len(finished), expected)
        assert not any(e["dropped_events"] for e in events)
        assert all(e["outcome"] == "ok" and e["attempts"] == 1 for e in finished)
        print(json.dumps(dict(completed=expected, retries=0, failed=0, dropped=0)), flush=True)


def main():
    if not __debug__:
        raise SystemExit("Assertions required")
    print(json.dumps(dict(os=platform.platform(), cpu_count=os.cpu_count(),
                          clients=chat.CLIENTS, warm=chat.WARM, samples=chat.SAMPLES)))
    mock_chat.BIN = chat.BIN
    measurements = {}
    for live in (False, True):
        parent, child = Pipe(duplex=False)
        app = Process(target=upstream, args=(child, live))
        app.start()
        try:
            assert parent.poll(5)
            app.server_port = parent.recv()
            with tempfile.TemporaryDirectory() as temp:
                compare(Path(temp), app, live, measurements)
        finally:
            app.terminate()
            app.join(timeout=4)
    results.save("wire", measurements, chat.BIN, chat.CLIENTS, chat.WARM, chat.SAMPLES)


if __name__ == "__main__":
    main()
