"""Synthetic WebSocket client, model and optional isolated Traefik ingress."""
import argparse
import base64
from contextlib import contextmanager
import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time

from websockets.exceptions import ConnectionClosed, InvalidStatus
from websockets.sync.client import connect
from websockets.sync.server import serve

from core import CONSOLE, call, chat, gateway, issue, request, wait_until
import media
from mock_chat import App, BIN, ROUTE as CHAT, backend

ROUTE = "/v1/realtime?model=live"
OP = "audio.realtime"
PROFILE = "openai.realtime-transcription.v1"
SECRET_TEXT = "private-live-marker"


def realtime(registry, routes, bindings):
    media.add(registry, routes, bindings, "live", OP, PROFILE, "/v1/realtime", "query",
        "websocket", [], method="GET")
    for d in registry["deployments"]:
        d["offerings"][-1]["limits"]["max_input_bytes"] = 2 * 1024**2


@contextmanager
def upstream():
    sessions = []
    closed = []
    failure = threading.Event()

    def process(ws, req):
        if req.path == "/health":
            assert "X-Forwarded-For" not in req.headers
            return ws.respond(200, "ok")
        if req.path in ("/metrics", "/v1/status", "/v1/models"):
            return ws.respond(404, "not available")
        assert req.path == "/engine/live?model=live-internal"
        assert not any(h in req.headers for h in
                       ("Authorization", "Cookie", "X-Zato-Deployment"))
        assert req.headers.get_all("X-Forwarded-For") == [server.expected_ip]
        assert req.headers["x-request-id"]
        sessions.append(req.path)
        if failure.is_set():
            return ws.respond(server.failure_code, "private-rejection-marker")
        return None

    def respond(ws):
        try:
            ws.send("ready")
            for msg in ws:
                if msg == "close":
                    ws.close(4012, "finished")
                elif msg == "too-large":
                    ws.send(bytes(1024**2 + 1))
                elif msg == "abort":
                    ws.socket.shutdown(socket.SHUT_RDWR)
                    return
                elif msg == "ping":
                    ws.send(str(ws.ping(b"up").wait(2)))
                elif msg != "no-echo":
                    ws.send(msg)
        except ConnectionClosed:
            pass
        finally:
            closed.append((ws.close_code, ws.close_reason))

    with serve(respond, "127.0.0.1", 0, process_request=process,
               compression=None, ping_interval=None, close_timeout=2) as server:
        server.server_port = server.socket.getsockname()[1]
        server.expected_ip = "127.0.0.1"
        server.sessions, server.closed, server.failure = sessions, closed, failure
        server.failure_code = 400
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(3)


@contextmanager
def ingress(root, target):
    # Different client and proxy IPs prove that the real ingress passes XFF.
    with socket.socket(socket.AF_INET6) as sock:
        sock.bind(("::1", 0))
        port = sock.getsockname()[1]
    config = root / "dynamic.yml"
    config.write_text(json.dumps({"http": {
        "routers": {"gateway": {"rule": 'PathPrefix("/v1/")',
                                "service": "data", "entryPoints": ["test"]}},
        "services": {"data": {"loadBalancer": {"servers": [{"url": target}]}}}
    }}))
    proc = subprocess.Popen([os.environ.get("ZATO_TRAEFIK", "traefik"),
                             "--global.checknewversion=false",
                             "--global.sendanonymoususage=false",
                             f"--entrypoints.test.address=[::1]:{port}",
                             "--entrypoints.test.transport.lifecycle.gracetimeout=1s",
                             "--providers.file.watch=false",
                             "--providers.file.filename=" + str(config)],
                            cwd=root, env={"PATH": os.environ["PATH"]})
    try:
        for _ in range(100):
            assert proc.poll() is None
            probe = http.client.HTTPConnection("::1", port, timeout=1)
            try:
                probe.request("GET", "/v1/models")
                if probe.getresponse().status == 401:
                    break
            except OSError:
                pass
            finally:
                probe.close()
            time.sleep(.05)
        else:
            raise TimeoutError("ingress startup")
        yield f"http://[::1]:{port}"
    finally:
        proc.terminate()
        proc.wait(timeout=15)


