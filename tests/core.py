"""Exercise the actual gateway over loopback. Add --sdk for OpenAI Python."""

import argparse
from contextlib import contextmanager
import gzip
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time
from uuid import UUID

from mock_chat import ALIAS, BIN, MODEL, PROFILE, ROUTE, backend, bundle

ADMIN = "/admin/v1"
KEYS = ADMIN + "/keys"
PREVIEW = ADMIN + "/route-preview"
CONSOLE = ADMIN + "/console"
MODELS = "/v1/models"
MARKER = "private-prompt-marker"
POLICY = {"operations": ["llm.chat"], "models": [MODEL], "providers": ["a", "b"],
          "private_only": True, "allow_fallbacks": True, "max_inflight": 1}
PLAN = {"model": ALIAS, "operation": "llm.chat", "profile": PROFILE,
        "parameters": {"max_tokens": 16}, "features": [], "input_bytes": 64}


def chat(prompt=MARKER, **kw):
    return dict({"model": ALIAS, "max_tokens": 16,
                 "messages": [{"role": "user", "content": prompt}]}, **kw)


def connect(url, timeout=4):
    return http.client.HTTPConnection(url.removeprefix("http://"), timeout=timeout)


def request(url, path, key, payload=None, headers=None, timeout=4):
    conn = connect(url, timeout)
    h = {"Authorization": "Bearer " + key, "Content-Type": "application/json",
         "X-Request-ID": "untrusted", "Cookie": "client-cookie"}
    h.update(headers or {})
    conn.request("GET" if payload is None else "POST", path,
                 None if payload is None else json.dumps(payload), h)
    return conn, conn.getresponse()


def call(url, path, key, payload=None, status=200, headers=None):
    conn, response = request(url, path, key, payload, headers)
    try:
        body = response.read()
        assert response.status == status, (path, status, response.status)
        if response.headers.get("Content-Encoding") == "gzip":
            body = gzip.decompress(body)
        if not body and status == 404:
            return {}
        assert UUID(response.headers["X-Request-ID"]).version == 4
        assert response.headers["Cache-Control"] == "no-store"
        assert not response.headers.get("Set-Cookie")
        if path == ADMIN + "/config":
            assert response.headers["ETag"] == f'"{json.loads(body)["revision"]}"'
        data = json.loads(body)
        if status != 200:
            assert set(data["error"]) == {"code", "message"}
            assert b"sensitive" not in body and MARKER.encode() not in body
        return data
    finally:
        conn.close()


def wait_until(predicate):
    for _ in range(150):
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("condition not reached")


def check_publication(root, servers):
    digest = bundle(root, servers)
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root / "control.db"
    subprocess.check_output([BIN, "bootstrap", db], env=env)

    def rejected(reason):
        run = subprocess.run([BIN, "serve", root, db, "0", "0"], env=env,
                             capture_output=True, timeout=4)
        assert run.returncode != 0 and not run.stdout and reason in run.stderr
        assert not any(s.probes or s.calls for s in servers.values())

    cert = root / "certificates/a.chat.json"
    data = json.loads(cert.read_text())
    cert.write_text(json.dumps(dict(data, tests_passed=False)))
    rejected(b"certificate mismatch")
    cert.write_text(json.dumps(data))
    registry = root / "registry.yaml"
    config = json.loads(registry.read_text())
    config["deployments"][0]["base_url"] = "http://192.0.2.1:8080"
    registry.write_text(json.dumps(config))
    rejected(b"certificate mismatch")
    new = json.loads(subprocess.check_output([BIN, "validate", root]))["digest"]
    assert new != digest
    for path in (root / "certificates").glob("*.json"):
        path.write_text(json.dumps(dict(json.loads(path.read_text()), contract_sha256=new)))
    rejected(b"loopback")
    print("ok  failed report, changed digest and remote origin blocked before probes")


