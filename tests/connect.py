"""Private setup, probe, inspect, activate, restart and use only a scoped key."""
from pathlib import Path
import json
import os
import secrets
import subprocess
import tempfile

from activation import serve, CONFIG
from core import ADMIN, CONSOLE, call, chat, issue, wait_until
from discovery import Catalog, models, DISC, OLD, NEW
from mock_chat import BIN, ROUTE, backend, bundle
from decisions import ANSWERS
from text import Text

CONNECT = ADMIN + "/connect"


class Provider(Catalog):
    def do_POST(self):
        if self.path == "/v1/audio/speech":
            from job_fixture import RESULT
            req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert req == dict(model="tiny-voice", input="Hello.", voice="test", response_format="wav")
            self.send_response(200)
            self.send_header("Content-Type","audio/wav")
            self.end_headers()
            self.wfile.write(RESULT)
            return
        if self.path in ("/v1/audio/diarize","/v1/audio/vad"):
            from media import unpack
            fields = unpack(self.headers["Content-Type"], self.rfile.read(int(self.headers["Content-Length"])))
            assert fields["file"].startswith(b"RIFF") and len(fields["file"]) == 64044
            row = dict(start=0, end=1)
            if self.path.endswith("diarize") and not self.server.wrong:
                row["speaker"] = "one"
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.end_headers()
            self.wfile.write(json.dumps(dict(model=fields["model"].decode(),segments=[row])).encode())
            return
        if self.path == "/v1/embeddings":
            self.path = "/engine/embed"
            return Text.do_POST(self)
        if self.path == "/v1/systemone":
            req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            reply = dict(model=req["model"], answers=dict(
                received=ANSWERS["refund"], team=dict(type="choice", choice="order",
                    probabilities=dict(order=0.9, other=0.1), confidence=0.8),
                urgency=dict(ANSWERS["urgency"], legend={"0":"Low","1":"Medium","2":"High"})),
                usage=dict(input_tokens=42, output_tokens=0))
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.end_headers()
            self.wfile.write(json.dumps(reply).encode())
            return
        super().do_POST()


