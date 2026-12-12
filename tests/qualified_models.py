"""Provider-qualified names on two loopback backends, including a TLS external mock."""
import json
import os
from pathlib import Path
import secrets
import tempfile
from unittest.mock import patch

from core import CONSOLE, MODELS, PLAN, PREVIEW, call, chat, gateway, issue
from mock_chat import ALIAS, MODEL, ROUTE, App, backend
from text import EMBED, FINGERPRINT, HEADER, REPLY, RESPONSES, VECTOR, Text, text
from transport import tls

PROVIDERS = ["home", "neuraldeep"]
SHORT = "qwen3.6-unlim-noreason"
EXACT = "neuraldeep/" + SHORT
EXACT_ALIAS = "neuraldeep/short"
NAMES = {MODEL, ALIAS, SHORT, "short"}


class ChatAndText(Text):
    def do_POST(self):
        if self.path == "/engine/chat":
            App.do_POST(self)
        else:
            super().do_POST()


def catalog(data, token, external, exact=True):
    rows = call(data, MODELS, token)["data"]
    expected = {name: ["home/" + name] for name in NAMES}
    if exact:
        expected[EXACT] = ["home/" + EXACT]
        expected[EXACT_ALIAS] = ["home/" + EXACT_ALIAS]
    if external:
        # Neither the exact ID nor the exact alias can be advertised as a pin
        # for another model, even when the exact target is hidden by the key.
        for name in (MODEL, ALIAS):
            expected[name].append("neuraldeep/" + name)
    assert len(rows) == len(expected)
    assert {r["id"]: sorted(r["provider_models"]) for r in rows} == expected


def scenario(data, admin, op, a, b):
    def grant(private=False, providers=PROVIDERS, models=(MODEL, EXACT)):
        return issue(admin, op, models=list(models), providers=providers, private_only=private)

    both = grant()
    token = both["secret"]
    private = grant(private=True)["secret"]
    restricted = grant(providers=["home"])["secret"]
    hidden = grant(models=[MODEL])["secret"]
    catalog(data, token, external=True)
    catalog(data, private, external=False)
    catalog(data, restricted, external=False)
    catalog(data, hidden, external=True, exact=False)
    models = {m["id"]: m["pinned"] for m in call(admin, CONSOLE, op)["models"]}
    assert models[MODEL]["neuraldeep/" + ALIAS] == "neuraldeep"
    assert EXACT not in models[MODEL] and EXACT_ALIAS not in models[MODEL]
    assert models[EXACT]["home/" + EXACT] == "home"

    def latest():
        return call(admin, CONSOLE, op)["requests"][0]

    def success(name, server, upstream, resolved=MODEL, headers=None, **controls):
        sizes = [len(s.calls) for s in (a, b)]
        result = call(data, ROUTE, token, chat(model=name, provider=controls), headers=headers)
        assert result["model"] == upstream
        for s, n in zip((a, b), sizes):
            assert len(s.calls) == n + (s is server)
        path, h, body = server.calls[-1]
        assert path == "/engine/chat" and body == chat(model=upstream)
        assert "X-Zato-Provider" not in h and token not in str(h)
        row = latest()
        assert row["model"] == name and row["resolved"] == resolved
        assert row["attempts"] == 1 and row["provider"] == ("home" if server is a else "neuraldeep")

    def denied(name, status, code, key=token, headers=None, **controls):
        sizes = len(a.calls), len(b.calls)
        result = call(data, ROUTE, key, chat(model=name, provider=controls), status, headers)
        assert result["error"]["code"] == code
        assert latest()["attempts"] == 0 and sizes == (len(a.calls), len(b.calls))

    for name in (MODEL, ALIAS):
        success(name, a, "a-internal")
        success("home/" + name, a, "a-internal", order=["neuraldeep"])
        success("neuraldeep/" + name, b, "b-internal", order=["home"], allow_fallbacks=True)
    external = "neuraldeep/" + ALIAS
    success(ALIAS, b, "b-internal", order=["neuraldeep"])
    success(external, b, "b-internal", headers={"X-Zato-Provider": "neuraldeep"},
            only=["neuraldeep"], ignore=["home"])
    plan = dict(PLAN, key_id=both["key_id"], model=external)
    assert call(admin, PREVIEW, op, plan)["selected"] == "b.chat"

    for name in (EXACT, EXACT_ALIAS):
        success(name, a, "exact-internal", EXACT)
        success("home/" + name, a, "exact-internal", EXACT)
        denied(name, 404, "model_not_found", key=hidden)
    for name in ("unknown/" + ALIAS, "a-01/" + MODEL, "home/unknown", "home/neuraldeep/" + MODEL):
        denied(name, 404, "model_not_found")
    for headers in ({"X-Zato-Provider": "home"}, {"X-Zato-Deployment": "a-01"}):
        denied(external, 400, "invalid_request", headers=headers)
    denied(external, 400, "invalid_request", only=["home"])
    denied(external, 400, "invalid_request", ignore=["neuraldeep"])
    for key in (private, restricted):
        denied(external, 503, "no_eligible_offering", key=key, allow_fallbacks=True)
    denied(external, 503, "no_eligible_offering", headers={"X-Zato-Policy": "private-only"})

    text_key = issue(admin, op, operations=["llm.responses", "text.embed"],
                     models=["demo/respond@r1", "demo/embed@r1"], providers=PROVIDERS,
                     private_only=False)["secret"]
    models = {r["id"]: r for r in call(data, MODELS, text_key)["data"]}
    assert models["embed"]["output_fingerprint"] == FINGERPRINT
    before = len(a.calls), len(b.calls)
    prefer_b = dict(order=["neuraldeep"])
    call(data, RESPONSES, text_key, dict(REPLY, model="home/respond", provider=prefer_b))
    assert a.calls[-1][2]["model"] == "respond-internal"
    payload = dict(VECTOR, model="home/demo/embed@r1", provider=prefer_b)
    call(data, EMBED, text_key, payload, headers={HEADER: FINGERPRINT})
    assert a.calls[-1][2]["model"] == "embed-internal"
    assert (len(a.calls), len(b.calls)) == (before[0]+2, before[1])

    # Refuse the connection before any request bytes. A short name can fall
    # back with explicit permission. A qualified one cannot switch providers.
    a.shutdown()
    a.server_close()
    before = len(b.calls)
    options = dict(allow_fallbacks=True, order=PROVIDERS)
    call(data, ROUTE, token, chat(model="home/" + ALIAS, provider=options), 502)
    assert latest()["attempts"] == 1 and len(b.calls) == before
    call(data, ROUTE, token, chat(model=ALIAS, provider=options))
    assert latest()["attempts"] == 2 and len(b.calls) == before + 1
    assert b.calls[-1][2]["model"] == "b-internal"


