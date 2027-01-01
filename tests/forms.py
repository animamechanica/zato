"""Exercise the embedded console, with disposable keys and local Chat fixtures."""
import argparse
import base64
import json
import os
import shlex
import secrets
from unittest.mock import patch
from transport import tls
import sqlite3
from pathlib import Path
import subprocess
import tempfile

from core import ADMIN, CONSOLE, backend, call, gateway
from logging_options import Collector
from media import audio
from mock_chat import App, bundle
from text import FINGERPRINT, HEADER, Text, text


class ConsoleApp(Text):
    def do_GET(self):
        if self.path == "/v1/models":
            body = json.dumps(dict(data=[dict(id=name,context_length=262144,max_output_tokens=8192) for name in
                ["a-internal","new-model-sha256-"+"d"*64]])).encode()
        elif self.path == "/metrics":
            body = b"""llamacpp:requests_processing 1
llamacpp:requests_deferred 2
llamacpp:predicted_tokens_seconds 75
llamacpp:prompt_tokens_seconds 230
llamacpp:kv_cache_usage_ratio 0.1
gufo_prefix_cache_hits_total 850
gufo_prefix_cache_queries_total 1000
gufo_time_to_first_token_seconds_count 10
gufo_time_to_first_token_seconds_sum 5
gufo_request_queue_seconds_count 10
gufo_request_queue_seconds_sum 0.1
"""
        elif self.path == "/props":
            body = b'{"total_slots":3,"default_generation_settings":{"n_ctx":262144}}'
        else:
            return super().do_GET()
        self.send_response(200)
        if self.path == "/v1/models":
            self.send_header("Content-Type","application/json")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path in ("/engine/chat","/v1/chat/completions"):
            return App.do_POST(self)
        if self.path == "/v1/systemone":
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(404)
            self.end_headers()
            return
        if self.path == "/v1/embeddings":
            self.path = "/engine/embed"
        return super().do_POST()


def chat_files(registry, routes, bindings):
    registry["deployments"][0]["offerings"][0]["provider_tokens"] = dict(context=262144, output=8192)
    registry["deployments"][0]["offerings"][0]["features"].extend(
        ["input_image","input_audio","input_video","input_file"])


def operations(registry, routes, bindings):
    chat_files(registry, routes, bindings)
    audio(registry, routes, bindings)
    registry["deployments"][0]["offerings"][-2]["features"] = ["diarization"]
    text(registry, routes, bindings)


