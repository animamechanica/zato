"""Private Audio Inference catalog, SDK multipart, limits, grants and accounting."""
import io
import json
from pathlib import Path
import subprocess
import tempfile
import wave

from activation import CONFIG, change
from connect import CONNECT, Provider
from core import ADMIN, CONSOLE, call, connect, issue, wait_until
from media import BOUNDARY, STT, encode, unpack
from mock_chat import backend
from quickstart import EXE, start

ASR, LIVE, DIAR, VAD, VOICE = ("audio." + s for s in
                               ("transcribe", "realtime", "diarize", "vad", "embed.speaker"))
CATALOG = [
    dict(id="recognizer", capabilities=["transcription", "realtime"], revision="rev-2",
         pricing=dict(audio_per_minute=0.006, currency="USD"),
         response_formats=["json", "verbose_json", "ambient_json"], max_seconds=2),
    dict(id="joint", capabilities=["transcription", "diarization"],
         response_formats=["diarized_json"], max_seconds=3600),
    dict(id="turns", capabilities=["diarization"]),
    dict(id="activity", capabilities=["vad"]),
    dict(id="vector", capabilities=["audio_embedding"], revision="v3", dimensions=2),
]
PRIVATE = "private-transcript-marker"


class Inference(Provider):
    def do_POST(self):
        if self.path not in (STT, "/v1/audio/embeddings"):
            return super().do_POST()
        assert not any(h in self.headers for h in ("Authorization", "Cookie", "X-Ambient-Other"))
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        analysis = self.headers["Content-Type"].startswith("application/json")
        fields = json.loads(raw) if analysis else unpack(self.headers["Content-Type"], raw)
        model = fields["model"] if analysis else fields["model"].decode()
        self.server.observed.append((model, self.headers.get("x-ambient-priority"), fields))
        res = dict(text=PRIVATE)
        status = 200
        if self.server.preempt:
            status, code = self.server.preempt
            res = dict(error=dict(code=code, message=PRIVATE))
        elif model == "vector" and self.server.space is None:
            res = dict(model="vendor/vector", model_revision="v3", object="list", data=[],
                       analysis=dict(embedding=None, quality={}))
        elif model == "vector":
            name, revision, values = self.server.space
            vector = dict(model_id=name, model_version=revision, dimension=len(values), values=values)
            res = dict(model=name, model_revision=revision, object="list",
                       data=[dict(object="embedding", index=0, embedding=values)],
                       analysis=dict(schema_version=2, request_id=fields.get("request_id", "probe"),
                                     duration_ms=1000, embedding=vector, quality={}))
        elif model == "joint":
            assert fields["chunking_strategy"] == b"auto"
            assert fields["response_format"] == b"diarized_json"
            res["segments"] = [dict(speaker="s", start=0, end=1, text=PRIVATE)]
        else:
            assert model == "recognizer"
            res.update(duration=2, words=[], ambient={})
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Server-Timing", 'decode;dur=2;desc="private", hidden;dur=55')
        self.send_header("X-Ambient-Model", model)
        self.send_header("X-Ambient-Model-Revision", "rev-2")
        self.send_header("X-Ambient-Diarization-Model", "turns")
        self.send_header("X-Ambient-Other", PRIVATE)
        self.send_header("Set-Cookie", PRIVATE)
        if status != 200:
            self.send_header("Retry-After", "3")
        self.end_headers()
        self.wfile.write(json.dumps(res).encode())


def silence(seconds):
    data = io.BytesIO()
    with wave.open(data, "wb") as w:
        w.setparams((1, 2, 16000, 0, "NONE", ""))
        w.writeframes(bytes(seconds * 32000))
    return data.getvalue()


