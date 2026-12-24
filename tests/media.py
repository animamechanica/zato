"""Loopback speech wire tests. No real inference, disk fill or customer keys."""
import email
import email.policy
import http.client
import json
import os
from pathlib import Path
import resource
import signal
import tempfile
import time
from unittest.mock import patch

from core import CONSOLE, KEYS, MODELS, call, connect, gateway, issue, request, wait_until
from mock_chat import App, backend

STT = "/v1/audio/transcriptions"
TTS = "/v1/audio/speech"
INPUT = bytes(range(256)) * 12300 + b"\x00\xffprivate-audio-marker"
OUTPUT = b"RIFF" + INPUT[::-1]
SPEECH = {"model": "tts", "voice": "test", "input": "private-speech-marker",
          "response_format": "wav"}
BOUNDARY = "wire-test-boundary"


def add(registry, routes, bindings, model, operation, profile, path, body, result,
        params, features=(), method="POST"):
    binding = dict(id=operation, profile=profile, path="/engine/" + model,
                   method=method, request=body, response=result)
    bindings.append(binding)
    routes.append(dict(method=method, path=path, operation=operation,
                       profile=profile, request=body, response=result,
                       model_selector=body + ".model"))
    name = "demo/" + model + "@r1"
    registry["aliases"][model] = name
    registry["models"].append(dict(id=name, revision="test-r1",
                                   operations=[operation], output_fingerprint=None))
    for node in registry["deployments"]:
        node["offerings"].append({
            "id": node["provider"] + "." + model, "model": name,
            "operation": operation, "profile": profile,
            "upstream_model": model + "-internal", "parameters": params,
            "features": features, "output_fingerprint": None,
            "limits": {"max_input_bytes": 268435456, "max_inflight": 4},
            "approved": True,
        })


def audio(registry, routes, bindings):
    add(registry, routes, bindings, "stt", "audio.transcribe",
        "openai.transcription.v1", STT, "multipart", "json",
        ["file", "language", "response_format"])
    add(registry, routes, bindings, "tts", "audio.speak", "openai.speech.v1",
        TTS, "json", "binary", ["input", "voice", "response_format"], ["wav"])


def unpack(content_type, raw):
    msg = email.message_from_bytes(
        b"Content-Type: " + content_type.encode() + b"\r\n\r\n" + raw,
        policy=email.policy.default)
    parts = {p.get_param("name", header="content-disposition"): p
             for p in msg.iter_parts()}
    assert parts["file"].get_filename() == "audio.wav"
    assert parts["file"].get_content_type() == "audio/wav"
    return {name: p.get_payload(decode=True) for name, p in parts.items()}


class Audio(App):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        assert not self.headers.get("Authorization") and not self.headers.get("Cookie")
        assert not self.headers.get("X-Zato-Model")
        self.send_response(200)
        self.send_header("Set-Cookie", "blocked")
        if self.path == "/engine/stt":
            body = unpack(self.headers["content-type"], raw)
            self.server.calls.append((self.path, body))
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"text":"private-transcript-marker"}')
        else:
            assert self.path == "/engine/tts"
            body = json.loads(raw)
            self.server.calls.append((self.path, body))
            self.send_header("Content-Type", "audio/wav")
            self.send_header("Content-Length", str(len(OUTPUT)))
            self.end_headers()
            self.wfile.write(OUTPUT[:4])
            if body["voice"] == "disconnect":
                return
            assert self.server.release.wait(5)
            self.wfile.write(OUTPUT[4:])


def encode(file=INPUT, extra=(), *, model="stt", language="ru", file_last=False):
    def part(name, data, attrs=""):
        return (f'--{BOUNDARY}\r\nContent-Disposition: form-data; name="{name}"'
                f'{attrs}\r\n\r\n').encode() + data + b"\r\n"
    start = part("file", file,
                 '; filename="../../sensitive.wav"\r\nContent-Type: audio/wav')
    fields = [("model", model)]
    if language:
        fields.append(("language", language))
    fields.extend(extra)
    params = b"".join(part(k, v.encode()) for k, v in fields)
    return (params + start if file_last else start + params) + f"--{BOUNDARY}--\r\n".encode()


