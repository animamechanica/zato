"""Disposable HTTP contracts only. No weights or real audio are used."""
import json
import os
from pathlib import Path
import secrets
import tempfile
from unittest.mock import patch

from activation import CONFIG, change
from core import ADMIN, CONSOLE, MODELS, PREVIEW, call, connect, gateway, issue, wait_until
from media import STT, BOUNDARY, add, audio, encode, unpack
from mock_chat import App, backend, bundle
from transport import tls

SPEAKER = "/api/v1/audio/embeddings"
OP = "audio.embed.speaker"
PROFILE = "zato.speaker-embeddings.v1"
MODEL = "demo/speaker@r1"
FP = "test-speaker-256-v1"
HEADER = "X-Zato-Output-Fingerprint"
VECTOR = [0.0625] * 256
CLIP = b"private-clip-marker" * 512


def contracts(r, routes, bindings):
    audio(r, routes, bindings)
    add(r, routes, bindings, "speaker", OP, PROFILE, SPEAKER, "multipart", "json",
        ["file", "dimensions"], ["float"])
    bindings[-1]["path"] = "/v1/audio/embeddings"
    r["models"][-1]["output_fingerprint"] = FP
    for node in r["deployments"]:
        speaker = node["offerings"][-1]
        speaker.update(output_fingerprint=FP, upstream_model="wespeaker",
                       domains={"dimensions": {"min": 256, "max": 256}})
        speaker["limits"]["max_input_bytes"] = 16384
        if node["provider"] != "a":
            stt = next(o for o in node["offerings"] if o["operation"] == "audio.transcribe")
            stt.update(features=["diarization"])


class Speech(App):
    def do_POST(self):
        body = unpack(self.headers["content-type"],
                      self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, body))
        assert not self.headers.get("Authorization") and not self.headers.get(HEADER)
        assert not self.headers.get("X-Zato-Model")
        mode = self.server.mode
        if mode == "cancel":
            self.connection.settimeout(4)
            try:
                closed = self.connection.recv(1) == b""
            except ConnectionResetError:
                closed = True
            if closed:
                self.server.cancelled.set()
            return
        if self.path == "/v1/audio/embeddings":
            assert body.get("dimensions", b"256") == b"256"
            assert body["file"] == CLIP and body["model"] == b"wespeaker"
            item = dict(object="embedding", index=0, embedding=VECTOR)
            result = dict(object="list", model=MODEL, model_revision="test-r1",
                          data=[item], usage=dict(audio_seconds=1.2),
                          timings=dict(normalize_ms=3, embedding_ms=29.5, private="private-id"),
                          analysis=dict(request_id="private-worker-id",
                                        quality=dict(speech_ratio=0.9, overlap_ratio=0.1,
                                                     clean_duration_ms=900, single_speaker=False,
                                                     hidden="private")))
            if mode == "model":
                result.update(model="different")
            if mode == "revision":
                result.update(model_revision="different")
            if mode == "fingerprint":
                result.update(output_fingerprint="different")
            if mode == "empty":
                result.update(data=[])
            if mode == "multiple":
                result["data"].append(item)
            if mode == "index":
                item.update(index=1)
            if mode == "width":
                item.update(embedding=VECTOR[:-1])
            if mode == "nonfinite":
                item.update(embedding=[1e300] + VECTOR[1:])
            if mode == "zero":
                item.update(embedding=[0] * 256)
        else:
            assert self.path == "/engine/stt"
            result = {"text": "private-transcript"}
            if body.get("response_format") == b"diarized_json" and mode != "plain":
                segment = dict(speaker="speaker_0", text=result["text"], start=0, end=1)
                result.update(duration=3, timings=dict(normalize_ms=4, vad_ms=0, decode_ms=20,
                              diarization_ms=15, embedding_ms=12, extra_ms=123), segments=[segment,
                    dict(segment, speaker="speaker_1", start=1, end=2),
                    dict(segment, start=2, end=3)])
                if mode == "missing":
                    del segment["speaker"]
                if mode == "unassigned":
                    segment.update(speaker=None)
                if mode == "reversed":
                    segment.update(start=2)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        if mode == "standard":
            result.pop("timings", None)
            result["usage"] = dict(type="duration", seconds=2)
            self.send_header("Server-Timing", "api_queue;dur=0, upstream;dur=15, private-id;dur=1")
            self.send_header("Server-Timing", "normalize;dur=1.1, vad;dur=1, decode;dur=2, "
                             "diarization;dur=10, embedding;dur=5")
        if mode == "header":
            self.send_header(HEADER, "different")
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


