"""Provider status handling over real HTTP with and without a ZATO relay."""
import argparse
import json
from pathlib import Path
import tempfile

from core import CONSOLE, call, chat, gateway, issue, request
from inference import chain, probe
from mock_chat import MODEL, ROUTE, backend
from peers import Engine
from text import RESPONSES


class Failing(Engine):
    def do_POST(self):
        if not hasattr(self.server, "failure"):
            return super().do_POST()  # Certification during peer import.
        status, delays = self.server.failure
        self.rfile.read(int(self.headers["Content-Length"]))
        self.server.calls.append(status)
        self.send_response(status)
        for value in delays:
            self.send_header("Retry-After", value)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Should-Retry", "true")
        self.send_header("X-Zato-Provider-Error", "provider_configuration_error")
        for name in ("Location", "Set-Cookie", "X-Request-ID", "WWW-Authenticate"):
            self.send_header(name, "sensitive-marker")
        self.end_headers()
        self.wfile.write(json.dumps({"error": dict(getattr(self.server, "detail", {"code": "invalid_key"}),
                                                   message="sensitive-marker")}).encode())


CASES = (
    (400, 502, "upstream_contract_error"),
    (413, 502, "upstream_contract_error"),
    (422, 502, "upstream_contract_error"),
    (401, 502, "provider_configuration_error"),
    (403, 502, "provider_configuration_error"),
    (429, 429, "provider_rate_limited"),
    (503, 503, "provider_unavailable"),
    (408, 504, "upstream_timeout"),
    (504, 504, "upstream_timeout"),
    (500, 502, "upstream_error"),
    (502, 502, "upstream_error"),
    (508, 502, "upstream_error"),
    (307, 502, "upstream_error"),
)


def check(raw, status, code, peer, path=ROUTE, delays=("17",), detail=None):
    with backend(handler=Failing) as app, chain(app, path, peer) as (data, admin, op, key, model):
        app.failure = raw, delays
        if detail:
            app.detail = detail
        before = len(app.calls)
        body = (chat(model=model, stream=True) if path == ROUTE
                else dict(model=model, input="hello", stream=True))
        conn, res = request(data, path, key, body)
        try:
            assert res.status == status, (path, raw, res.status, peer)
            assert res.headers["X-Should-Retry"] == "false"
            expected = "17" if raw in (429, 503) and delays == ("17",) else None
            assert res.headers.get("Retry-After") == expected
            response = res.read()
            assert b"sensitive" not in response and "sensitive" not in str(res.headers)
            assert all(h not in res.headers for h in ("Location", "WWW-Authenticate", "Set-Cookie"))
            assert json.loads(response)["error"]["code"] == code
        finally:
            conn.close()
        assert app.calls[before:] == [raw]
        view = call(admin, CONSOLE, op)
        node = next(n for n in view["nodes"] if n["id"] == ("relay" if peer else "a-01"))
        row = view["requests"][0]
        assert row["attempts"] == 1 and (row["code"], row["outcome"]) == (status, code)
        assert row["upstream_status"] == (status if peer else raw) and row.get("retry_after_secs") == (17 if expected else None)
        assert "sensitive" not in json.dumps(view)
        if raw == 503 and expected and not peer and path == ROUTE:
            call(data, path, key, body, 503)
            blocked_row = call(admin, CONSOLE, op)["requests"][0]
            assert ["cooldown", "a-01"] in blocked_row["rejected"], blocked_row
            assert app.calls[before:] == [raw]
        if raw == 503 and expected:
            assert node["unavailable_reason"] == "cooldown" and 0 < node["cooldown_secs"] <= 17
        blocked = raw in (401, 403, 429) or (raw == 503 and expected)
        assert node["state"] == ("unavailable" if blocked else "ready"), (raw, peer, node["state"])


def no_replay(sdk):
    for raw, status, code in CASES:
        with tempfile.TemporaryDirectory() as work, backend(handler=Failing) as a, backend() as b, \
                gateway(Path(work), {"a": a, "b": b}) as (data, admin, op, log):
            key = issue(admin, op)["secret"]
            a.failure = raw, []
            options = {"order": ["a"], "allow_fallbacks": True}
            if sdk:
                import openai
                # Leave SDK retries at their default to catch accidental replay.
                with openai.OpenAI(api_key=key, base_url=data + "/v1", timeout=4) as client:
                    try:
                        client.chat.completions.create(**chat(), extra_body={"provider": options})
                    except openai.APIStatusError as exc:
                        assert exc.status_code == status and exc.code == code and exc.request_id
                        assert (isinstance(exc, openai.RateLimitError)) == (raw == 429)
                        assert "sensitive" not in str(exc)
                    else:
                        raise AssertionError("an error triggered a successful replay")
            else:
                error = call(data, ROUTE, key, chat(provider=options), status)["error"]
                assert error["code"] == code
            assert a.calls == [raw] and not b.calls
            assert "sensitive-marker" not in log.read_text()
            if raw == 503:
                assert probe(admin, op, "a-01", MODEL, False)["outcome"] == code
                assert a.calls == [503, 503] and not b.calls
                call(data, ROUTE, key, chat(provider=options), 503)
                assert a.calls == [503] * 3 and not b.calls
                assert call(data, ROUTE, key, chat())["model"] == "b-internal"


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--sdk", action="store_true")
    args = parser.parse_args()
    for relay in (False, True):
        for case in CASES:
            check(*case, relay)
        check(400, 400, "context_length_exceeded", relay, detail={"code": "context_length_exceeded"})
        check(400, 400, "context_length_exceeded", relay, detail={"type": "exceed_context_size_error"})
        check(422, 422, "invalid_max_tokens", relay, RESPONSES, detail={"param": "max_output_tokens"})
        check(429, 429, "provider_rate_limited", relay, RESPONSES)
        check(503, 503, "provider_unavailable", relay, delays=("5", "6"))
        print("PASS sanitized HTTP errors, Retry-After, health, Chat/Responses SSE,",
              "relay" if relay else "direct", flush=True)
    no_replay(args.sdk)
    print("PASS no POST replay with fallback enabled,", "OpenAI SDK" if args.sdk else "HTTP")