def upload(url, token, body, status, hint="stt", split=False):
    conn = connect(url)
    headers = {"Authorization": "Bearer " + token, "Cookie": "blocked",
               "Content-Type": "multipart/form-data; boundary=" + BOUNDARY}
    if hint:
        headers["X-Zato-Model"] = hint
    if split:
        headers["Content-Length"] = str(len(body))
        conn.request("POST", STT, body[:-100], headers)
        return conn
    try:
        try:
            conn.request("POST", STT, body, headers, encode_chunked=not isinstance(body, bytes))
        except BrokenPipeError:
            pass
        res = conn.getresponse()
        result = json.loads(res.read())
        if status is None:
            return res.status
        assert res.status == status, (status, res.status, result)
        assert not res.getheader("Set-Cookie")
        return result
    finally:
        conn.close()


def grant(admin, op, **options):
    return issue(admin, op, operations=["audio.transcribe", "audio.speak"],
                 providers=["a"], models=["demo/stt@r1", "demo/tts@r1"], **options)


def exercise(root, server):
    with gateway(root, {"a": server}, extra=audio) as (data, admin, op, log):
        key = grant(admin, op)["secret"]
        catalog = call(data, MODELS, key)["data"]
        assert {m["id"] for m in catalog} == {"stt", "tts", "demo/stt@r1", "demo/tts@r1"}
        body = encode()
        small = encode(b"a" * 2048)
        upload(data, op, small, 401)
        upload(data, issue(admin, op, providers=["a"])["secret"], small, 403)
        upload(data, key, body, 400, hint="wrong")
        upload(data, key, encode(b"a", [("model", "stt")]), 400)
        upload(data, key, encode(b"a", [("prompt", "x"*16385)]), 413)
        upload(data, key, encode(b"a", [("url", "file:///etc/hosts")]), 400)
        upload(data, key, small[:-12], 400)
        revoked = grant(admin, op)
        conn = upload(data, revoked["secret"], body, None, split=True)
        time.sleep(0.08)
        call(admin, KEYS + "/" + revoked["key_id"] + "/revoke", op, {"reason": "test"})
        conn.send(body[-100:])
        assert conn.getresponse().status == 401
        conn.close()
        assert not server.calls

        multi = grant(admin, op, max_inflight=12)["secret"]
        held = [upload(data, multi, small, None, split=True) for _ in range(8)]
        try:
            time.sleep(0.15)
            upload(data, multi, small, 507)
        finally:
            for conn in held:
                conn.close()
        wait_until(lambda: upload(data, multi, small, None, hint="wrong") == 400)
        assert not server.calls
        # A browser's small upload may arrive in one read, through EOF.
        assert upload(data, key, small, 200, None) == {"text": "private-transcript-marker"}
        assert server.calls[-1][1]["file"] == b"a" * 2048
        for payload, hint in ((body, "stt"), ((body[n:n+7919] for n in
                               range(0, len(body), 7919)), None)):
            assert upload(data, key, payload, 200, hint) == {"text": "private-transcript-marker"}
            assert server.calls[-1] == ("/engine/stt", {
                "file": INPUT, "language": b"ru", "model": b"stt-internal"})
        # OpenAI SDK sends text fields before the file. Read-ahead of the file
        # must not count as an oversized part header.
        upload(data, key, encode(INPUT, [("response_format", "json")], file_last=True), 200, None)
        assert server.calls[-1][1] == dict(model=b"stt-internal", language=b"ru",
                                           response_format=b"json", file=INPUT)
        print("ok  both file orders, scoped keys, revoked upload, malformed form, quota, exact bytes")

        conn, res = request(data, TTS, key, SPEECH)
        assert res.status == 200 and res.getheader("Content-Type") == "audio/wav"
        assert not res.getheader("Set-Cookie")
        assert res.read(4) == OUTPUT[:4]
        call(data, TTS, key, SPEECH, 429)
        server.release.set()
        assert res.read() == OUTPUT[4:]
        conn.close()
        assert server.calls[-1][1] == dict(SPEECH, model="tts-internal")
        conn, res = request(data, TTS, key, dict(SPEECH, voice="disconnect"))
        try:
            res.read()
            raise AssertionError("truncation signalled success")
        except http.client.IncompleteRead:
            pass
        finally:
            conn.close()
        wait_until(lambda: call(admin, CONSOLE, op)["requests"][0]["outcome"] == "incomplete")
        assert len(server.calls) == 6
        row = call(admin, CONSOLE, op)["requests"][0]
        assert row["usage"]["service"] == {"tts_characters": len(SPEECH["input"])}
        assert row["usage_source"] == "gateway"
        assert all(text not in log.read_text() for text in
                   (key, "sensitive.wav", "private-", "stt-internal"))
        print("ok  early binary chunk, permit held to EOF, truncation, no retry, private logs")


def disk_limit():
    # Bound one child file without filling the machine's filesystem.
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
    resource.setrlimit(resource.RLIMIT_FSIZE, (1024*1024, 1024*1024))


