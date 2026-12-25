"""Exercise an opt-in Chat upgrade, function calls and per-tenant limits."""
import json
import os
from pathlib import Path
import tempfile
from unittest.mock import patch

from core import ADMIN, CONSOLE, PLAN, POLICY, PREVIEW, call, chat, gateway, issue, request, wait_until
from mock_chat import App, ROUTE, backend

SECRET = "synthetic-private-marker"
TOOL = dict(type="function", function=dict(
    name="lookup", description=SECRET, strict=True,
    parameters=dict(type="object", properties={}, additionalProperties=False)))
CHOICE = dict(type="function", function=dict(name="lookup"))
CALL = dict(id="call_1", type="function", function=dict(name="lookup", arguments="{}"))
ASSISTANT = dict(role="assistant", content=None, tool_calls=[CALL])
RESULT = dict(role="tool", tool_call_id="call_1", content=SECRET)


class Functions(App):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append(body)
        self.send_response(200)
        result = len(body["messages"]) > 1 or "tools" not in body
        obj = dict(model=body["model"], object="chat.completion")
        if body.get("stream"):
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            obj["object"] += ".chunk"
            parts = [dict(content="ok")] if result else [
                dict(tool_calls=[dict(CALL, index=0, function=dict(name="lookup", arguments="{"))]),
                dict(tool_calls=[dict(index=0, function=dict(arguments="}"))])]
            for delta in parts:
                obj["choices"] = [dict(delta=delta, index=0)]
                self.wfile.write(b"data: " + json.dumps(obj).encode() + b"\n\n")
            self.wfile.write(b"data: [DONE]\n\n")
        else:
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            message = dict(role="assistant", content="ok") if result else ASSISTANT
            obj["choices"] = [dict(message=message)]
            self.wfile.write(json.dumps(obj).encode())


