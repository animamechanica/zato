"""Actual gateway chains over loopback, disposable keys only."""
import json
import os
from contextlib import ExitStack
from pathlib import Path
import secrets
import sqlite3
import media
import subprocess
import tempfile
from uuid import uuid4
from unittest.mock import patch

from activation import serve, change, CONFIG
from core import ADMIN, CONSOLE, KEYS, call, chat, gateway, issue, request, wait_until
from mock_chat import App, BIN, MODEL, ROUTE, backend, bundle
from text import Text, text, EMBED, RESPONSES, FINGERPRINT, HEADER

CAT = "/api/v1/catalog"
CONNECT = ADMIN + "/connect"
ROTATE = ADMIN + "/deployments/peer/key"
MODELS = [MODEL, "demo/respond@r1", "demo/embed@r1"]
OPS = ["llm.chat", "llm.responses", "text.embed"]


class Engine(Text):
    def do_POST(self):
        if self.path == "/engine/chat":
            return App.do_POST(self)
        return super().do_POST()


def ready(admin, op):
    wait_until(lambda: all(n["state"] == "ready" for n in call(admin, CONSOLE, op)["nodes"]))


def test(root, leaf, other):
    a, b = root / "a", root / "b"
    a.mkdir()
    b.mkdir()
    db = a / "control.db"
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    bundle(a, {"b": other})
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    def multimodal(registry, routes, bindings):
        registry["deployments"][0]["offerings"][0]["features"].append("input_image")
        registry["deployments"][0]["offerings"][0]["token_hints"] = {"context": 8192}
        text(registry, routes, bindings)
    policy_file = root / "sharing.json"
    policy_file.write_text(json.dumps({"tenants": {"test": {"output": 70000}}}))
    with ExitStack() as services:
        with patch.dict(os.environ, ZATO_SHARING_FILE=str(policy_file)):
            down, admin_b, owner, log = services.enter_context(gateway(b, {"a": leaf}, extra=multimodal))
        def grant(models=MODELS, **kw):
            return issue(admin_b, owner, providers=["a"], models=models,
                         operations=OPS, gateway=True, **kw)
        remote = grant()
        bearer = remote["secret"]
        catalog = call(down, CAT, bearer)
        target = catalog["gateway"]["id"]
        regular = issue(admin_b, owner, providers=["a"])["secret"]
        assert "gateway" not in call(down, CAT, regular)
        h = {"X-Zato-Path": str(uuid4()), "X-Zato-Target": target}
        call(down, ROUTE, bearer, chat(), 403)
        call(down, ROUTE, regular, chat(), 400, h)
        for hops, status in [([target], 508), (["bad"], 400), ([str(uuid4())]*2, 508),
                             ([str(uuid4()) for _ in range(4)], 508)]:
            call(down, ROUTE, bearer, chat(), status, dict(h, **{"X-Zato-Path": ",".join(hops)}))
        assert not leaf.calls
        card = dict(kind="zato", node="peer", origin=down+"/v1", key=bearer)
        with serve(a, db, env) as (admin, data):
            ready(admin, op)

            def post(payload, status=200, path=CONNECT):
                rev = call(admin, CONFIG, op)["revision"]
                return change(admin, op, rev, path, payload, status)

            local = issue(admin, op, providers=["b"], gateway=True)["secret"]
            here = call(data, CAT, local)["gateway"]["id"]
            assert here != target
            assert post(dict(card, key=local), 400)["error"]["code"] == "local_key"
            post(dict(card, key=op), 400)
            post(dict(card, kind="openai"), 400)
            post(dict(card, key=regular), 400)
            result = post(card)
            assert result["gateway"] == target
            assert {r["id"] for r in result["models"]} == set(MODELS)
            imports = [dict(model=m, public="remote/"+m) for m in MODELS]
            trial = dict(card, gateway=target, remote_revision=result["remote_revision"], imports=imports)
            post(dict(trial, gateway=str(uuid4())), 409)
            post(dict(trial, remote_revision=0), 409)
            draft = post(trial)
            assert len(draft["offers"]) == 3 and bearer not in json.dumps(draft)
            assert len(call(admin, CONSOLE, op)["nodes"]) == 1
            post(dict(digest=draft["digest"]), path=CONFIG+"/activate")
            ready(admin, op)
            assert all(bearer.encode() not in p.read_bytes() for p in (a/"staged").rglob("*") if p.is_file())
            policy = dict(models=["remote/"+m for m in MODELS], providers=["peer"], operations=OPS)
            key = issue(admin, op, **policy)["secret"]
            via = issue(admin, op, gateway=True, **policy)["secret"]
            visible = call(data, CAT, key)
            assert len(visible["offers"]) == 3
            row = next(r for r in visible["offers"] if r["operation"] == "llm.chat")
            assert "sse" in row["features"] and "max_tokens" not in row["domains"]
            assert row["max_input_bytes"] == 4096
            assert row["token_hints"] == {"context": 8192}
            assert visible["output_limit"] is None and row["peer_output_limit"] == 70000
            assert "input_image" in row["features"]
            parts = [dict(type="image_url", image_url=dict(url="data:image/png;base64,YQ=="))]
            call(data, ROUTE, key, chat(parts, model="remote/"+MODEL))
            assert leaf.calls[-1][2]["messages"][0]["content"] == parts
            body = chat(model="remote/"+MODEL, max_tokens=65537)
            assert call(data, ROUTE, key, body)["model"] == "a-internal"
            assert leaf.calls[-1][2]["max_tokens"] == 65537
            parent=call(admin, CONSOLE, op)["requests"][0]
            child=call(admin_b, CONSOLE, owner)["requests"][0]
            assert parent["id"] == parent["trace_id"] == child["trace_id"] != child["id"]
            assert dict((k.lower(), v) for k,v in leaf.calls[-1][1].items())["x-request-id"] == parent["id"]
            error = call(data, ROUTE, key, dict(body, max_tokens=70001), 400)
            assert error["error"]["code"] == "output_limit"
            assert call(admin_b, CONSOLE, owner)["requests"][0]["outcome"] == "output_limit"
            assert not any(name.lower() in ["x-zato-path","x-zato-target","authorization"]
                           for name in leaf.calls[-1][1])
            conn, res = request(data, ROUTE, key, dict(body, stream=True))
            assert res.status == 200 and b"[DONE]" in res.read()
            conn.close()
            assert call(data, RESPONSES, key, dict(model="remote/"+MODELS[1],input="hi"))["status"]=="completed"
            v = call(data, EMBED, key, dict(model="remote/"+MODELS[2],input="hi"),
                     headers={HEADER:FINGERPRINT})
            assert v["data"][0]["embedding"] == [0.25, -0.5]
            count = len(leaf.calls)
            call(data, ROUTE, via, body, 508, {"X-Zato-Path":target,"X-Zato-Target":here})
            assert len(leaf.calls)==count
            # B attempts a route back through A, with B already in the path.
            loop = dict(kind="zato", origin=data, key=via, node="back", gateway=here,
                        remote_revision=call(admin,CONFIG,op)["revision"],
                        imports=[dict(model="remote/"+MODEL,public="loop")])
            change(admin_b,owner,call(admin_b,CONFIG,owner)["revision"],CONNECT,loop,508)
            assert len(leaf.calls)==count
            inv = post(dict(node="peer",action="scan"),path=ADMIN+"/discovery")
            assert len(inv["rows"])==3 and all(r["status"]=="active" for r in inv["rows"])
            for enabled in (False, True):
                toggle = dict(node="peer", action="model", id=MODEL, enabled=enabled)
                post(post(toggle, path=ADMIN+"/discovery"), path=CONFIG+"/activate")
                inv = post(dict(node="peer",action="scan"),path=ADMIN+"/discovery")
                assert next(r["status"] for r in inv["rows"] if r["id"] == MODEL) == (
                    "active" if enabled else "disabled")
                operations = {o["operation"] for o in call(data, CAT, key)["offers"]}
                assert operations == (set(OPS) if enabled else set(OPS) - {"llm.chat"})
            ready(admin,op)
            before = call(admin, CONFIG, op)
            post(dict(key=op),400,ROTATE)
            post(dict(key=local),400,ROTATE)
            post(dict(key=regular),400,ROTATE)
            post(dict(key=grant([MODEL])["secret"]),400,ROTATE)
            post(dict(key=bearer[:-1]+("1" if bearer[-1]=="0" else "0")),502,ROTATE)
            assert before==call(admin,CONFIG,op)
            call(data,ROUTE,key,body)
            new = grant()["secret"]
            post(dict(key=new),path=ROTATE)
            change(admin,op,before["revision"],ROTATE,dict(key=bearer),412)
            call(admin_b,KEYS+"/"+remote["key_id"]+"/revoke",owner,dict(reason="rotated"))
            ready(admin,op)
            call(data,ROUTE,key,body)
            assert new not in json.dumps(call(admin,CONSOLE,op))
            with sqlite3.connect(db) as dbh:
                assert new not in "".join(dbh.iterdump())
            files=list((a/"control.db.nodes").glob("key-*"))
            assert len(files)==1 and files[0].stat().st_mode & 0o777 == 0o600
        with serve(a, db, env) as (admin, data):
            ready(admin,op)
            assert call(data,CAT,local)["gateway"]["id"]==here
            call(data, ROUTE, key, body)
            assert len(call(data,CAT,key)["offers"])==3
            # A private transport can lead to external processing. Check both
            # the policy boundary and the cumulative limit with real gateways.
            with ExitStack() as stack:
                endpoint, token, name = data, via, "remote/"+MODEL
                for level in range(3,6):
                    folder = root / str(level)
                    folder.mkdir()
                    front, control, owner_c, _ = stack.enter_context(gateway(folder, {"b":other}))
                    rev = call(control,CONFIG,owner_c)["revision"]
                    incoming = dict(kind="zato", origin=endpoint, key=token, node="hop")
                    if level>3:
                        private = change(control,owner_c,rev,CONNECT,incoming)
                        assert not private["models"][0]["profiles"]
                        assert not private["models"][0]["capabilities"][0]["available"]
                    incoming["external"]=True
                    options = change(control,owner_c,rev,CONNECT,incoming)
                    test = dict(incoming,gateway=options["gateway"],remote_revision=options["remote_revision"],
                                imports=[dict(model=name,public="chained")])
                    if level==5:
                        count=len(leaf.calls)
                        change(control,owner_c,rev,CONNECT,test,508)
                        assert len(leaf.calls)==count
                        break
                    draft = change(control,owner_c,rev,CONNECT,test)
                    change(control,owner_c,rev,CONFIG+"/activate",dict(digest=draft["digest"]))
                    ready(control,owner_c)
                    scope=dict(models=["chained"],providers=["hop"],private_only=False)
                    normal=issue(control,owner_c,**scope)["secret"]
                    count=len(leaf.calls)
                    call(front,ROUTE,normal,chat(model="chained"),503,{"X-Zato-Policy":"private-only"})
                    assert len(leaf.calls)==count
                    call(front,ROUTE,normal,chat(model="chained"))
                    assert len(leaf.calls)==count+1
                    token=issue(control,owner_c,gateway=True,**scope)["secret"]
                    name="chained"
                    endpoint=front