@contextmanager
def gateway(root, servers, *, extra=None, stderr_logs=True, otlp_port=None, supervised=False, **options):
    digest = bundle(root, servers, extra=extra)
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_STDERR_LOGS="1" if stderr_logs else "0")
    env.pop("ZATO_OTLP_LOGS_ENDPOINT", None)
    env.pop("ZATO_OTLP_BEARER_FILE", None)
    if otlp_port:
        env["ZATO_OTLP_LOGS_ENDPOINT"] = f"http://127.0.0.1:{otlp_port}/v1/logs"
    db = root / "control.db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    path = root / "events.log"
    with path.open("w") as log:
        cmd = [BIN, "supervise"] if supervised else [BIN]
        proc = subprocess.Popen([*cmd, "serve", root, db, "0", "0"], env=env,
                                stdout=subprocess.PIPE, stderr=log, **options)
        try:
            line = proc.stdout.readline()
            assert line, path.read_text()
            info = json.loads(line)
            admin = info["admin"]
            assert info["data"] != admin
            rev = {"digest": digest, "revision": info["revision"]}
            assert call(admin, ADMIN + "/config", op) == rev
            assert call(admin, ADMIN + "/status", op) == {"ready": True, "config": rev}
            wait_until(lambda: all(d["state"] == "ready" for d in
                                   call(admin, ADMIN + "/deployments", op)))
            yield info["data"], admin, op, path
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            proc.stdout.close()


def issue(admin, op, status=200, **policy):
    grant = {"tenant_id": "test", "expires_at": None, "policy": dict(POLICY, **policy)}
    return call(admin, KEYS, op, grant, status)


def static_assets(admin, html):
    def get(path, encoding="gzip", status=200, **headers):
        conn = connect(admin)
        try:
            conn.request("GET", path, headers={"Accept-Encoding": encoding, **headers})
            res = conn.getresponse()
            body = res.read()
            assert res.status == status and res.headers["Vary"] == "Accept-Encoding", path
            return res.headers, body
        finally:
            conn.close()

    def link(text, path):
        match = re.search(re.escape(path) + r"\?v=[0-9a-f]{24}", text)
        assert match, path
        return match[0]

    def versioned(path):
        headers, body = get(path, "br, GZip")
        assert headers["Cache-Control"] == "private, max-age=31536000, immutable"
        if path.partition("?")[0].endswith(".woff2"):
            assert not headers.get("Content-Encoding")
        else:
            assert headers["Content-Encoding"] == "gzip"
            body = gzip.decompress(body)
        assert path.endswith("?v=" + hashlib.sha256(body).hexdigest()[:24])
        return body

    for path in ("/", "/ui", "/ui/"):
        headers, body = get(path)
        assert headers["Cache-Control"] == "no-store" and not headers.get("ETag")
        page = gzip.decompress(body).decode()
        if path == "/":
            assert page == html
        else:
            versioned(link(page, "/ui/kit.js"))
    i18n = versioned(link(html, "/i18n.js")).decode()
    for path in ("/map.js", "/ui/route-graph.js", "/ui/route-graph.css"):
        versioned(link(html, path))
    assert json.loads(versioned(link(i18n, "/ui/locales/en.json")))["Язык"]
    css = versioned(link(html, "/ui/app.css")).decode()
    fonts = versioned("/ui/" + link(css, "fonts.css")).decode()
    versioned("/ui/" + link(fonts, "lib/assets/fonts/nunito-latin.woff2"))
    url = link(html, "/forms.js")
    js = versioned(url)
    headers, compressed = get(url, **{"If-None-Match": '"previous-release"'})
    assert len(compressed) < len(js) and gzip.decompress(compressed) == js
    cached, empty = get(url, "identity", 304, **{"If-None-Match": headers["ETag"]})
    assert not empty and cached["Cache-Control"] == headers["Cache-Control"]
    assert cached["ETag"] == headers["ETag"]
    for path in ("/forms.js", "/forms.js?v=stale"):
        headers, body = get(path, "gzip;q=0, *;q=1")
        assert body == js and not headers.get("Content-Encoding")
        assert headers["Cache-Control"] == "private, no-cache"
        etag = headers["ETag"]
        for tag in (etag, '"old", ' + etag.removeprefix("W/")):
            cached, empty = get(path, status=304, **{"If-None-Match": tag})
            assert cached["ETag"] == etag and not empty
    get("/forms.js", "identity;q=0, gzip;q=0", 406)
    print("ok  gzip, versioned console, locales and fonts, conditional requests")