def open_session(url, key, path=ROUTE, **headers):
    auth = {"Authorization": "Bearer " + key, "Cookie": "blocked",
            "X-Zato-Deployment": "a-01"}
    return connect(url.replace("http://", "ws://") + path,
                   additional_headers={**auth, **headers}, proxy=None,
                   open_timeout=4, close_timeout=2, ping_interval=None)


def rejected(url, key, code, path=ROUTE, **headers):
    try:
        with open_session(url, key, path, **headers):
            raise AssertionError("unexpected handshake")
    except InvalidStatus as e:
        assert e.response.status_code == code, (code, e.response.status_code, e.response.body)
        assert b"private-rejection" not in e.response.body
        return json.loads(e.response.body)["error"]["code"]


def expect_close(ws, expected):
    try:
        ws.recv(5)
        raise AssertionError("unexpected response")
    except ConnectionClosed as e:
        assert e.rcvd and e.rcvd.code == expected, str(e)
        if expected == 4012:
            assert e.rcvd.reason == "finished"


def transcription(root, server, default):
    root.mkdir()

    def profiles(registry, routes, bindings):
        realtime(registry, routes, bindings)
        first = "demo/live@r1"
        second = "demo/other@r1"
        registry["models"].append(dict(registry["models"][-1], id=second))
        for node in registry["deployments"]:
            offer = node["offerings"][-1]
            offer["features"] = ["pcm16"]
            node["offerings"].append(dict(offer, id="second", model=second, upstream_model="other"))
        if default:
            registry["aliases"]["realtime/default"] = first

    with gateway(root, {"a": server}, extra=profiles) as (data, admin, op, _):
        intent = "/v1/realtime?intent=transcription"
        def grant(*models):
            return issue(admin, op, providers=["a"], operations=[OP], models=list(models))
        one = grant("demo/live@r1")
        both = grant("demo/live@r1","demo/other@r1")
        if not default:
            assert rejected(data, both["secret"], 400, intent) == "realtime_model_required"
        else:
            rejected(data, grant("demo/other@r1")["secret"], 404, intent)
        def report(key):
            return call(admin, "/admin/v1/analytics", op, dict(hours=1, group="provider",
                        filters=dict(key_id=key["key_id"], operation=OP, provider="a")))
        for path, rate in ((intent, 16000), (ROUTE, 24000), (intent+"&model=live", 16000)):
            grant_key = both if default else one
            with open_session(data, grant_key["secret"], path) as ws:
                assert ws.recv(3) == "ready"
                assert report(grant_key)["active_realtime"] == dict(total=1, groups=dict(a=1))
                assert report(one if default else both)["active_realtime"]["total"] == 0
                audio = {"input": dict(format=dict(type="audio/pcm", rate=rate),
                                       transcription=dict(model="demo/live@r1" if path == intent else "live"))}
                ws.send(json.dumps(dict(type="session.update", session=dict(type="transcription", audio=audio))))
                assert json.loads(ws.recv(3))["session"]["audio"]["input"]["transcription"]["model"] == "live-internal"
                ws.send(json.dumps(dict(type="input_audio_buffer.append",
                                       audio=base64.b64encode(bytes(rate*2)).decode())))
                assert json.loads(ws.recv(3))["type"] == "input_audio_buffer.append"
                audio["input"]["transcription"]["model"] = "demo/other@r1"
                ws.send(json.dumps(dict(type="session.update", session=dict(audio=audio))))
                expect_close(ws, 1008)
            wait_until(lambda: not report(grant_key)["active_realtime"]["total"])
        wait_until(lambda: report(grant_key)["metrics"].get("service.realtime_sessions") == [3,3])
        assert report(grant_key)["metrics"]["service.audio_seconds"] == [3,3]


