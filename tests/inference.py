"""Loopback Chat/Responses SSE. Use --long to cross the real 120s boundary."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from http.client import IncompleteRead
import io
import json
from pathlib import Path
import tempfile
import time

from activation import CONFIG, change
from core import ADMIN, CONSOLE, call, chat, gateway, issue, request
from mock_chat import MODEL, ROUTE, backend
from peers import CONNECT, Engine, ready
from text import EMBED, RESPONSES, VECTOR, text


class Slow(Engine):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        body = json.loads(raw)
        prompt = body["input"] if "input" in body else body["messages"][0]["content"]
        if prompt not in ("active", "idle"):
            # Normal responses for the import probes.
            self.rfile = io.BytesIO(raw)
            return super().do_POST()
        self.server.calls.append(prompt)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if prompt == "idle":
            self.wfile.write(b": start\n\n")
            self.server.release.wait(timeout=140)
            return
        for _ in range(self.server.ticks):
            self.wfile.write(b": alive\n\n")
            time.sleep(self.server.delay)
        if "input" in body:
            msg = dict(type="message", role="assistant", content=[dict(type="output_text", text="ok")])
            response = dict(model=body["model"], object="response", id="resp_1",
                            status="completed", output=[msg], store=False)
            event = dict(type="response.completed", response=response)
        else:
            event = dict(model=body["model"], object="chat.completion.chunk",
                         choices=[dict(delta=dict(content="ok"))])
        self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\ndata: [DONE]\n\n")


@contextmanager
def chain(leaf, route, peer):
    model, op = (MODEL, "llm.chat") if route == ROUTE else ("demo/respond@r1", "llm.responses")
    with ExitStack() as stack:
        def start(name):
            root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
            return stack.enter_context(gateway(root, {name: leaf}, extra=text if name == "a" else None))

        url, admin, owner, _ = start("a")
        token = issue(admin, owner, providers=["a"], operations=[op], models=[model], gateway=peer)["secret"]
        if peer:
            card = dict(kind="zato", node="relay", origin=url, key=token)
            url, admin, owner, _ = start("b")
            rev = call(admin, CONFIG, owner)["revision"]
            options = change(admin, owner, rev, CONNECT, card)
            trial = dict(card, gateway=options["gateway"], remote_revision=options["remote_revision"],
                         imports=[dict(model=model, public="remote")])
            draft = change(admin, owner, rev, CONNECT, trial)
            change(admin, owner, rev, CONFIG+"/activate", dict(digest=draft["digest"]))
            ready(admin, owner)
            model = "remote"
            token = issue(admin, owner, providers=["relay"], operations=[op], models=[model])["secret"]
        yield url, admin, owner, token, model


def exercise(case, long):
    peer, idle = case == "peer", case == "idle"
    route = ROUTE if case == "chat" else RESPONSES
    with backend(handler=Slow) as leaf, chain(leaf, route, peer) as (url, _, _, token, model):
        leaf.ticks, leaf.delay = (31, 4) if long else (3, 0.05)
        prompt = "idle" if idle else "active"
        payload = (chat(prompt, model=model, stream=True) if route == ROUTE
                   else dict(model=model, input=prompt, stream=True))
        before = time.monotonic()
        conn, res = request(url, route, token, payload, timeout=135 if idle else 12)
        assert res.status == 200 and res.readline().startswith(b":")
        assert time.monotonic() - before < 5
        try:
            raw = res.read()
            assert not idle and b"[DONE]" in raw
            assert (b"response.completed" if route == RESPONSES else b"chat.completion.chunk") in raw
        except IncompleteRead:
            assert idle
        finally:
            conn.close()
        elapsed = time.monotonic() - before
        if long:
            assert (119 <= elapsed < 130) if idle else elapsed > 120, elapsed
        assert leaf.calls.count(prompt) == 1
        print(f"PASS {case} {elapsed:.2f}s", flush=True)


class Contract(Engine):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        fault = getattr(self.server, "fault", None)
        self.server.calls.append(fault)
        self.server.last_body = body
        stream = body.get("stream")
        content = "forbidden-payload" if fault else "ok"
        answer = dict(model=body["model"], error=None, extension=True,
                      object="chat.completion.chunk" if stream else "chat.completion",
                      choices=[dict(delta=dict(content=content)) if stream
                               else dict(message=dict(content=content))])
        if fault == "wrong":
            answer["model"] = "wrong-model"
        if fault == "missing":
            answer.pop("model")
        if fault == "error":
            answer["error"] = {"message": "sensitive"}
        if fault == "empty":
            answer["choices"] = []
        if fault == "type":
            answer["choices"] = {"0": answer["choices"][0]}
        if fault == "absent":
            answer.pop("choices")
        if fault == "object":
            answer["object"] = "bad"
        raw = json.dumps(answer).encode() if fault != "json" else b"invalid"
        self.send_response(200)
        mime = "text/event-stream" if stream else "application/json"
        self.send_header("Content-Type", "text/plain" if fault == "mime" else mime)
        self.end_headers()
        if not stream:
            self.wfile.write(raw)
            return
        self.wfile.write(b"data: " + raw[:13])
        time.sleep(0.005)
        tail = b"" if fault == "eof" else b"data: [DONE]\n\n"
        self.wfile.write(raw[13:] + b"\r\n\r\n" + tail)


def stream_request(url, token, model, valid):
    conn, response = request(url, ROUTE, token, chat(model=model, stream=True))
    try:
        assert response.status == 200
        raw = response.read()
        assert valid and b"[DONE]" in raw and b'"ok"' in raw
    except IncompleteRead as err:
        assert not valid and not err.partial, err.partial
    finally:
        conn.close()


def probe(admin, owner, node, model, stream, status=200, case="basic"):
    rev = call(admin, CONFIG, owner)["revision"]
    return change(admin, owner, rev, ADMIN+"/check-model",
                  dict(model=model, node=node, stream=stream, external=False, case=case), status)


def matrix(peer):
    with backend(handler=Contract) as leaf, chain(leaf, ROUTE, peer) as (url, admin, owner, token, model):
        node = "relay" if peer else "a-01"
        for stream in (False, True):
            for bad in ("wrong", "missing", "error", "empty", "type", "absent", "object", "json"):
                for fault in (bad, None):
                    leaf.fault = fault
                    count = len(leaf.calls)
                    if stream:
                        stream_request(url, token, model, not fault)
                    else:
                        answer = call(url, ROUTE, token, chat(model=model), 502 if fault else 200)
                        if not fault:
                            assert answer["extension"] and answer["error"] is None
                            assert answer["model"] == "a-internal"
                    assert len(leaf.calls) == count + 1
                    result = probe(admin, owner, node, model, stream)
                    assert (result["outcome"] == "ok") == (not fault), result
                    assert len(leaf.calls) == count + 2
            assert probe(admin, owner, node, model, stream, case="unicode")["outcome"] == "ok"
            assert "茶" in leaf.last_body["messages"][0]["content"]
            probe(admin, owner, node, model, stream, 400, "unknown")
        print("PASS JSON/SSE contracts, split events, operator probes,", "peer" if peer else "direct")


def circuit(fault, stream=False):
    with tempfile.TemporaryDirectory() as root, backend(handler=Contract) as a, backend() as b, \
            gateway(Path(root), {"a": a, "b": b}) as (url, admin, owner, _):
        key = issue(admin, owner)["secret"]
        def first():
            return call(admin, CONSOLE, owner)["nodes"][0]
        a.fault = fault
        preference = {"order": ["a"], "allow_fallbacks": True}
        for n in range(3):
            if stream:
                conn, res = request(url, ROUTE, key, chat(stream=True, provider=preference))
                try:
                    res.read()
                    raise AssertionError("broken stream completed")
                except IncompleteRead as err:
                    assert b"[DONE]" not in err.partial
                    if fault != "eof":
                        assert not err.partial
                finally:
                    conn.close()
            else:
                call(url, ROUTE, key, chat(provider=preference), 502)
            assert len(a.calls) == n + 1 and not b.calls
            assert first()["state"] == ("unavailable" if n == 2 else "ready")
        assert first()["last_error"]["result"] == (
            "stream_incomplete" if fault == "eof" else "stream_contract_error" if stream else "contract_error")
        assert call(url, ROUTE, key, chat())["model"] == "b-internal"
        assert len(a.calls) == 3 and len(b.calls) == 1
        probe(admin, owner, "a-01", MODEL, not stream, 503)
        assert len(a.calls) == 3
        assert probe(admin, owner, "a-01", MODEL, stream)["outcome"] != "ok"
        assert first()["state"] == "unavailable"
        a.fault = None
        assert probe(admin, owner, "a-01", MODEL, stream)["outcome"] == "ok"
        assert first()["state"] == "ready"
        assert call(url, ROUTE, key, chat())["model"] == "a-internal"
        print("PASS circuit", fault, "SSE" if stream else "JSON")


def embeddings(long):
    with tempfile.TemporaryDirectory() as root, backend(handler=Engine) as app, \
            gateway(Path(root), {"a": app}, extra=text) as (url, admin, owner, _):
        key = issue(admin, owner, operations=["text.embed"], models=["demo/embed@r1"],
                    providers=["a"])["secret"]

        def state():
            return call(admin, CONSOLE, owner)["nodes"][0]["state"]

        for bad in ("width", "fp", "wrong"):
            call(url, EMBED, key, dict(VECTOR, input=bad), 502)
        assert state() == "unavailable"
        call(url, EMBED, key, VECTOR, 503)
        assert len(app.calls) == 3
        if long:
            probes = len(app.probes)
            time.sleep(31)
            assert len(app.probes) > probes and state() == "unavailable"
            call(url, EMBED, key, VECTOR)
            assert len(app.calls) == 4 and state() == "ready"
        print("PASS embedding width, fingerprint, model" + (" and post-health trial" if long else ""))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--long", action="store_true")
    long = parser.parse_args().long
    cases = ["chat", "responses", "peer"] + (["idle"] if long else [])
    with ThreadPoolExecutor(len(cases) + 1) as pool:
        vectors = pool.submit(embeddings, long)
        list(pool.map(lambda name: exercise(name, long), cases))
        vectors.result()
    matrix(False)
    matrix(True)
    for fault in ("wrong", "json", "mime"):
        circuit(fault)
    for fault in ("wrong", "eof"):
        circuit(fault, stream=True)