def run(root, app):
    limits = root / "limits.json"
    limits.write_text(json.dumps({"tenants": {"small": {"output": 16}}}))
    with patch.dict(os.environ, ZATO_SHARING_FILE=str(limits)), gateway(
            root, {"a": app}) as (data, admin, op, log):
        key = issue(admin, op, providers=["a"])
        token = key["secret"]
        cfg = ADMIN + "/config"
        rev = call(admin, cfg, op)["revision"]
        headers = {"If-Match": f'"{rev}"'}
        probe = dict(node="a-01", action="chat", offer="a.chat")
        args = dict(tools=[TOOL], tool_choice=CHOICE, user=SECRET,
                    reasoning_effort="low", parallel_tool_calls=False)
        call(data, ROUTE, token, chat(**args), 400)
        call(admin, ADMIN + "/discovery", op, probe, 428)
        for changes in (dict(max_input_bytes=0), dict(max_tokens=0),
                        dict(max_input_bytes=8388609), dict(offer="missing")):
            call(admin, ADMIN + "/discovery", op, dict(probe, **changes), 400, headers)
        assert not app.calls
        # A plain refresh keeps operator-defined limits.
        same = call(admin, ADMIN + "/discovery", op, probe, headers=headers)
        path = root / "staged" / same["digest"] / "registry.yaml"
        entry = json.loads(path.read_text())["deployments"][0]["offerings"][0]
        assert entry["limits"]["max_input_bytes"] == 4096
        assert entry["domains"]["max_tokens"]["max"] == 32
        ready = call(admin, ADMIN + "/discovery", op,
                     dict(probe, max_tokens=32768, max_input_bytes=8388608), headers=headers)
        assert call(admin, cfg, op)["revision"] == rev
        call(data, ROUTE, token, chat(**args), 400)
        inspected = call(admin, ADMIN + "/console/inspect", op, ready)
        assert not inspected["impact"]["required"]
        call(admin, cfg + "/activate", op, ready, headers=headers)
        call(admin, ADMIN + "/discovery", op, probe, 412, headers)
        wait_until(lambda: call(admin, CONSOLE, op)["nodes"][0]["state"] == "ready")
        offer = call(data, "/api/v1/catalog", token)["offers"][0]
        assert offer["max_input_bytes"] == 8388608
        assert set(args).issubset(offer["parameters"])
        assert offer["token_hints"] == {"output": 32768}
        assert "max_tokens" not in offer["domains"]
        first = chat(**args, max_tokens=32768, provider=dict(only=["a"]))
        first["messages"][0]["content"] = [dict(type="text", text="lookup")]
        assistant = call(data, ROUTE, token, first)["choices"][0]["message"]
        assert assistant == ASSISTANT and "provider" not in app.calls[-1]
        assert all(app.calls[-1][k] == v for k, v in args.items())
        history = [*first["messages"], assistant, RESULT]
        second = chat(messages=history, tools=[TOOL], top_p=.9, seed=3,
                      response_format={"type": "json_object"})
        assert call(data, ROUTE, token, second)["choices"][0]["message"]["content"] == "ok"
        assert app.calls[-1]["messages"] == history
        conn, resp = request(data, ROUTE, token, dict(first, stream=True,
                            stream_options=dict(include_usage=True)))
        wire = resp.read()
        conn.close()
        assert resp.status == 200 and wire.count(b'"tool_calls"') == 2
        assert wire.endswith(b"data: [DONE]\n\n")
        modern = chat("a" * 1100000, max_completion_tokens=32768)
        del modern["max_tokens"]
        call(data, ROUTE, token, modern)
        assert app.calls[-1]["max_completion_tokens"] == 32768
        assert "max_tokens" not in app.calls[-1]
        sampling = dict(temperature=2.5, top_p=1.1, frequency_penalty=-3.0, presence_penalty=3.0,
                        stop=["a", "b", "c", "d", "e"])
        call(data, ROUTE, token, chat(**sampling))
        assert all(app.calls[-1][k] == v for k, v in sampling.items())
        for options in ({}, {"max_tokens": None}, {"max_tokens": -1}, {"max_completion_tokens": 0},
                        {"max_tokens": 2**33}, {"max_completion_tokens": 32769},
                        {"max_completion_tokens": 1, "max_tokens": 2}):
            body = chat()
            del body["max_tokens"]
            call(data, ROUTE, token, dict(body, **options))
            assert {k: v for k, v in app.calls[-1].items() if k.startswith("max_")} == options
        small = call(admin, ADMIN + "/keys", op, dict(
            tenant_id="small", expires_at=None, policy=dict(POLICY, providers=["a"])))
        n = len(app.calls)
        for bad in (chat(unknown=True), chat(tools="invalid"), chat(tool_choice="sometimes"),
                    chat(reasoning_effort={}), chat(max_tokens=False),
                    dict(modern, max_completion_tokens="17"),
                    chat(messages=[dict(role="user", content=None)]),
                    chat(messages=[dict(role="tool", content="ok")]),
                    chat(messages=[dict(RESULT, role="system")]),
                    chat(messages=[dict(ASSISTANT, tool_calls=[])])):
            call(data, ROUTE, token, bad, 400)
        for payload in (chat(max_tokens=None), chat(max_tokens=-1), chat(max_tokens=0), chat(max_completion_tokens=15)):
            assert call(data, ROUTE, small["secret"], payload, 400)["error"]["code"] == "output_limit"
        for param in ("max_tokens", "max_completion_tokens"):
            body = chat()
            del body["max_tokens"]
            body[param] = 17
            denied = call(data, ROUTE, small["secret"], body, 400)
            assert denied["error"]["code"] == "output_limit"
            plan = dict(PLAN, key_id=small["key_id"], parameters={param: 17})
            assert call(admin, PREVIEW, op, plan, 400)["error"]["code"] == "output_limit"
        assert len(app.calls) == n
        assert SECRET not in json.dumps(call(admin, CONSOLE, op))
    assert SECRET not in log.read_text()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, backend(handler=Functions) as app:
        run(Path(work), app)
    print("PASS staged Chat upgrade, tools, SSE, history, alias, privacy and budgets")