def exercise(url, key, server, admin, op):
    before = len(server.sessions)
    rejected(url, op, 401)
    restricted = issue(admin, op, providers=["a"])["secret"]
    rejected(url, restricted, 403)
    rejected(url, key, 400, ROUTE + "&model=live")
    rejected(url, key, 400, ROUTE + "&secret=forbidden")
    rejected(url, key, 400, **{"X-Zato-Model": "live"})
    rejected(url, key, 503, **{"X-Zato-Deployment": "missing"})
    assert len(server.sessions) == before
    server.failure.set()
    for _ in range(3):
        assert rejected(url, key, 502) == "upstream_contract_error"
    server.failure.clear()
    assert len(server.sessions) == before + 3

    def idle():
        return call(admin, CONSOLE, op)["nodes"][0]["inflight"] == 0

    with open_session(url, key) as ws:
        assert ws.recv(3) == "ready"
        assert not idle()
        rejected(url, key, 429)
        assert ws.ping(b"client").wait(3)
        ws.send("ping")
        assert ws.recv(3) == "True"
        for msg in (SECRET_TEXT, bytes(range(256))*128):
            ws.send([msg[:2], msg[2:]])
            assert ws.recv(3) == msg
        ws.close(4011, "client done")
    wait_until(idle)
    wait_until(lambda: (4011, "client done") in server.closed)
    for msg, code in (("close", 4012), ("too-large", 1009), (bytes(1024**2+1), 1009),
                      ("abort", 1011), ("rate", 1008), ("total", 1009)):
        with open_session(url, key) as ws:
            assert ws.recv(3) == "ready"
            try:
                if msg == "rate":
                    for _ in range(129):
                        ws.send("no-echo")
                elif msg == "total":
                    for _ in range(2):
                        ws.send(bytes(1024**2))
                        assert len(ws.recv(5)) == 1024**2
                    ws.send(b"x")
                else:
                    ws.send(msg)
            except ConnectionClosed:
                pass
            try:
                expect_close(ws, code)
            except AssertionError as exc:
                raise AssertionError((code, msg if isinstance(msg,str) else len(msg))) from exc
        wait_until(idle)
    with open_session(url, key) as ws:
        assert ws.recv(3) == "ready"
        ws.socket.shutdown(socket.SHUT_RDWR)
    wait_until(idle)
    assert len(server.sessions) == before + 11
    print("ok  auth, pin, duplex, fragmented data, ping/pong, close, cancel, limits, no replay")


class Combined(media.Audio):
    def do_POST(self):
        assert self.headers.get_all("X-Forwarded-For") == ["::1"]
        if self.path == "/engine/chat":
            return App.do_POST(self)
        return super().do_POST()


def http_ingress(root):
    root.mkdir()
    with backend(handler=Combined) as server, gateway(
            root, {"a": server}, extra=media.audio) as (data, admin, op, _), ingress(
            root, data) as url:
        key = issue(admin, op, providers=["a"])["secret"]
        audio_key = media.grant(admin, op)["secret"]
        answer = call(url, CHAT, key, chat(), headers={"X-Forwarded-For": "203.0.113.1"})
        assert answer["choices"][0]["message"]["content"] == "ok"
        conn, response = request(url, CHAT, key, chat("pause", stream=True))
        assert "ёж" in response.readline().decode()
        server.release.set()
        assert b"[DONE]" in response.read()
        conn.close()
        server.release.clear()
        media.upload(url, audio_key, media.encode(), 200)
        assert server.calls[-1][1]["file"] == media.INPUT
        conn, response = request(url, media.TTS, audio_key, media.SPEECH)
        assert response.read(4) == media.OUTPUT[:4]
        server.release.set()
        assert response.read() == media.OUTPUT[4:]
        conn.close()
        assert len(server.calls) == 4
        print("ok  Traefik ingress HTTP JSON, first SSE event, multipart and binary before EOF")