def post(data, key, status=200, *, path=SPEAKER, extra=(), headers=None,
         clip=CLIP, pause=None):
    model = "speaker" if path == SPEAKER else "stt"
    body = encode(clip, extra, model=model, language=None)
    h = {"Authorization": "Bearer " + key, "X-Zato-Model": model,
         "Content-Type": "multipart/form-data; boundary=" + BOUNDARY,
         "Content-Length": str(len(body)), **(headers or {})}
    conn = connect(data)
    conn.request("POST", path, body[:-100] if pause == "upload" else body, h)
    if pause:
        return conn
    try:
        response = conn.getresponse()
        value = json.loads(response.read())
        assert response.status == status, (path, status, response.status)
        if status != 200:
            assert "private" not in json.dumps(value)
        elif path == SPEAKER:
            assert response.headers[HEADER] == value["output_fingerprint"] == FP
        return value
    finally:
        conn.close()


def exercise(data, admin, op, a, b, cloud):
    options = dict(operations=[OP, "audio.transcribe"], models=[MODEL, "demo/stt@r1"],
                   private_only=False)
    grant = issue(admin, op, providers=["a", "b", "c"], **options)
    key = grant["secret"]
    plan = dict(key_id=grant["key_id"], model="speaker", operation=OP,
                profile=PROFILE, parameters={"file": True}, features=[], input_bytes=500)
    assert call(admin, PREVIEW, op, plan)["selected"] == "a.speaker"
    call(admin, PREVIEW, op, dict(plan, fingerprint="wrong"), 400)
    catalog = {m["id"]: m for m in call(data, MODELS, key)["data"]}
    assert catalog[MODEL]["output_fingerprint"] == catalog["speaker"]["output_fingerprint"] == FP
    remote = issue(admin, op, providers=["c"], **options)["secret"]
    assert MODEL not in {m["id"] for m in call(data, MODELS, remote)["data"]}
    diar = [("response_format", "diarized_json")]
    post(data, remote, 503)
    post(data, remote, 503, path=STT, extra=diar)
    post(data, key, 400, headers={HEADER: "different"})
    post(data, key, 400, extra=[("language", "ru")])
    post(data, key, 400, extra=[("dimensions", "192")])
    post(data, key, 400, extra=[("dimensions", "256.0")])
    post(data, key, 413, clip=CLIP * 2)
    post(data, key, 400, path=STT, extra=diar, headers={"X-Zato-Deployment": "a-01"})
    assert not a.calls and not b.calls and not cloud.calls
    previous = call(admin, CONSOLE, op)["requests"][0]["id"]
    conn = post(data, key, pause="upload")
    conn.close()
    latest = lambda: call(admin, CONSOLE, op)["requests"][0]
    wait_until(lambda: latest()["id"] != previous)
    assert latest()["attempts"] == 0 and latest()["outcome"] in ("invalid_request", "disconnected")
    assert not a.calls
    a.mode = "cancel"
    conn = post(data, key, pause="upstream")
    wait_until(lambda: len(a.calls) == 1)
    conn.close()
    assert a.cancelled.wait(3)
    wait_until(lambda: call(admin, CONSOLE, op)["nodes"][0]["inflight"] == 0)
    a.mode = ""
    # These cases program errors on A specifically. B is a valid replica.
    pin_a = {"X-Zato-Deployment": "a-01"}
    result = post(data, key, headers={HEADER: FP, **pin_a}, extra=[("dimensions", "256")])
    assert a.calls[-1][1]["dimensions"] == b"256"
    assert result["data"] == [dict(object="embedding", index=0, embedding=VECTOR)]
    quality = dict(speech_ratio=0.9, overlap_ratio=0.1, clean_duration_ms=900, single_speaker=False)
    assert result["quality"] == quality
    assert result["usage"]["audio_seconds"] == 1.2 and "analysis" not in result and "timings" not in result
    row = latest()
    assert row["usage_source"] == "provider"
    def measured(row):
        metrics = row["usage"]["service"].copy()
        elapsed = metrics.pop("processing_ms")
        assert elapsed > 0
        assert abs(metrics.pop("rtf") - elapsed / 1000 / metrics["audio_seconds"]) < 1e-8
        return metrics
    assert measured(row) == dict(quality, audio_seconds=1.2, single_speaker=0,
                                          normalize_ms=3, embedding_ms=29.5)
    # Separate independent faults with valid responses on a different key,
    # keeping the measured key's usage totals unchanged.
    control = issue(admin, op, providers=["a","b"], **options)["secret"]
    for a.mode in ("empty", "multiple", "index", "revision", "model", "width",
                   "nonfinite", "zero", "fingerprint", "header"):
        post(data, key, 502, headers=pin_a)
        a.mode = ""
        post(data, control, headers=pin_a)
    assert not b.calls and not cloud.calls
    a.mode = ""
    assert "segments" not in post(data, key, path=STT, headers=pin_a)
    assert "service" not in latest()["usage"]
    preview = call(admin, PREVIEW, op, dict(plan, model="stt", operation="audio.transcribe",
                   profile="openai.transcription.v1", parameters=dict(diar, file=True)))
    assert preview["selected"] == "b.stt"
    assert dict(offering="a.stt", reason="features") in preview["rejected"]
    assert dict(offering="c.stt", reason="privacy_chain") in preview["rejected"]
    assert post(data, key, path=STT, extra=diar)["segments"][0]["speaker"] == "speaker_0"
    row = latest()
    assert row["usage_source"] == "mixed"
    assert measured(row) == dict(audio_seconds=3, diarized_segments=3, diarized_speakers=2,
                                          normalize_ms=4, vad_ms=0, decode_ms=20, diarization_ms=15)
    for b.mode in ("plain", "missing", "unassigned", "reversed"):
        post(data, key, 502, path=STT, extra=diar)
        b.mode = ""
        post(data, control, path=STT, extra=diar)
    assert len(b.calls) == 9 and not cloud.calls
    def report():
        return call(admin, ADMIN + "/analytics", op, dict(hours=1, group="node",
                    filters={"key_id": grant["key_id"]}))
    wait_until(lambda: "service.diarized_segments" in report()["metrics"])
    metrics = {k: v for k, v in report()["metrics"].items() if k.startswith("service.")}
    for name in ("service.processing_ms", "service.rtf"):
        total, count = metrics.pop(name)
        assert count == 2 and total > 0
    assert metrics == {"service.audio_seconds": [4.2, 2], "service.diarized_segments": [3, 1],
                       "service.diarized_speakers": [2, 1], "service.single_speaker": [0, 1],
                       "service.clean_duration_ms": [900, 1], "service.speech_ratio": [0.9, 1],
                       "service.overlap_ratio": [0.1, 1], "service.normalize_ms": [7, 2],
                       "service.embedding_ms": [29.5, 1], "service.vad_ms": [0, 1],
                       "service.decode_ms": [20, 1], "service.diarization_ms": [15, 1]}
    a.mode = b.mode = "standard"
    shared = dict(api_queue_ms=0, upstream_ms=15, normalize_ms=1.1, audio_seconds=2)
    post(data, key)
    assert measured(latest()) == dict(shared, **quality, embedding_ms=5)
    post(data, key, path=STT, headers=pin_a)
    assert measured(latest()) == dict(shared, vad_ms=1, decode_ms=2)
    post(data, key, path=STT, extra=diar)
    assert measured(latest()) == dict(shared, vad_ms=1, decode_ms=2, audio_seconds=3,
                                               diarization_ms=10, diarized_segments=3, diarized_speakers=2)
    wait_until(lambda: report()["metrics"].get("service.upstream_ms") == [45, 3])
    assert report()["metrics"]["service.api_queue_ms"] == [0, 3]
    view = json.dumps([call(admin, CONSOLE, op)["requests"], report()])
    assert all(value not in view for value in (key, remote, op, "private-", "0.0625", "speaker_0", "speaker_1"))