def test(root, app, peer):
    db = root / "control.db"
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    def configure(registry):
        registry["providers"].append(dict(id="unused",label="Studio",data_policy="private",
                                          processing_chain_private=True))
    bundle(root, {"a":app}, configure)
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    for service in [app,peer]:
        service.scans = 0
        service.wrong = False
        service.catalog = models("a-internal","tiny","vec","choice")
        service.catalog["data"][1].update(context_length=262144, max_output_tokens=-1,
                                          top_provider=dict(max_completion_tokens=17))
        service.catalog["data"][1]["architecture"] = dict(
            input_modalities=["text", "image", "video", "bogus", "remote_media"],
            output_modalities=["audio", "text"])
        service.catalog["data"][-1]["capabilities"]=["decisions"]
    secret = secrets.token_hex(24)
    card = dict(node="peer",owner="Alex",origin=f"http://127.0.0.1:{peer.server_port}/v1",
                key=secret,slots=2,window=dict(days=list(range(7)),start=0,end=24))
    with serve(root,db,env) as (admin,data):
        def post(body,status=200,path=CONNECT):
            rev = call(admin, CONFIG, op)["revision"]
            return call(admin,path,op,body,status,{"If-Match":f'"{rev}"'})

        def publish(body):
            before=call(admin, CONFIG, op)
            preview=post(body)
            assert preview["elapsed_ms"] >= 0
            assert secret not in json.dumps(preview)
            assert call(admin, CONFIG, op)==before
            info=post(dict(digest=preview["digest"]),path=ADMIN+"/console/inspect")
            assert not info["impact"]["required"]
            post(dict(digest=preview["digest"]),path=CONFIG+"/activate")
            wait_until(lambda:all(n["state"]=="ready" for n in call(admin,CONSOLE,op)["nodes"]))

        call(admin,CONNECT,op,card,428)
        assert dict(id="unused",owner="Studio",external=False) in call(admin,CONSOLE,op)["providers"]
        post(dict(card,node="unused"),400)
        post(dict(card,origin=card["origin"]+"/other"),400)
        post(dict(card,node="a-01"),400)
        post(dict(card,provider="bad/name"),400)
        post(dict(card,provider="a"),400)  # Cannot relabel an existing provider.
        post(dict(card,provider="a",owner=None,external=True),400)
        post(dict(node="a-01",provider="other"),400)
        post(dict(card,key="op_operator"),400)
        post(dict(card,key="zk_client"),400)
        post(dict(card,key="zs_session"),400)
        post(dict(card,key="Bearer zs_session"),400)
        assert not peer.scans
        post(dict(card,window=dict(days=[0],start=0,end=10,until=1)),400)
        post(dict(card,window=dict(days=[],start=0,end=10)),400)
        assert post(card)["models"][1]["profiles"]==["decision.evaluate"]
        tiny = next(m for m in post(card)["models"] if m["id"] == "tiny")
        assert tiny["token_hints"] == dict(context=262144, output=17)
        assert tiny["media"] == ["input_image", "input_video", "output_audio"]
        before=peer.scans
        for name in ("chat/default","demo/chat@r1","a/chat/default"):
            error=post(dict(card,model="tiny",operation="llm.chat",public=name),400)
            assert error["error"]["code"]=="model_name_taken"
        error=post(dict(card,model="tiny",operation="llm.chat",public="bad name"),400)
        assert error["error"]["code"]=="invalid_model_name" and before==peer.scans
        post(dict(card,model="choice",operation="llm.chat"),400)
        peer.wrong=True
        post(dict(card,model="tiny",operation="llm.chat"),502)
        peer.wrong=False
        publish(dict(card,model="tiny",operation="llm.chat",stream=True))
        assert not any(secret.encode() in p.read_bytes() for p in (root/"staged").rglob("*") if p.is_file())
        assert peer.calls[0][1]["Authorization"]=="Bearer "+secret
        key=issue(admin,op,providers=["peer"],models=["tiny"])["secret"]
        assert call(data,ROUTE,key,chat(model="tiny"))["model"]=="tiny"
        row = call(data, "/api/v1/catalog", key)["offers"][0]
        assert row["token_hints"] == tiny["token_hints"]
        assert "max_tokens" not in row["domains"] and row["max_input_bytes"] == 8388608
        assert {"tools", "reasoning_effort", "user", "stream_options"} <= set(row["parameters"])
        assert set(row["features"]) == {"sse", *tiny["media"]}
        assert {"audio", "modalities"} <= set(row["parameters"])
        call(data, ROUTE, key, chat(model="tiny", max_tokens=32768, reasoning_effort="low"))
        assert peer.calls[-1][2]["max_tokens"] == 32768
        for stream in (False, True):
            for case in ("tools", "reasoning"):
                check = dict(node="peer", model="tiny", stream=stream, external=False, case=case)
                assert post(check,path=ADMIN+"/check-model")["outcome"]=="ok"
                body = peer.calls[-1][2]
                if case=="tools":
                    assert body["tools"][0]["function"]["name"] == "ping"
                else:
                    assert body["reasoning_effort"] == "none"
        peer.catalog["data"][1].update(context_length=8192, top_provider={}, max_tokens=999)
        post(dict(node="peer", action="scan"), path=ADMIN + "/discovery")
        assert call(data, "/api/v1/catalog", key)["offers"][0]["token_hints"] == {"context": 8192}
        change_key=ADMIN+"/deployments/peer/key"
        second=secrets.token_hex(24)
        post(dict(key="zs_forbidden"),400,change_key)
        post(dict(key=second),path=change_key)
        wait_until(lambda:all(n["state"]=="ready" for n in call(admin,CONSOLE,op)["nodes"]))
        call(data,ROUTE,key,chat(model="tiny"))
        assert peer.calls[-1][1]["Authorization"]=="Bearer "+second
        assert not app.calls
        personal=secrets.token_hex(24)
        post(dict(key=personal),path=ADMIN+"/deployments/a-01/key")
        wait_until(lambda:all(n["state"]=="ready" for n in call(admin,CONSOLE,op)["nodes"]))
        assert call(admin,ADMIN+"/deployments/a-01/settings",op)["auth_mode"]=="file"
        post(dict(reason="test",reserve_for="owner",max_inflight=2,timeout_secs=30,
                  draining=False),path=ADMIN+"/deployments/peer/settings")
        for name,cap,operation in [("detector","vad","audio.vad"),("speakers","diarization","audio.diarize")]:
            app.catalog["data"].append(dict(id=name,capabilities=[cap]))
            query = dict(node="a-01",model=name,operation=operation)
            if cap == "diarization":
                app.wrong=True
                post(query,502)
                app.wrong=False
            publish(query)
        from job_fixture import RESULT
        app.catalog["data"].append(dict(id="tiny-voice", task="tts"))
        speech = dict(node="a-01", model="tiny-voice", operation="audio.speak", voice="test")
        for size in (0, 268435457):
            post(dict(speech, max_output_bytes=size), 400)
        post(dict(speech, max_output_bytes=len(RESULT)-1), 502)
        publish(dict(speech, max_output_bytes=len(RESULT)))
        speaker = issue(admin,op,operations=["audio.speak"],providers=["a"],models=["tiny-voice"])["secret"]
        assert call(data,"/api/v1/catalog",speaker)["offers"][0]["max_output_bytes"] == len(RESULT)
        publish(dict(node="a-01",model="choice",operation="decision.evaluate"))
        publish(dict(node="a-01",model="vec",operation="text.embed"))
        assert app.calls[-1][1]["Authorization"]=="Bearer "+personal
        client=issue(admin,op,operations=["decision.evaluate"],providers=["a"],
                     models=["choice"])["secret"]
        fp=call(data,"/v1/models",client)["data"][0]["output_fingerprint"]
        body=dict(model="choice",state="The order arrived.",questions=dict(
            received=dict(type="noul",instructions="Delivered?"),
            team=dict(type="choice",instructions="Topic",criteria=dict(order="Order",other="Other")),
            urgency=dict(type="score",instructions="Urgency",criteria=["Low","Medium","High"])))
        assert call(data,"/v1/systemone",client,body,200,
                    {"X-Zato-Output-Fingerprint":fp})["answers"]["team"]["choice"]=="order"
        scan=dict(node="peer",action="scan")
        peer.catalog=models("tiny","vec",OLD)
        post(scan,path=DISC)
        peer.catalog=models("tiny","another",NEW)
        events=post(scan,path=DISC)["history"]
        assert {(e["kind"],e["model"],e["previous"]) for e in events[:3]}=={
            ("changed",NEW,OLD),("removed","vec",None),("added","another",None)}
        assert post(scan,path=DISC)["history"]==events
        # A shared provider grants no additional models to a scoped key.
        for node, provider in [("worker", "peer"), ("lab-node", "lab")]:
            connection = dict(node=node, provider=provider, origin=card["origin"], key=secret)
            assert post(connection)["models"]
            publish(dict(connection, model="tiny", operation="llm.chat", public=node+"-chat"))
            added = next(n for n in call(admin, CONSOLE, op)["nodes"] if n["id"] == node)
            assert added["provider"] == provider and added["capacity_group"] == node
            assert added["owner"] == ("Alex" if provider == "peer" else "lab")
        assert {m["id"] for m in call(data,"/v1/models",key)["data"]} == {"tiny"}
    with serve(root,db,env) as (admin,data):
        wait_until(lambda:all(n["state"]=="ready" for n in call(admin,CONSOLE,op)["nodes"]))
        nodes = {n["id"]:n for n in call(admin,CONSOLE,op)["nodes"]}
        assert nodes["peer"]["reserve_for"]=="owner"
        assert nodes["worker"]["provider"]=="peer" and nodes["lab-node"]["provider"]=="lab"
        assert nodes["worker"]["capacity_group"]=="worker" and not nodes["worker"]["reserve_for"]
        assert {m["id"] for m in call(data,"/v1/models",key)["data"]} == {"tiny"}
        assert post(dict(node="peer",action="view"),path=DISC)["history"]==events
        markers=call(admin,ADMIN+"/analytics",op,dict(hours=1,group="operation"))["events"]
        assert any(m["action"]=="config.activate" for m in markers)
        limits,=[m for m in markers if m["action"]=="deployment.settings"]
        assert limits["node"]=="peer" and limits["max_inflight"]==2 and limits["timeout_secs"]==30
        assert "reason" not in limits
        assert call(data,ROUTE,key,chat(model="tiny"))["model"]=="tiny"

        assert peer.calls[-1][1]["Authorization"]=="Bearer "+second

if __name__=="__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Provider) as app, backend(handler=Provider) as peer:
        test(Path(work),app,peer)
    print("PASS connection, scoped key, schedule, reservation, six profiles, restart")
