"""Model forms against one temporary loopback gateway and adapter."""
import argparse
import base64
from functools import partial
import json
import os
from pathlib import Path
import secrets
import tempfile
import threading
from unittest.mock import patch

import decisions
import images
import job_fixture as music
import media
import speech
from core import CONSOLE, call, gateway, issue
from forms import run_browser
from mock_chat import backend
from transport import tls


def operations(origin, registry, routes, bindings):
    music.music(registry, routes, bindings)
    images.images(registry, routes, bindings)
    profiles = {**decisions.PROFILES, decisions.NEURALDEEP: "neuraldeep.decisions.v1"}
    decisions.decisions(registry, routes, bindings, profiles=profiles)
    for name, profile in [("vad","zato.vad.v1"),("diarize","zato.diarization.v1")]:
        media.add(registry,routes,bindings,name,"audio."+name,profile,"/v1/audio/"+name,
                  "multipart","json",["file"])
    speech.contracts(registry, routes, bindings)
    for node in registry["deployments"]:
        stt, tts, speaker = node["offerings"][-3:]
        stt["limits"]["max_audio_seconds"] = 60
        tts["limits"]["max_input_chars"] = 16
        speaker["limits"]["max_audio_seconds"] = 10
        stt["features"] = ["diarization"]
        stt["domains"] = {"language": ["ru", "en"]}
        tts["parameters"] = [*tts["parameters"], "language"]
        tts["domains"] = {"language": ["Auto", "Russian", "English"],
                          "voice": ["vivian", "serena"]}
    registry["providers"][1].update(data_policy="external", processing_chain_private=False)
    remote = registry["deployments"][1]
    offers = {o["operation"]: o for o in remote["offerings"]}
    track, picture = offers[music.OP], offers[images.OP]
    track.update(parameters=["prompt", "duration"], domains={"duration": {"min": 1, "max": 15}})
    picture["domains"] = {"size": ["512x512", "1024x1024"], "n": {"min": 1, "max": 1},
                          "response_format": ["b64_json"]}
    remote.update(base_url=origin, offerings=[stt, tts, speaker, track, picture],
                  auth={"mode": "file", "ref": "file:/run/secrets/synthetic"})


class Applications(music.Adapter):
    def do_POST(self):
        if self.path in ("/engine/vad","/engine/diarize"):
            parts = media.unpack(self.headers["Content-Type"],self.rfile.read(int(self.headers["Content-Length"])))
            assert parts["file"] == music.RESULT and parts["model"] == self.path.split("/")[-1].encode()+b"-internal"
            segment = dict(start=0.1,end=1.5)
            if self.path.endswith("diarize"):
                segment["speaker"] = "<b>One</b>"
            return self.reply(200,dict(segments=[segment]))
        if self.path in ("/engine/stt", "/engine/tts", "/v1/audio/embeddings"):
            raw = self.rfile.read(int(self.headers["Content-Length"]))
            assert not self.headers.get("Cookie")
            assert b"private-upload" not in raw and not self.headers.get(speech.HEADER)
            tts = self.path == "/engine/tts"
            body = json.loads(raw) if tts else media.unpack(self.headers["Content-Type"], raw)
            self.server.calls.append((self.path, body))
            if hasattr(self.server, "secret"):
                assert self.headers["Authorization"] == "Bearer " + self.server.secret
                return self.reply(200, music.RESULT if tts else {"text": "Речь <b>здесь</b>"})
            assert not self.headers.get("Authorization")
            if self.path == "/engine/stt":
                return self.reply(200, dict(text="Первый. Второй.", segments=[
                    dict(speaker="Голос <b>1</b>", text="Первый.", start=0, end=2.2),
                    dict(speaker="Голос 2", text="<i>Второй.</i>", start=62, end=65)]))
            item = dict(object="embedding", index=0, embedding=speech.VECTOR)
            return self.reply(200, dict(object="list", model=speech.MODEL, model_revision="test-r1",
                data=[item], usage=dict(audio_seconds=1.2), quality=dict(speech_ratio=0.9,
                overlap_ratio=0.15, single_speaker=False, clean_duration_ms=900, snr_db=20)))
        if self.path == "/engine/image":
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            self.server.calls.append((self.path, body, self.headers))
            png = base64.b64encode(images.png(body["size"])).decode()
            return self.reply(200, dict(created=123456, data=[dict(b64_json=png)]))
        if self.path == decisions.NEURALDEEP:
            usage = dict(questions=1, options=3, state_tokens=5,
                         state_truncated=True, units_charged=1)
            answer = dict(decisions.ANSWERS["team"], confidence=0.76)
            self.server.reply = dict(decisions.REPLY, usage=usage, answers={"answer": answer})
            return decisions.Decisions.do_POST(self)
        if self.path in decisions.PROFILES:
            native = self.path == decisions.NATIVE
            kind = "team" if native else ("urgency" if self.server.scored else "refund")
            if not native:
                self.server.scored = True
            answer = decisions.ANSWERS[kind]
            reply = dict(decisions.REPLY, answers={"answer": answer})
            if native:
                reply["provenance"] = decisions.PROVENANCE
            self.server.reply = reply
            return decisions.Decisions.do_POST(self)
        if self.path == music.SUBMIT and len(self.server.jobs) == 1:
            self.server.mode = "lost"
        return super().do_POST()

    def do_GET(self):
        # Refresh the first job before cancellation and finish the second.
        if self.path.endswith("/result") and ("GET", self.path) in self.server.calls:
            self.server.mode = "expired"
        if self.path.startswith(music.JOBS):
            for index, job in enumerate(self.server.jobs.values()):
                if self.path == music.JOBS + job["id"] and job["status"] == "queued":
                    job["status"] = "running" if index == 0 else "succeeded"
        super().do_GET()