def access(data, admin, op, a, b):
    key = issue(admin, op)
    token = key["secret"]
    call(data, CONSOLE, op, status=404)
    call(admin, CONSOLE, token, status=401)
    call(data, "/", op, status=404)
    conn, response = request(admin, "/", "")
    html = response.read().decode()
    conn.close()
    assert response.status == 200 and "Консоль оператора" in html
    assert "data-local" not in html and "демонстрационные" not in html
    assert "/console.js" in html and "/console.css" in html
    assert response.headers["Cache-Control"] == "no-store"
    assert "frame-ancestors 'none'" in response.headers["Content-Security-Policy"]
    static_assets(admin, html)
    view = call(admin, CONSOLE, op, headers={"Accept-Encoding": "gzip"})
    assert [k["id"] for k in view["keys"]] == [key["key_id"]]
    assert view["models"][0]["aliases"] == [ALIAS] and view["requests"] == []
    assert all(o["requires_private"] is False for o in view["models"][0]["offers"])
    assert all(n.pop("probe_age") is not None for n in view["nodes"])
    for node in view["nodes"]:
        assert node.pop("discovery")["mode"] == "manual"
        check = node.pop("check")
        assert check["result"] == "HTTP 200" and check["ms"] >= 0
        assert node.pop("last_error") is None
    assert view["nodes"] == call(admin, ADMIN + "/deployments", op)
    assert all(x not in json.dumps(view) for x in (op, token, "verifier", "secret", "base_url"))
    call(data, ADMIN + "/status", op, status=404)
    call(admin, MODELS, token, status=404)
    call(admin, ADMIN + "/status", token, status=401)
    call(admin, KEYS, token, {}, 401)
    call(data, MODELS, op, status=401)
    issue(admin, op, 400, models=[ALIAS])
    issue(admin, op, 400, providers=["hidden"])
    plan = dict(PLAN, key_id=key["key_id"])
    assert call(admin, PREVIEW, op, plan)["selected"] == "a.chat"
    for field in ("max_tokens", "max_completion_tokens"):
        preview = call(admin, PREVIEW, op, dict(plan, parameters={field: 10000001}))
        assert preview["selected"] == "a.chat"
    assert not a.calls and not b.calls
    assert {m["id"] for m in call(data, MODELS, token)["data"]} == {MODEL, ALIAS}
    call(data, ROUTE, token, chat(model="invisible"), 404)
    for payload in [chat(max_tokens=1.5), chat(max_tokens="33"), chat(unknown=True),
                    chat(stream_options={"include_usage": True}),
                    chat(provider={"require_parameters": False})]:
        call(data, ROUTE, token, payload, 400)
    call(data, ROUTE, token, chat("x" * 4100), 413)
    call(data, ROUTE, token, chat(), 400, {"X-Zato-Policy": "public"})
    call(data, ROUTE, token, chat(provider={"only": ["a"]}), 400,
         {"X-Zato-Provider": "b"})
    restricted = issue(admin, op, providers=["b"], allow_fallbacks=False)["secret"]
    call(data, ROUTE, restricted, chat(), 503, {"X-Zato-Provider": "a"})
    call(data, ROUTE, restricted, chat(provider={"allow_fallbacks": True}), 403)
    assert not a.calls and not b.calls
    answer = call(data, ROUTE, token, chat(provider={"order": ["b"]}))
    assert answer["choices"][0]["message"]["content"] == "ok"
    path, headers, body = b.calls[-1]
    assert path == "/engine/chat" and body == chat(model="b-internal")
    assert UUID(headers["X-Request-ID"]).version == 4
    assert not ({"authorization", "cookie", "x-zato-provider"} &
                {h.lower() for h in headers.keys()})
    call(data, ROUTE, token, chat("missing"), headers={"X-Zato-Deployment": "a-01"})
    assert len(a.calls) == len(b.calls) == 1
    print("ok  separated listeners, policy, preview, scoped models, JSON, safe headers")
    return key, restricted