def audio_peer(root, upstream):
    def capped(registry, routes, bindings):
        media.audio(registry, routes, bindings)
        registry["deployments"][0]["offerings"][-1]["limits"]["max_output_bytes"] = len(media.OUTPUT)

    (root/"audio").mkdir()
    (root/"ear").mkdir()
    with backend(handler=media.Audio) as audio, gateway(root/"audio",{"a":audio},extra=capped) as remote, gateway(root/"ear",{"b":upstream}) as here:
        url, admin, op, _=here
        token=media.grant(remote[1],remote[2],gateway=True)["secret"]
        card=dict(node="studio",kind="zato",origin=remote[0],key=token)
        rev=call(admin,CONFIG,op)["revision"]
        info=change(admin,op,rev,CONNECT,card)
        assert len(info["models"])==2 and all(r["id"]!=MODEL for r in info["models"])
        card.update(gateway=info["gateway"],remote_revision=info["remote_revision"],
                    imports=[dict(model=m["id"],public=m["aliases"][0]) for m in info["models"]])
        trial=change(admin,op,rev,CONNECT,card)
        change(admin,op,rev,CONFIG+"/activate",dict(digest=trial["digest"]))
        ready(admin,op)
        assert not audio.calls
        key=issue(admin,op,models=["stt","tts"],providers=["studio"],
                  operations=["audio.transcribe","audio.speak"])["secret"]
        tts, = [row for row in call(url,CAT,key)["offers"] if row["operation"] == "audio.speak"]
        assert tts["max_output_bytes"] == len(media.OUTPUT)
        media.upload(url,key,media.encode(),200)
        assert audio.calls[-1][1]["file"]==media.INPUT
        conn,res=request(url,media.TTS,key,media.SPEECH)
        audio.release.set()
        try:
            assert res.status==200 and res.read()==media.OUTPUT
        finally:
            conn.close()


if __name__=="__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Engine) as leaf, backend() as other:
        test(Path(work),leaf,other)
        audio_peer(Path(work),other)
    print("PASS ZATO import, caps, Chat/SSE/Responses/vectors, loops, key rotation, restart, ASR and TTS")