def check_calls(app, remote):
    assert [row for row in app.calls if row[0] in ("/engine/stt", "/v1/audio/embeddings")] == [
        ("/engine/stt", dict(model=b"stt-internal", response_format=b"diarized_json",
                             file=music.RESULT)),
        ("/v1/audio/embeddings", dict(model=b"wespeaker", dimensions=b"256", file=music.RESULT)),
    ]
    assert [row for row in remote.calls if row[0] in ("/engine/tts", "/engine/stt")] == [
        ("/engine/tts", dict(model="tts-internal", input="browser-speech", voice="serena",
                             language="Russian", response_format="wav")),
        ("/engine/stt", dict(model=b"stt-internal", language=b"ru", file=music.RESULT)),
    ]
    assert len(remote.calls) == 4 and len(remote.submits) == 1
    _, sent, auth = remote.submits[0]
    assert sent == dict(model="music-internal", prompt="browser-short", duration=15)
    assert auth["Authorization"] == "Bearer " + remote.secret
    picture, = (row for row in remote.calls if row[0] == "/engine/image")
    assert picture[1] == dict(model="image-internal", prompt="browser-square", size="512x512",
                              n=1, response_format="b64_json")
    assert picture[2]["Authorization"] == "Bearer " + remote.secret
    assert len(app.jobs) == len(app.submits) == 2
    for _, sent, _ in app.submits:
        assert sent == dict(model="music-internal", prompt="browser-melody",
                            duration=30, lyrics="browser-lyrics")
    first, second = app.jobs.values()
    assert first["status"] == "cancelled" and second["status"] == "succeeded"
    assert ("GET", music.JOBS + second["id"] + "/result") in app.calls
    image, choice, noul, score, nd = [row for row in app.calls if len(row) == 3]
    assert image[0] == "/engine/image"
    assert image[1]["model"] == "image-internal" and image[1]["size"] == "256x256"
    assert image[1]["response_format"] == "b64_json" and image[1]["prompt"] == "browser-image"
    for (route, _, body), path, kind in ((choice, decisions.NATIVE, "choice"),
                                         (noul, decisions.TYPED, "noul"),
                                         (score, decisions.TYPED, "score"),
                                         (nd, decisions.NEURALDEEP, "choice")):
        question = dict(type=kind, instructions="browser-instructions")
        if kind == "choice":
            question["criteria"] = dict.fromkeys(["technical", "billing", "fraud"])
        if kind == "score":
            question["criteria"] = ["Can wait", "Today", "Blocking"]
        assert route == path and body == dict(model=decisions.UPSTREAM, state="browser-state",
                                              questions={"answer": question})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--remote", metavar="SSH_HOST")
    parser.add_argument("--browser", choices=["chromium", "webkit"], default="chromium")
    args = parser.parse_args()
    with (tempfile.TemporaryDirectory() as temp, music.adapter(Applications) as app,
          backend(tls(Path(temp)), handler=Applications) as remote):
        app.scored = False
        root = Path(temp)
        origin = f"https://local-app.invalid:{remote.server_port}"
        remote.secret = secrets.token_hex(32)
        remote.lock = threading.Lock()
        remote.received = threading.Event()
        remote.jobs, remote.submits, remote.mode = {}, [], ""
        secret = root / "synthetic"
        secret.write_text(remote.secret)
        pins = root / "pins.json"
        pins.write_text(json.dumps([dict(deployment="b-01", origin=origin, ip="127.0.0.1",
            ca_file=str(root / "ca.pem"), external_provider="b", bearer_file=str(secret))]))
        with patch.dict(os.environ, ZATO_ORIGINS=str(pins)), gateway(
                root, {"a": app, "b": remote}, extra=partial(operations, origin)
        ) as (data, admin, op, log):
            features = (music, images, decisions)
            key = issue(admin, op, operations=[f.OP for f in features]+["audio.speak", "audio.transcribe", speech.OP,"audio.vad","audio.diarize"],
                        models=[f.MODEL for f in features]+["demo/stt@r1", "demo/tts@r1", speech.MODEL,"demo/vad@r1","demo/diarize@r1"],
                        providers=["a", "b"], private_only=False)["secret"]
            # The runner passes its fixture payload via stdin, outside the SSH command.
            run_browser(args, admin, data, op, {"key": key}, source=Path(__file__).with_suffix(".cjs"))
            check_calls(app, remote)
            view = call(admin, CONSOLE, op)
            grant, = (k for k in view["keys"] if k["tenant"] == "ui-media")
            assert set(grant["policy"]["operations"]) == {images.OP, music.OP}
            assert set(grant["policy"]["models"]) == {images.MODEL, music.MODEL}
            assert grant["policy"]["private_only"]
            visible = json.dumps(view) + log.read_text()
            assert all(value not in visible for value in (
                op, key, remote.secret, "private-upload", "browser-", "iVBORw0KGgo", "[0.0625,", "<i>"))


if __name__ == "__main__":
    main()