def peer(root, down, admin, op):
    from activation import change, CONFIG
    root.mkdir()
    client = issue(admin, op, operations=[OP], models=["demo/live@r1"],
                   providers=["a"], gateway=True)["secret"]
    with backend() as other, gateway(root, {"a":other}) as (data, control, owner, _):
        card = dict(kind="zato", origin=down, node="office", key=client)
        rev = call(control, CONFIG, owner)["revision"]
        connect = "/admin/v1/connect"
        info = change(control, owner, rev, connect, card)
        card.update(gateway=info["gateway"],remote_revision=info["remote_revision"],
                    imports=[dict(model="demo/live@r1",public="live")])
        draft = change(control, owner, rev, connect, card)
        change(control, owner, rev, CONFIG+"/activate",dict(digest=draft["digest"]))
        wait_until(lambda:all(n["state"]=="ready" for n in call(control,CONSOLE,owner)["nodes"]))
        key=issue(control,owner,operations=[OP],models=["live"],providers=["office"])["secret"]
        with open_session(data,key,**{"X-Zato-Deployment":"office"}) as ws:
            assert ws.recv(3)=="ready"
            ws.send("relay")
            assert ws.recv(3)=="relay"
        print("ok  gateway-to-gateway WebSocket, scoped import and duplex")


def live_upgrade():
    with tempfile.TemporaryDirectory() as temp, upstream() as server:
        root = Path(temp)
        with gateway(root, {"a": server}, extra=realtime, supervised=True) as (data, admin, op, _):
            key = issue(admin, op, providers=["a"], operations=[OP], models=["demo/live@r1"])["secret"]
            with open_session(data, key) as ws:
                assert ws.recv(3) == "ready"
                state = json.loads(subprocess.check_output([BIN, "upgrade", root, BIN], timeout=20))
                assert state["draining"] and state["pid"] != state["draining"]
                rejected(data, key, 429)
                time.sleep(3.2)
                ws.send("still here")
                assert ws.recv(3) == "still here"
                assert len(server.sessions) == 1
            wait_until(lambda: not call(admin, CONSOLE, op)["streams"])
            with open_session(data, key) as ws:
                assert ws.recv(3) == "ready"
            print("ok  WebSocket survived upgrade without reconnect or extra permit")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--ingress", action="store_true")
    parser.add_argument("--upgrade", action="store_true")
    args = parser.parse_args()
    if args.upgrade:
        return live_upgrade()
    os.environ["ZATO_TRUSTED_PROXIES"] = "127.0.0.1/32" if args.ingress else ""
    with tempfile.TemporaryDirectory() as temp, upstream() as server, upstream() as spare:
        root = Path(temp)
        transcription(root / "intent", server, False)
        transcription(root / "default", server, True)
        with gateway(root, {"a": server, "b": spare}, extra=realtime) as (data, admin, op, log):
            key = issue(admin, op, operations=[OP], models=["demo/live@r1"])["secret"]
            exercise(data, key, server, admin, op)
            if args.ingress:
                http_ingress(root / "http")
                server.expected_ip = "::1"
                with ingress(root, data) as address:
                    exercise(address, key, server, admin, op)
                print("ok  isolated Traefik ingress, original IPv6 client over IPv4")
            emergency = issue(admin, op, operations=[OP], models=["demo/live@r1"])
            with open_session(data, emergency["secret"]) as ws:
                assert ws.recv(3) == "ready"
                path = "/admin/v1/keys/" + emergency["key_id"] + "/revoke"
                result = call(admin, path, op, dict(reason="test", stop_streams=True))
                assert result["streams_signalled"] == 1
                expect_close(ws, 1001)
            assert not spare.sessions
            wait_until(lambda: '"outcome":"disconnected"' in log.read_text())
            raw = log.read_text()
            assert all(text not in raw for text in
                       (op, key, SECRET_TEXT, "client done", "private-rejection"))
            events = [json.loads(line) for line in raw.splitlines()]
            assert all(e["operation"] == OP and e["attempts"] <= 1 for e in events)
            assert {1008, 1009, 4011, 4012}.issubset({e.get("close_code") for e in events})
            print("ok  private event metadata, pinned backend, released slots")
            peer(root / "peer", data, admin, op)
            server.failure_code = 403
            server.failure.set()
            before = len(server.sessions)
            assert rejected(data, key, 502) == "provider_configuration_error"
            rejected(data, key, 503)
            assert len(server.sessions) == before + 1


if __name__ == "__main__":
    main()