def streaming(data, admin, op, key, restricted, a, b):
    token = key["secret"]
    conn, response = request(data, ROUTE, token, chat(
        "pause", stream=True, stream_options={"include_usage": True}, provider={"order": ["a"]}))
    assert response.status == 200 and response.headers["Content-Type"] == "text/event-stream"
    assert "ёж" in response.readline().decode()
    assert not a.release.is_set()
    active = call(admin, ADMIN + "/deployments", op)
    assert [d["inflight"] for d in active] == [1, 0]
    call(data, ROUTE, token, chat(), 429)
    call(data, ROUTE, restricted, chat(), 503)
    plan = call(admin, PREVIEW, op, dict(PLAN, key_id=key["key_id"]))
    assert all(r["reason"] == "group_capacity" for r in plan["rejected"])
    a.release.set()
    raw = response.read()
    conn.close()
    assert b'"prompt_tokens": 10' in raw and raw.endswith(b"[DONE]\r\n\r\n")
    assert len(b.calls) == 1
    print("ok  first SSE event before EOF, shared capacity, key limit, usage, DONE")


def failure_paths(data, token, a, b):
    controls = {"allow_fallbacks": True, "order": ["a"]}
    before = len(b.calls)
    for prompt in ("drop", "redirect", "failed", "invalid"):
        n = len(a.calls)
        error = call(data, ROUTE, token, chat(prompt, provider=controls),
                     503 if prompt == "failed" else 502)["error"]
        assert error["code"] == ("provider_unavailable" if prompt == "failed" else "upstream_error")
        assert len(a.calls) == n + 1 and len(b.calls) == before
    for prompt in ("partial", "cancel"):
        a.release.clear()
        conn, response = request(data, ROUTE, token,
                                 chat(prompt, provider=controls, stream=True))
        assert response.status == 200 and "ёж" in response.readline().decode()
        if prompt == "partial":
            a.release.set()
            try:
                response.read()
            except http.client.IncompleteRead as err:
                assert b"error" not in err.partial and b"[DONE]" not in err.partial
            else:
                raise AssertionError("missing DONE accepted as clean EOF")
        response.close()
        conn.close()
        assert len(b.calls) == before
    assert a.cancelled.wait(timeout=3)
    print("ok  no replay on POST drop, redirect, 503, bad JSON, SSE loss, cancel")


def deadline(data, token, a, b):
    before = len(a.calls), len(b.calls)
    start = time.monotonic()
    payload = chat("stall", provider={"allow_fallbacks": True, "order": ["a"]})
    conn, response = request(data, ROUTE, token, payload, timeout=37)
    assert response.status == 504
    assert json.loads(response.read())["error"]["code"] == "upstream_timeout"
    conn.close()
    elapsed = time.monotonic() - start
    assert 29 <= elapsed < 35 and (len(a.calls), len(b.calls)) == (before[0]+1, before[1])
    print(f"ok  response-header timeout {elapsed:.2f}s without replay")


def fallback(data, token, a, b):
    # Broken responses and client disconnects no longer count as successes.
    primary = chat(provider={"order": ["a"]})
    assert call(data, ROUTE, token, primary)["model"] == "a-internal"
    a.shutdown()
    a.server_close()
    before = len(b.calls)
    call(data, ROUTE, token, primary, 502)
    payload = chat(provider={"allow_fallbacks": True, "order": ["a"]})
    call(data, ROUTE, token, payload, 502, {"X-Zato-Deployment": "a-01"})
    assert len(b.calls) == before
    call(data, ROUTE, token, payload)
    assert len(b.calls) == before + 1
    print("ok  connect refusal retries once with opt-in, never when pinned")


def sdk(data, token, b):
    import openai
    with openai.OpenAI(api_key=token, base_url=data + "/v1",
                       max_retries=0, timeout=4) as client:
        assert {m.id for m in client.models.list()} == {MODEL, ALIAS}
        result = client.chat.completions.create(**chat())
        assert result.choices[0].message.content == "ok"
        b.release.clear()
        with client.chat.completions.create(
            **chat("pause"), stream=True, stream_options={"include_usage": True}
        ) as events:
            assert next(events).choices[0].delta.content == "ёж"
            b.release.set()
            tail = list(events)
            assert tail[-1].usage.total_tokens == 14
        client.chat.completions.create(**chat(max_tokens=10000001))
        assert b.calls[-1][2]["max_tokens"] == 10000001
        try:
            client.chat.completions.create(**chat(messages=[]))
        except openai.BadRequestError as e:
            assert e.code == "invalid_request" and e.request_id
        else:
            raise AssertionError("expected SDK error")
    print(f"ok  openai-python {openai.__version__} models, JSON, SSE and errors")