def run_browser(args, admin, data, op, digest, source=None, *, timeout=100):
    source = source or Path(__file__).with_suffix(".cjs")
    command = ["node", source]
    shots = os.environ.get("ZATO_SHOTS")
    if args.remote:
        # Forward just the two disposable loopback listeners. Avoid unrelated
        # local port forwards in the user's normal SSH host configuration.
        host = args.remote
        if host.startswith("-"):
            raise ValueError("Invalid SSH host")
        resolved = subprocess.check_output(["ssh", "-G", "-T", host], text=True)
        name = next(s.split()[1] for s in resolved.splitlines() if s.startswith("hostname "))
        command = ["ssh", "-o", "BatchMode=yes", "-F", "none", "-o", "HostName=" + name,
                   "-o", "ExitOnForwardFailure=yes", "-T"]
        for port in (admin.rsplit(":", 1)[1], data.rsplit(":", 1)[1]):
            command.extend(["-R", f"127.0.0.1:{port}:127.0.0.1:{port}"])
        remote = ["env", "ZATO_SHOTS=" + ("-" if shots else "")]
        if os.environ.get("ZATO_BROWSER_NODE_PATH"):
            remote.append("NODE_PATH=" + os.environ["ZATO_BROWSER_NODE_PATH"])
        command.extend([host, shlex.join(remote + ["node", "-e", source.read_text()])])
    if getattr(args, "walk", False):
        assert shots
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) as child:
            line = json.dumps(dict(op=op, admin=admin, browser=args.browser,
                                   origin=args.origin))
            while line != "quit":
                print(line, file=child.stdin, flush=True)
                payload = child.stdout.readline().strip()
                if not payload:
                    raise RuntimeError("Browser closed")
                (Path(shots) / "walk.png").write_bytes(base64.b64decode(payload))
                line = input("walk> ")
            print("quit", file=child.stdin, flush=True)
        return
    output = subprocess.check_output(
        command, input=json.dumps({"op": op, "admin": admin, "data": data,
                                   "digest": digest, "browser": args.browser}),
        text=True, timeout=timeout)
    for line in output.splitlines():
        if line.startswith("PNG ") and shots:
            _, name, payload = line.split()
            if not name.replace("-", "").isalnum():
                raise ValueError("invalid screenshot name")
            (Path(shots) / (name + ".png")).write_bytes(base64.b64decode(payload))
        else:
            print(line)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--remote", metavar="SSH_HOST")
    parser.add_argument("--first", action="store_true")
    parser.add_argument("--review", action="store_true")
    parser.add_argument("--map", action="store_true")
    parser.add_argument("--telemetry", action="store_true")
    parser.add_argument("--peers",action="store_true")
    parser.add_argument("--layout", action="store_true")
    parser.add_argument("--pricing", action="store_true")
    parser.add_argument("--network", action="store_true")
    parser.add_argument("--walk", action="store_true")
    parser.add_argument("--browser", choices=["chromium", "webkit"], default="chromium")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp, backend(handler=ConsoleApp) as a, backend(tls(Path(temp))) as b:
        root = Path(temp)
        if args.network:
            with gateway(root, {"a": a}, stderr_logs=False) as (data, admin, op, _):
                run_browser(args, admin, data, op, None, Path(__file__).with_name("network.cjs"))
            return
        if args.pricing:
            from core import issue
            with gateway(root, {"a": a}, extra=operations, stderr_logs=False) as (data, admin, op, _):
                token = issue(admin, op, providers=["a"])["secret"]
                run_browser(args, admin, data, op, token, Path(__file__).with_name("pricing.cjs"))
            return
        if args.telemetry:
            from core import ROUTE, chat, issue
            from telemetry import stack
            with stack(root) as (data, admin, op, _):
                key = issue(admin, op, providers=["c"])["secret"]
                for app in ("notes", "notes", "editor"):
                    call(data, ROUTE, key, chat(), headers={"X-Zato-App": app})
                run_browser(args, admin, data, op, None, Path(__file__).with_name("telemetry.cjs"))
            return
        if args.first:
            from connect import Provider
            from quickstart import EXE, start
            state = root/"state"
            subprocess.check_output([EXE,"init",state])
            with backend(handler=Provider) as model:
                model.scans, model.wrong = 0, False
                model.catalog = {"data":[dict(id="tiny",capabilities=["chat"]),
                    dict(id="tiny-voice",task="tts"),
                    dict(id="silero-vad",capabilities=["vad"]),
                    dict(id="nemotron-3-diarization",capabilities=["diarization"])]}
                with start(state, {"ZATO_GUEST_ORIGIN":"https://guest.invalid:4433"}) as (admin,data):
                    op=(state/"operator.key").read_text()
                    run_browser(args,admin,data,op,{"origin":f"http://127.0.0.1:{model.server_port}"},
                                Path(__file__).with_name("first.cjs"))
                    view=call(admin,CONSOLE,op)
                    assert {m["id"] for m in view["models"]}=={m["id"] for m in model.catalog["data"]}
            return
        if args.peers:
            from peers import Engine, MODELS, OPS
            from core import issue
            peer = root / "remote"
            peer.mkdir()
            with backend(handler=Engine) as engine, gateway(peer, {"a":engine}, extra=text) as remote, gateway(root, {"a":a}) as local:
                data,admin,op,_=local
                def grant(gateway_key):
                    return issue(remote[1],remote[2],providers=["a"],operations=OPS,models=MODELS,
                                 gateway=gateway_key)["secret"]
                setup=dict(origin=remote[0],key=grant(True),replacement=grant(True),regular=grant(False))
                run_browser(args,admin,data,op,setup,Path(__file__).with_name("peer_forms.cjs"))
                view=call(admin,CONSOLE,op)
                assert view["nodes"][-1]["kind"]=="zato"
                assert view["keys"][0]["policy"]["gateway"]
                assert all(k not in json.dumps(view) for k in (setup["key"],setup["replacement"]))
            return
        origin = f"https://local-app.invalid:{b.server_port}"
        secret = root / "synthetic"
        secret.write_text(secrets.token_hex(32))
        pins = root / "pins.json"
        pins.write_text(json.dumps([dict(deployment="b-01", origin=origin, ip="127.0.0.1",
            ca_file=str(root / "ca.pem"), external_provider="b", bearer_file=str(secret))]))

        def configure(registry):
            registry["providers"][1].update(data_policy="external", processing_chain_private=False)
            registry["deployments"][1].update(base_url=origin,
                auth={"mode": "file", "ref": "file:/run/secrets/synthetic"})

        if args.review or args.map:
            from core import issue
            from mock_chat import MODEL
            public = "neuraldeep/qwen3.6-unlim-noreason"
            long_id = "pyannote/wespeaker-voxceleb-resnet34-LM"
            servers = {"a": a, "b": b}

            def setup(registry, routes, bindings):
                configure(registry)
                home, away = registry["deployments"]
                for model in [public, long_id]:
                    registry["models"].append(dict(registry["models"][0], id=model))
                home["offerings"].append(dict(home["offerings"][0], id="a.long",
                                               upstream_model="long", model=long_id))
                away["offerings"][0]["model"] = public
                registry["aliases"].update({"chat/unlim": public, "chat/old": MODEL})

            def update(registry):
                del registry["aliases"]["chat/old"]
                registry["aliases"].update({"speaker/wespeaker": long_id, "chat/default": public})

            with patch.dict(os.environ, ZATO_ORIGINS=str(pins)), gateway(
                    root, servers, extra=setup) as (data, admin, op, _):
                issue(admin, op, providers=["a"], models=[MODEL, long_id])
                if args.map:
                    grant = issue(admin, op, providers=["a"], models=[MODEL], max_inflight=3)
                    run_browser(args, admin, data, op, dict(model=long_id, public=public),
                                Path(__file__).with_name("map.cjs"))
                    view = call(admin, CONSOLE, op)
                    key = next(k for k in view["keys"] if k["id"] == grant["key_id"])
                    assert key["policy"] == dict(operations=["llm.chat"], models=[MODEL, long_id],
                        providers=["a"], private_only=True, max_inflight=3, allow_fallbacks=True)
                    catalog = call(data, "/v1/models", grant["secret"])
                    assert long_id in {m["id"] for m in catalog["data"]}
                    assert public not in {m["id"] for m in catalog["data"]}
                    return
                stage = root / "staged" / "new"
                stage.mkdir(parents=True)
                digest = bundle(stage, servers, update, extra=setup)
                stage.rename(stage.with_name(digest))
                rev = call(admin, ADMIN + "/config", op)
                run_browser(args, admin, data, op, digest, Path(__file__).with_name("review.cjs"))
                assert call(admin, ADMIN + "/config", op) == rev and not b.calls
            return

        with backend(handler=Collector) as sink, patch.dict(os.environ, ZATO_ORIGINS=str(pins)), gateway(
                root, {"a": a}, extra=chat_files, stderr_logs=False,
                otlp_port=sink.server_port if args.browser == "webkit" else None
        ) as (data, admin, op, path):
            sink.mode = "ok"
            if args.layout:
                run_browser(args, admin, data, op, None, Path(__file__).with_name("layout.cjs"), timeout=300)
                return
            initial = call(admin, ADMIN + "/config", op)
            stage = root / "staged" / "next"
            stage.mkdir(parents=True)
            digest = bundle(stage, {"a": a, "b": b}, configure, extra=operations, app_id="gufo")
            stage.rename(stage.with_name(digest))
            if args.walk:
                args.origin = f"http://127.0.0.1:{a.server_port}"
                run_browser(args, admin, data, op, digest, Path(__file__).with_name("walk.cjs"))
                return
            # Whole-console wall clock on a shared runner. Playwright still
            # enforces the much shorter per-interaction timeouts.
            run_browser(args, admin, data, op, digest, timeout=300)
            state = call(admin, CONSOLE, op)
            assert not state["logging"]["local"] and not state["logging"]["otel"]
            assert len(sink.calls) == (1 if args.browser == "webkit" else 0)
            assert all(b"browser-fixture" not in raw for _, _, raw in sink.calls)
            assert not state["keys"] and len(state["nodes"]) == 2
            assert state["config"]["digest"] == digest
            assert state["config"]["revision"] > initial["revision"]
            with sqlite3.connect(root / "control.db") as db:
                actions = db.execute("SELECT action FROM audit_events WHERE event_id > ? "
                                     "ORDER BY event_id", (initial["revision"],))
                assert [row[0] for row in actions] == [
                    "key.issue", "tenant.pause", "tenant.resume", "key.settings", "config.activate",
                    "config.activate", "key.revoke", "deployment.settings",
                    "deployment.settings", "config.activate", "key.issue", "key.revoke",
                    "key.issue", "key.revoke", "key.issue", "key.revoke"]
            assert "telemetry" not in state["nodes"][1]
            assert not set(b.probes).intersection({"/metrics", "/props", "/v1/status"})
            assert state["nodes"][0]["telemetry"]["format"] == "gufo"
            assert "gufo" not in state["nodes"][1]
            assert state["nodes"][0]["gufo"]["lanes"] == 3
            assert len(a.calls) == 6 and len(b.calls) == 1
            parts = a.calls[0][2]["messages"][0]["content"]
            assert [v["type"] for v in parts]==["text","image_url","input_audio","video_url","file"]
            assert parts[1]["image_url"]["url"].startswith("data:image/png;base64,")
            assert parts[2]["input_audio"]==dict(data="UklGRg==",format="wav")
            assert parts[3]["video_url"]["url"].startswith("data:video/mp4;base64,")
            assert parts[4]["file"]["filename"]=="agenda.pdf"
            assert [r[2].get("stream",False) for r in a.calls[1:3]] == [False,True]
            assert all(r[2]["model"]=="new-model-sha256-"+"d"*64 for r in a.calls[1:3])
            assert a.calls[3][2]["store"] is False
            assert a.calls[4][2]["input"] == "limit"
            assert a.calls[3][2]["input"] == a.calls[5][2]["input"] == "browser-fixture"
            assert HEADER not in a.calls[5][1]
            assert state["models"][-1]["output_fingerprint"] == FINGERPRINT
            assert b.calls[0][1]["Authorization"] == "Bearer " + secret.read_text()
            assert op not in path.read_text() and "browser-fixture" not in path.read_text()


if __name__ == "__main__":
    main()