def character_limit(provider):
    def contract(registry, routes, bindings):
        audio(registry, routes, bindings)
        tts = registry["deployments"][0]["offerings"][-1]
        tts["limits"]["max_input_bytes"] = 65536
        if provider == "neuraldeep":
            tts["upstream_model"] = "qwen3-tts"  # legacy bundle
        else:
            tts["limits"]["max_input_chars"] = 5000

    with tempfile.TemporaryDirectory() as work, backend(handler=Audio) as app:
        app.release.set()
        with gateway(Path(work), {provider: app}, extra=contract) as (data, admin, op, _):
            grant = issue(admin, op, providers=[provider], operations=["audio.speak"],
                          models=["demo/tts@r1"])
            key = grant["secret"]
            row, = call(data, "/api/v1/catalog", key)["offers"]
            assert row["max_input_chars"] == 5000 and not row["streaming"]
            assert row["max_output_bytes"] == 256 * 1024 * 1024
            conn, res = request(data, TTS, key, dict(SPEECH, input="я"*5000))
            assert res.status == 200 and res.read() == OUTPUT
            conn.close()
            call(data, TTS, key, dict(SPEECH, input="я"*5001), 413)
            assert len(app.calls) == 1
            print("ok  Unicode 5000/5001", provider)


def output_limit():
    class Limited(App):
        protocol_version = "HTTP/1.1"

        def do_GET(self):
            self.close_connection = True
            super().do_GET()

        def do_POST(self):
            mode = json.loads(self.rfile.read(int(self.headers["Content-Length"])))["voice"]
            self.server.calls.append(mode)
            self.send_response(200)
            self.send_header("Content-Type", "audio/wav")
            if mode == "chunked":
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                self.wfile.write(b"4\r\nRIFF\r\n")
                assert self.server.release.wait(5)
                self.wfile.write(b"5\r\nextra\r\n0\r\n\r\n")
            else:
                self.send_header("Content-Length", str(8 if mode == "exact" else 9))
                self.end_headers()
                if mode == "exact":
                    self.wfile.write(b"RIFFwave")
                else:
                    # No body. ZATO must reject the declared length immediately.
                    self.server.release.wait(5)

    def limited(registry, routes, bindings):
        audio(registry, routes, bindings)
        registry["deployments"][0]["offerings"][-1]["limits"]["max_output_bytes"] = 8

    with tempfile.TemporaryDirectory() as work, backend(handler=Limited) as app, \
            gateway(Path(work), {"a": app}, extra=limited) as (data, admin, op, _):
        key = grant(admin, op)["secret"]
        conn, res = request(data, TTS, key, dict(SPEECH, voice="exact"))
        assert res.status == 200 and res.read() == b"RIFFwave"
        conn.close()
        call(data, TTS, key, SPEECH, 502)
        conn, res = request(data, TTS, key, dict(SPEECH, voice="chunked"))
        try:
            assert res.status == 200, (res.status, res.read(), app.calls)
            assert res.read(4) == b"RIFF"
            app.release.set()
            res.read()
            raise AssertionError("excess audio accepted")
        except http.client.IncompleteRead as err:
            assert not err.partial
        finally:
            app.release.set()
            conn.close()
        view = call(admin, CONSOLE, op)
        assert view["nodes"][0]["last_error"]["result"] == "stream_contract_error"
        assert view["requests"][0]["outcome"] == "incomplete"
        call(data, TTS, key, SPEECH, 502)
        call(data, TTS, key, SPEECH, 503)
        assert len(app.calls) == 4
        print("ok  exact audio cap, declared excess, chunked overrun, circuit and no replay")


def main():
    output_limit()
    character_limit("other")
    character_limit("neuraldeep")
    with tempfile.TemporaryDirectory() as temp, backend(handler=Audio) as server:
        scratch = Path(temp) / "scratch"
        scratch.mkdir()
        with patch.dict(os.environ, ZATO_SCRATCH_DIR=str(scratch)):
            exercise(Path(temp), server)
            assert not list(scratch.iterdir())
            root = Path(temp) / "limit"
            root.mkdir()
            with gateway(root, {"a": server}, extra=audio,
                         preexec_fn=disk_limit) as (data, admin, op, _):
                token = grant(admin, op)["secret"]
                upload(data, token, encode(INPUT[:1024*1024+64]), 507)
                assert len(server.calls) == 6
            assert not list(scratch.iterdir())
            print("ok  write failure via RLIMIT_FSIZE -> 507, cleanup after process exit")


if __name__ == "__main__":
    main()