def exercise(server, admin, data, op):
    rev = call(admin, CONSOLE, op)["config"]["revision"]
    card = dict(node="private", origin=f"http://127.0.0.1:{server.server_port}")
    def probe(**kw):
        return change(admin, op, rev, CONNECT, dict(card, **kw))
    rows = {r["id"]: r for r in probe()["models"]}
    assert rows["recognizer"]["profiles"] == [ASR, LIVE]
    assert rows["joint"]["profiles"] == [ASR] and rows["turns"]["profiles"] == [DIAR]
    assert rows["vector"]["audio_info"]["dimensions"] == 2
    imports = [dict(model="recognizer", public="speech", operation=ASR)]
    imports.extend(dict(model=r["id"]) for r in CATALOG[1:])
    draft = probe(audio_imports=imports)
    offers = {o["model"]: o for o in draft["offers"]}
    assert offers["speech"]["provider_pricing"] == {"audio_per_minute": 0.006}
    assert offers["turns"]["limits"]["max_input_bytes"] == 256 << 20
    assert offers["joint"]["limits"]["max_audio_seconds"] == 3600
    assert offers["vector"]["audio_response_model"] == "vendor/vector"
    active = change(admin, op, rev, CONFIG+"/activate", dict(digest=draft["digest"]))
    change(admin, op, active["revision"], ADMIN+"/deployments/private/settings",
           dict(pricing={offers["joint"]["id"]: dict(reference=dict(audio_per_minute=0.012))},
                reason="compare speech prices"))
    wait_until(lambda: call(admin, CONSOLE, op)["nodes"][0]["state"] == "ready")
    def grant(models, operations):
        return issue(admin, op, providers=["private"], models=models, operations=operations,
                     private_only=True, allow_fallbacks=False)
    worker = grant(list(offers), [ASR, DIAR, VOICE, VAD])
    device = grant(["speech"], [ASR])
    assert [(r["id"], r["revision"]) for r in call(data, "/v1/models", device["secret"])["data"]] == [
        ("speech", "rev-2")]
    def send(key=worker, model="speech", fields=(), status=200, priority="background", seconds=2, path=STT):
        c = connect(data)
        c.request("POST", path, encode(silence(seconds), model=model, extra=fields, language=""),
                  {"Content-Type":"multipart/form-data; boundary="+BOUNDARY, "Cookie":PRIVATE,
                   "Authorization":"Bearer "+key["secret"], "x-ambient-priority":priority,
                   "X-Ambient-Other":PRIVATE})
        r = c.getresponse()
        result = json.loads(r.read())
        c.close()
        assert r.status == status, (status, r.status, result.get("error"))
        assert not r.getheader("X-Ambient-Other") and not r.getheader("Set-Cookie")
        if status in (429, 503):
            assert r.getheader("Retry-After") == "3" and r.getheader("x-should-retry") == "false"
        if status != 200:
            assert PRIVATE not in str(result)
            return result["error"]["code"]
        assert r.getheader("Server-Timing") == "decode;dur=2"
        assert r.getheader("X-Ambient-Model-Revision") == "rev-2"
        assert r.getheader("X-Ambient-Diarization-Model") == "turns"
        assert r.getheader("X-Ambient-Model") == ("recognizer" if model == "speech" else model)
        return result
    joint = [("chunking_strategy","auto"), ("response_format","diarized_json")]
    before = len(server.observed)
    send(device, "joint", joint, 404)
    send(device, "turns", status=403, path="/v1/audio/diarize")
    send(device, "activity", status=403, path="/v1/audio/vad")
    send(device, "vector", status=403, path="/v1/audio/embeddings")
    send(model="joint", status=400)
    send(model="joint", fields=[("response_format","json")], status=400)
    send(seconds=3, status=413)
    send(fields=[("chunking_strategy","unsafe")], status=400)
    send(priority="high", status=400)
    assert len(server.observed) == before
    assert send(model="joint", fields=joint)["segments"][0]["speaker"] == "s"
    assert send(device, fields=[("response_format","ambient_json")])["text"] == PRIVATE
    assert server.observed[-1][:2] == ("recognizer", "background")
    before = len(server.observed)
    for status, code in ((503,"preempted"), (429,"inference_busy")):
        server.preempt = (status, code)
        assert send(status=status) == code
    assert len(server.observed) == before + 2
    server.preempt = False
    def report(key):
        return call(admin, ADMIN+"/analytics", op, dict(hours=1, group="provider",
                    filters={"key_id":key["key_id"], "provider":"private", "operation":ASR}))
    wait_until(lambda: report(worker)["metrics"].get("service.preemptions") == [1,1])
    for key in (device, worker):
        r = report(key)
        cost = r["total"]["cost"]
        if key == worker:
            assert cost["priced_calls"] == 0 and cost["estimated_usd"] is None
            assert cost["cloud_usd"] == cost["savings_usd"] == 0.0004
        else:
            assert cost["priced_calls"] == 1 and cost["estimated_usd"] == 0.0002
            assert cost["cloud_usd"] is None and cost["savings_usd"] is None
        assert r["groups"][0]["stats"]["cost"] == cost
        assert r["metrics"]["service.audio_seconds"] == [2,1]
        assert r["metrics"]["service.rtf"][0] > 0
        assert r["groups"][0]["metrics"]["service.audio_seconds"] == [2,1]
        assert ("service.preemptions" in r["metrics"]) == (key == worker)
        assert PRIVATE not in str(r)
    assert PRIVATE not in str(call(admin, CONSOLE, op)["requests"])
    from openai import OpenAI
    with OpenAI(api_key=device["secret"], base_url=data+"/v1", max_retries=0) as sdk:
        result = sdk.audio.transcriptions.create(model="speech", file=("sample.wav", silence(2), "audio/wav"),
                  language="en", response_format="verbose_json", timestamp_granularities=["word","segment"])
        assert result.text == PRIVATE
        assert server.observed[-1][2]["timestamp_granularities[]"] == b"word,segment"

    path = "/v1/audio/embeddings"
    payload = dict(model="vector", schema_version=2, operation="analyze", request_id="sample",
                   sample_rate=16000, channels=1, encoding="pcm_f32le_base64", audio_base64="AAAAAA==")
    for wrong in [("vector", "v3", [0.2, 0.8]), ("vendor/vector", "v4", [0.2, 0.8]),
                  ("vendor/vector", "v3", [0.2])]:
        server.space = "vendor/vector", "v3", [0.2, 0.8]
        assert send(model="vector", path=path)["model"] == "vendor/vector"
        result = call(data, path, worker["secret"], payload)
        assert result["analysis"]["embedding"]["model_id"] == "vendor/vector"
        server.space = wrong
        send(model="vector", path=path, status=502)
        call(data, path, worker["secret"], payload, status=502)
    server.preempt = 429, "preempted"
    assert send(status=429) == "provider_rate_limited"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Inference) as app:
        root = Path(work)/"state"
        subprocess.check_output([EXE, "init", root])
        app.scans, app.wrong, app.preempt, app.observed = 0, False, False, []
        app.space = None
        app.catalog = dict(object="list", data=CATALOG)
        with start(root) as (admin, data):
            exercise(app, admin, data, (root/"operator.key").read_text())
    print("PASS audio catalog, SDK, grant isolation, duration, headers, preemption, private statistics")