def test(root, a, b):
    origin = f"https://local-app.invalid:{b.server_port}"
    secret = root / "synthetic"
    secret.write_text(secrets.token_hex(32))
    pins = root / "pins.json"
    pins.write_text(json.dumps([dict(deployment="b-01", origin=origin, ip="127.0.0.1",
                                    ca_file=str(root / "ca.pem"), external_provider="neuraldeep",
                                    bearer_file=str(secret))]))

    def configure(registry, routes, bindings):
        home, external = registry["deployments"]
        for provider, deployment, name in zip(registry["providers"], (home, external), PROVIDERS):
            provider["id"] = deployment["provider"] = name
        registry["providers"][1].update(data_policy="external", processing_chain_private=False)
        external.update(base_url=origin, auth=dict(mode="file", ref="file:/run/secrets/synthetic"))
        registry["models"].append(dict(registry["models"][0], id=EXACT))
        registry["aliases"].update({SHORT: MODEL, "short": MODEL, EXACT_ALIAS: EXACT})
        home["offerings"].append(dict(home["offerings"][0], id="a.exact", model=EXACT,
                                      upstream_model="exact-internal"))
        text(registry, routes, bindings)

    with patch.dict(os.environ, ZATO_ORIGINS=str(pins), ZATO_TRUSTED_PROXIES=""), gateway(
            root, {"a": a, "b": b}, extra=configure) as (data, admin, op, _):
        scenario(data, admin, op, a, b)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp, backend(handler=ChatAndText) as a, \
            backend(tls(Path(temp)), handler=ChatAndText) as b:
        test(Path(temp), a, b)
    print("PASS provider-qualified names, catalog, exact IDs, pins, privacy, conflicts, fallback")