def revoke(data, admin, op, key):
    token = key["secret"]
    # Hold the last bytes back until the key is revoked.
    raw = json.dumps(chat()).encode()
    conn = connect(data)
    conn.putrequest("POST", ROUTE)
    conn.putheader("Authorization", "Bearer " + token)
    conn.putheader("Content-Type", "application/json")
    conn.putheader("Content-Length", str(len(raw)))
    conn.endheaders(raw[:-1])
    time.sleep(0.05)
    path = KEYS + "/" + key["key_id"] + "/revoke"
    call(admin, path, op, {"reason": "acceptance"})
    conn.send(raw[-1:])
    assert conn.getresponse().status == 401
    conn.close()
    call(data, MODELS, token, status=401)
    call(admin, PREVIEW, op, dict(PLAN, key_id=key["key_id"]), 404)
    view = call(admin, CONSOLE, op)
    assert len(view["keys"]) == 1 and view["keys"][0]["id"] != key["key_id"]
    assert view["requests"][0]["code"] == 401
    assert sum(r["outcome"] == "incomplete" for r in view["requests"]) == 2
    assert all(x not in json.dumps(view) for x in (MARKER, token, op, "sensitive-upstream-error"))
    print("ok  admin-only console, scoped state, redacted request history, revoked key removed")
    print("ok  revoke during upload, revoked bearer and preview denied")


def logs(path, secrets_to_check, final_id):
    wait_until(lambda: any(final_id in line and '"event":"request_finished"' in line
                           and line.endswith("}") for line in path.read_text().splitlines()))
    raw = path.read_text()
    assert all(s not in raw for s in secrets_to_check + [
        MARKER, "client-cookie", "sensitive-upstream-error", "should-not-escape"])
    events = [json.loads(line) for line in raw.splitlines()]
    finished = [e for e in events if e["event"] == "request_finished"]
    assert len(finished) == sum(e["event"] == "request_started" for e in events)
    for end in finished:
        attempts = [e for e in events if e["event"] == "attempt_finished"
                    and e["request_id"] == end["request_id"]]
        assert [x["attempt_id"] for x in attempts] == list(range(1, end["attempts"] + 1))
        if end["attempts"] == 2:
            assert [x["outcome"] for x in attempts] == ["connect_failed", "ok"]
    assert sum(e["attempts"] == 2 for e in finished) == 1
    assert sum(e["outcome"] == "incomplete" for e in finished) == 2
    assert any(e.get("cancel_requested") and e["cancel_confirmed"] is None
               for e in finished)
    successes = [e["usage"] for e in finished if e["outcome"] == "ok"]
    assert any(not u["complete"] and u["prompt_tokens"] is None for u in successes)
    assert sum(u["input_uncached"] == 7 and u["output_text"] == 3 and
               u["complete"] for u in successes) >= 3
    print(f"ok  {len(finished)} requests, matched attempts, counters, log privacy")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--sdk", action="store_true")
    parser.add_argument("--slow", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b:
        with tempfile.TemporaryDirectory() as negative:
            check_publication(Path(negative), {"a": a, "b": b})
        with gateway(Path(temp), {"a": a, "b": b}) as (data, admin, op, path):
            key, restricted = access(data, admin, op, a, b)
            token = key["secret"]
            streaming(data, admin, op, key, restricted, a, b)
            failure_paths(data, token, a, b)
            fallback(data, token, a, b)
            if args.sdk:
                sdk(data, restricted, b)
            revoke(data, admin, op, key)
            before = len(b.calls)
            error = call(data, ROUTE, restricted, chat("overload"), 429)["error"]
            assert error["code"] == "provider_rate_limited"
            call(data, ROUTE, restricted, chat(), 503)
            assert len(b.calls) == before + 1
            print("ok  429 opens the circuit without replay")
            final = call(admin, CONSOLE, op)["requests"][0]
            assert final["code"] == 503
            logs(path, [op, token, restricted], final["id"])
    if args.slow:
        # Keep timeout and health-probe history out of the failover fixture.
        with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b, gateway(
                Path(temp), {"a": a, "b": b}) as (data, admin, op, _):
            deadline(data, issue(admin, op)["secret"], a, b)


if __name__ == "__main__":
    main()