def spaces(root, admin, op, a):
    old = call(admin, CONFIG, op)
    for width, fingerprint in [(256, "incompatible-space"), (192, FP)]:
        def mutate(r):
            r["models"][-1].update(output_fingerprint=fingerprint)
            r["deployments"][0]["offerings"][-1].update(
                output_fingerprint=fingerprint, domains={"dimensions": dict(min=width, max=width)})
        folder = root / "staged/next"
        folder.mkdir(parents=True)
        digest = bundle(folder, {"a": a}, mutate, extra=contracts)
        folder.rename(folder.with_name(digest))
        result = change(admin, op, old["revision"], CONFIG + "/activate", dict(digest=digest), 409)
        assert result["error"]["code"] == "embedding_space_conflict"
    assert call(admin, CONFIG, op) == old


def main(root):
    with backend(handler=Speech) as a, backend(handler=Speech) as b, backend(tls(root)) as cloud:
        a.mode = b.mode = ""
        key = root / "external.key"
        key.write_text(secrets.token_hex(32))
        origin = f"https://local-app.invalid:{cloud.server_port}"
        pins = root / "pins.json"
        pins.write_text(json.dumps([dict(deployment="c-01", origin=origin, ip="127.0.0.1",
            external_provider="c", bearer_file=str(key), ca_file=str(root / "ca.pem"))]))

        def setup(r, routes, bindings):
            contracts(r, routes, bindings)
            r["providers"][-1].update(data_policy="external", processing_chain_private=False)
            r["deployments"][-1].update(base_url=origin,
                auth={"mode": "file", "ref": "file:/run/secrets/external.key"})

        with patch.dict(os.environ, ZATO_ORIGINS=str(pins)), gateway(
                root, {"a": a, "b": b, "c": cloud}, extra=setup) as (data, admin, op, log):
            exercise(data, admin, op, a, b, cloud)
            spaces(root, admin, op, a)
            assert all(v not in log.read_text() for v in
                       ("0.0625", "private-", "speaker_0", "speaker_1", key.read_text()))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        main(Path(temp))
    print("PASS speaker vectors, immutable space, cancellation, diarized segments, private-only")
