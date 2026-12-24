"""Loopback HTTP decisions."""
from copy import deepcopy
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from core import (CONSOLE, MARKER, MODELS, PREVIEW, call, connect, gateway, issue,
                  request)
from mock_chat import App, BIN, backend, bundle

TYPED = "/v1/systemone"
NATIVE = "/api/v1/decisions"
NEURALDEEP = "/v1/decisions"
PROFILES = {TYPED: "typesafe.evaluate.v1", NATIVE: "zato.decisions.v1"}
OP = "decision.evaluate"
MODEL = "demo/decision@r1"
ALIAS = "decisions/default"
UPSTREAM = "qev-0.8b-q8_0"
HEADER = "X-Zato-Output-Fingerprint"
FP = "test-scoring-v1"
QUESTIONS = {
    "refund": {"type": "noul", "instructions": "Refund requested?"},
    "team": {"type": "choice", "instructions": "private-rubric-marker",
             "criteria": {"technical": "Fault", "billing": "Invoice", "fraud": None}},
    "urgency": {"type": "score", "instructions": "Urgent?",
                "criteria": ["Can wait", "Today", "Blocking"]},
}
ANSWERS = {
    "refund": {"type": "noul", "noul": 0.88},
    "team": {"type": "choice", "choice": "billing",
             "probabilities": {"technical": 0.12, "billing": 0.8, "fraud": 0.08},
             "confidence": 0.7},
    # An asymmetric scale makes score confidence differ from choice confidence.
    "urgency": {"type": "score", "score": 0.4,
                "legend": {"0": "Can wait", "1": "Today", "2": "Blocking"},
                "probabilities": {"0": 0.7, "1": 0.2, "2": 0.1},
                "confidence": 0.4},
}
PROVENANCE = dict(model_revision="test-r1", output_fingerprint=FP,
                  scoring_mode="label_probabilities")
PAYLOAD = dict(model=ALIAS, state=MARKER, questions=QUESTIONS)
REPLY = dict(model=UPSTREAM, answers=ANSWERS, usage=dict(input_tokens=159, output_tokens=0))


class Decisions(App):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.calls.append((self.path, self.headers, body))
        reply = self.server.reply
        if not isinstance(reply, bytes):
            reply = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        if getattr(self.server, "fingerprint", None):
            self.send_header(HEADER, self.server.fingerprint)
        self.send_header("Content-Length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)


def decisions(registry, routes, bindings, upstream=UPSTREAM, profiles=PROFILES):
    registry["models"].append(dict(id=MODEL, operations=[OP], revision="test-r1",
                                   output_fingerprint=FP))
    registry["aliases"][ALIAS] = MODEL
    for path, profile in profiles.items():
        spec = dict(profile=profile, method="POST", request="json", response="json")
        routes.append(dict(spec, operation=OP, path=path, model_selector="json.model"))
        bindings.append(dict(spec, id=OP, path=path))
        for node in registry["deployments"]:
            provider = node["provider"]
            features = ["choice", "noul", "score"]
            if provider == "b":
                # Intentionally cannot serve score/noul or native scoring.
                features = ["choice"]
            elif path == NATIVE:
                features.append("native_scores")
            name = provider + {TYPED: ".typed", NATIVE: ".native", NEURALDEEP: ".nd"}[path]
            node["offerings"].append(dict(
                id=name, model=MODEL, operation=OP, profile=profile,
                upstream_model=upstream, parameters=["state", "questions"],
                features=features, output_fingerprint=FP, approved=True,
                limits=dict(max_input_bytes=512*1024 if path == NEURALDEEP else 8192,
                            max_inflight=1)))


def grant(admin, operator, providers):
    return issue(admin, operator, operations=[OP], models=[MODEL], providers=providers)


def accepted(data, admin, op, key, a, b):
    token = key["secret"]
    catalog = call(data, MODELS, token)["data"]
    assert {m["id"] for m in catalog} == {MODEL, ALIAS}
    assert all(m["output_fingerprint"] == FP for m in catalog)
    a.reply = REPLY
    for path, profile in PROFILES.items():
        plan = dict(key_id=key["key_id"], operation=OP, model=ALIAS,
                    profile=profile, parameters={"state": MARKER, "questions": QUESTIONS},
                    features=["score", "choice", "noul"], input_bytes=100, fingerprint=FP)
        selected = call(admin, PREVIEW, op, plan)["selected"]
        assert selected == ("a.typed" if path == TYPED else "a.native")
        a.reply = REPLY if path == TYPED else dict(REPLY, provenance=PROVENANCE)
        conn, resp = request(data, path, token, dict(PAYLOAD, provider={"only": ["a"]}),
                             {HEADER: FP})
        try:
            assert resp.status == 200 and resp.headers[HEADER] == FP
            assert json.load(resp) == a.reply
        finally:
            conn.close()
        dest, headers, payload = a.calls[-1]
        assert dest == path and payload == dict(PAYLOAD, model=UPSTREAM)
        assert list(payload["questions"]) == list(QUESTIONS)
        assert list(payload["questions"]["team"]["criteria"]) == ["technical", "billing", "fraud"]
        assert not any(h in headers for h in ("Authorization", "Cookie", HEADER))
        row = call(admin, CONSOLE, op)["requests"][0]
        assert row["operation"] == OP and row["resolved"] == MODEL and row["attempts"] == 1
        usage = row["usage"]
        assert usage["complete"] and usage["prompt_tokens"] == 159 and usage["completion_tokens"] == 0
    assert not b.calls
    only_choice = dict(PAYLOAD, model="b/" + ALIAS, questions={"team": QUESTIONS["team"]})
    b.reply = dict(REPLY, answers={"team": dict(ANSWERS["team"], x_label_mass=0.93)})
    assert call(data, TYPED, token, only_choice) == b.reply
    assert len(b.calls) == 1 and b.calls[0][0] == TYPED
    a.reply = dict(REPLY, answers={"refund": ANSWERS["refund"]})
    noul = dict(QUESTIONS["refund"], criteria={"true": "Yes", "false": "No"})
    result = call(data, TYPED, token, dict(PAYLOAD, state={"text": MARKER}, questions={"refund": noul}))
    assert result == a.reply
    labels = ["low", "normal", "high", "urgent"]
    q = dict(QUESTIONS["urgency"], criteria=labels)
    for probabilities, score, confidence in (
        ([0.1, 0.2, 0.6, 0.1], 1.7, 0.5),
        ([0.25] * 4, 1.5, 0.0),
        ([0, 0, 0, 1], 3, 1),
    ):
        legend = {str(i): label for i, label in enumerate(labels)}
        answer = dict(type="score", score=score, confidence=confidence,
                      legend=legend, probabilities=dict(zip(legend, probabilities)))
        a.reply = dict(REPLY, answers={"urgency": answer}, provenance=PROVENANCE)
        assert call(data, NATIVE, token, dict(PAYLOAD, questions={"urgency": q})) == a.reply
    print("ok  scoped catalog, both routes, label order, usage, x_label_mass and native provenance")


def denied(data, admin, op, key, a, b):
    token = key["secret"]
    before = len(a.calls), len(b.calls)
    chat = issue(admin, op)["secret"]
    call(data, TYPED, chat, PAYLOAD, 403)
    call(data, TYPED, op, PAYLOAD, 401)
    call(data, NATIVE, token, PAYLOAD, 400, {HEADER: "different"})
    call(data, TYPED, token, dict(PAYLOAD, state="x"*9000), 413)
    call(data, TYPED, token, dict(PAYLOAD, model="b/" + ALIAS), 400)
    call(data, TYPED, token, dict(PAYLOAD, provider={"only": ["a"], "ignore": ["a"]}), 400)
    pick_b = dict(PAYLOAD, model="b/" + ALIAS, questions={"team": QUESTIONS["team"]})
    call(data, NATIVE, token, pick_b, 400)
    plan = dict(operation=OP, key_id=key["key_id"], model=pick_b["model"],
                profile=PROFILES[NATIVE], parameters={}, features=["choice"], input_bytes=16)
    assert call(admin, PREVIEW, op, plan)["selected"] is None
    for invalid in (
        dict(state=None), dict(state="  "), dict(state=[]), dict(questions={}),
        dict(stream=False), dict(images=[]), dict(calibrated=True), dict(profile=PROFILES[NATIVE]),
        dict(questions={str(i): QUESTIONS["refund"] for i in range(33)}),
        dict(questions={" ": QUESTIONS["team"]}),
    ):
        call(data, TYPED, token, dict(PAYLOAD, **invalid), 400)
    for invalid in (
        dict(type="binary"), dict(type="score"), dict(instructions=""),
        dict(criteria=["a"]), dict(criteria={"a": 0, "b": "b"}),
        dict(criteria={str(i): None for i in range(53)}), dict(criteria={"a": None}),
        dict(type="score", criteria=["a"]*11), dict(type="score", criteria=["a", ""]),
        dict(type="noul", criteria=None), dict(type="noul", criteria={"yes": "Yes"}),
        dict(confidence=True), dict(explanation=False),
    ):
        q = dict(QUESTIONS["team"], **invalid)
        call(data, NATIVE, token, dict(PAYLOAD, questions={"q": q}), 400)
    for target in ('"refund":', '"billing":', '"model":'):
        raw = json.dumps(PAYLOAD).replace(target, target + ' "duplicate", ' + target, 1)
        conn = connect(data)
        conn.request("POST", TYPED, raw, {"Authorization": "Bearer " + token,
                                         "Content-Type": "application/json"})
        assert conn.getresponse().status == 400
        conn.close()
    assert before == (len(a.calls), len(b.calls))
    print("ok  bad controls, malformed questions, profile and feature mismatch, zero dispatches")


def invalid_answers(data, token, a, b):
    before = len(b.calls)

    # B can answer this question, but a malformed response from A is terminal.
    a.reply = dict(REPLY, answers={"team": dict(ANSWERS["team"], confidence=0.1)})
    query = dict(PAYLOAD, questions={"team": QUESTIONS["team"]},
                 provider={"order": ["a", "b"], "allow_fallbacks": True})
    call(data, TYPED, token, query, 502)
    assert len(b.calls) == before

    def rejected(reply, path=TYPED, fingerprint=FP):
        # A verified success separates independent contract failures.
        a.reply = REPLY if path == TYPED else dict(REPLY, provenance=PROVENANCE)
        a.fingerprint = FP
        call(data, path, token, PAYLOAD)
        a.fingerprint = fingerprint
        a.reply = reply
        n = len(a.calls)
        call(data, path, token, dict(PAYLOAD, provider={"allow_fallbacks": True}), 502)
        assert len(a.calls) == n + 1 and len(b.calls) == before

    rejected(REPLY, fingerprint="different")
    a.fingerprint = FP
    rejected(REPLY, NATIVE)
    rejected(dict(REPLY, provenance=PROVENANCE))
    for changes in (dict(model_revision="old"), dict(scoring_mode="calibrated"),
                    dict(output_fingerprint="other"), dict(extra="sensitive")):
        rejected(dict(REPLY, provenance=dict(PROVENANCE, **changes)), NATIVE)
    for invalid in (dict(model="other"), dict(usage={}), dict(error="sensitive"),
                    dict(usage=dict(REPLY["usage"], total_tokens=161)),
                    dict(usage=dict(REPLY["usage"], input_tokens=-1)),
                    dict(answers={"wrong": ANSWERS["refund"]}),
                    dict(answers=dict(ANSWERS, extra=ANSWERS["refund"]))):
        rejected(dict(REPLY, **invalid))
    for name, changes in (
        ("refund", dict(noul=False)), ("refund", dict(noul=1.01)),
        ("refund", dict(noul=float("nan"))), ("refund", dict(confidence=0.9)),
        ("team", dict(choice="fraud")), ("team", dict(choice="other")),
        ("team", dict(type="noul")), ("team", dict(confidence=0.8)),
        ("team", dict(x_label_mass=-0.1)), ("team", dict(explanation="sensitive")),
        ("team", dict(probabilities={"technical": 0.12, "billing": 0.8, "x": 0.08})),
        ("team", dict(probabilities={"technical": 0.12, "billing": 0.8, "fraud": 0.07})),
        ("team", dict(probabilities={"technical": -0.1, "billing": 0.8, "fraud": 0.3})),
        ("urgency", dict(score=2.1)), ("urgency", dict(score=1.0)),
        ("urgency", dict(confidence=0.55)), ("urgency", dict(legend={"0": "Can wait"})),
        ("urgency", dict(legend={"0": "Today", "1": "Can wait", "2": "Blocking"})),
    ):
        bad = deepcopy(REPLY)
        bad["answers"][name].update(changes)
        rejected(bad)
    for key in ('"refund":', '"billing":', '"0":', '"model":'):
        raw = json.dumps(REPLY).replace(key, key + ' 0, ' + key, 1)
        rejected(raw.encode())
    print("ok  wrong IDs, types, confidence, distributions, provenance and duplicate keys → 502")


def publication(root, server):
    path = root / "registry.yaml"
    original = json.loads(path.read_text())
    for case in ("missing", "different"):
        obj = deepcopy(original)
        typed, native = obj["deployments"][0]["offerings"][-2:]
        if case == "missing":
            obj["models"][-1]["output_fingerprint"] = None
            typed["output_fingerprint"] = native["output_fingerprint"] = None
        else:
            native["output_fingerprint"] = "other"
        path.write_text(json.dumps(obj))
        result = subprocess.run([BIN, "validate", root], capture_output=True)
        assert result.returncode and b"fingerprint" in result.stderr

    def unsupported(registry, routes, bindings):
        decisions(registry, routes, bindings)
        native = registry["deployments"][0]["offerings"][-1]
        for item in (native, routes[-1], bindings[-1]):
            item["profile"] = "unknown.decisions.v2"

    unsupported_root = root / "unsupported"
    unsupported_root.mkdir()
    before = len(server.probes), len(server.calls)
    bundle(unsupported_root, {"a": server}, extra=unsupported)
    db = unsupported_root / "test.db"
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    subprocess.check_output([BIN, "bootstrap", db], env=env)
    result = subprocess.run([BIN, "serve", unsupported_root, db, "0", "0"],
                            capture_output=True, timeout=4, env=env)
    assert result.returncode and b"unsupported route" in result.stderr and not result.stdout
    assert before == (len(server.probes), len(server.calls))
    print("ok  publication rejects missing or conflicting fingerprints and unknown profile")


def test():
    with tempfile.TemporaryDirectory() as tmp, backend(handler=Decisions) as a, backend(handler=Decisions) as b:
        root = Path(tmp)
        with gateway(root, {"a": a, "b": b}, extra=decisions) as (data, admin, op, log):
            key = grant(admin, op, ["a", "b"])
            accepted(data, admin, op, key, a, b)
            denied(data, admin, op, key, a, b)
            invalid_answers(data, key["secret"], a, b)
            console = json.dumps(call(admin, CONSOLE, op))
        for marker in (MARKER, "private-rubric-marker", "sensitive", key["secret"], op):
            assert marker not in console and marker not in log.read_text()
        publication(root, a)


def neuraldeep(model):
    def profile(registry, routes, bindings):
        decisions(registry, routes, bindings, model,
                  {**PROFILES, NEURALDEEP: "neuraldeep.decisions.v1"})

    with tempfile.TemporaryDirectory() as tmp, backend(handler=Decisions) as app:
        with gateway(Path(tmp), {"a": app}, extra=profile) as (data, admin, op, log):
            token = grant(admin, op, ["a"])["secret"]
            counts = dict(questions=3, options=8, state_tokens=7, state_truncated=False,
                          units_charged=1)
            answers = deepcopy(ANSWERS)
            answers["team"]["confidence"] = 0.53
            answers["urgency"]["confidence"] = 0.91
            if model == "clef-flash":
                counts.update(state_tokens=None, input_tokens=328, units_charged=4)
                # Rounded thirds sum to 0.9999 while the mean rounds to 1.
                answers["urgency"].update(score=1, probabilities=dict.fromkeys("012", 0.3333))
            reply = dict(model=model, answers=answers, usage=counts)
            app.reply = reply
            call(data, NEURALDEEP, token, dict(PAYLOAD, provenance=PROVENANCE), 400)
            assert not app.calls
            assert call(data, NEURALDEEP, token, PAYLOAD, headers={HEADER: FP}) == reply
            path, _, body = app.calls[-1]
            assert path == NEURALDEEP and body == dict(PAYLOAD, model=model)
            usage = call(admin, CONSOLE, op)["requests"][0]["usage"]
            assert usage["prompt_tokens"] == counts.get("input_tokens")
            assert usage["completion_tokens"] is None and not usage["complete"]
            assert usage["service"] == {k: v for k, v in counts.items()
                                        if v is not None and k != "input_tokens"}
            app.reply = dict(reply, usage=dict(counts, state_truncated=True))
            assert call(data, NEURALDEEP, token, PAYLOAD) == app.reply
            assert call(admin, CONSOLE, op)["requests"][0]["usage"]["service"]["state_truncated"]

            def rejected(response, path=NEURALDEEP):
                if path == NEURALDEEP:
                    app.reply = reply
                    call(data, path, token, PAYLOAD)
                app.reply = response
                call(data, path, token, PAYLOAD, 502)

            # A different profile must not inherit these confidence rules.
            strict = dict(reply, usage=REPLY["usage"])
            rejected(strict, TYPED)
            rejected(dict(strict, provenance=PROVENANCE), NATIVE)
            rejected(dict(reply, provenance=PROVENANCE))
            rejected(dict(reply, usage=REPLY["usage"]))
            rejected(dict(reply, usage={k: v for k, v in counts.items() if k != "state_tokens"}))
            for change in (dict(state_tokens=-1), dict(state_truncated=1),
                           dict(questions=2), dict(options=9), dict(units_charged=1.5),
                           dict(input_tokens=None), dict(secret="sensitive")):
                rejected(dict(reply, usage=dict(counts, **change)))
            duplicate = json.dumps(reply).replace('"options":', '"options": 8, "options":')
            rejected(duplicate.encode())
            for name, changes in (("team", dict(confidence=-0.1)),
                                  ("team", dict(choice="technical")),
                                  ("urgency", dict(score=1.01)),
                                  ("urgency", dict(confidence=1.01)),
                                  ("urgency", dict(probabilities=dict.fromkeys("012", 0.3332)))):
                invalid = deepcopy(reply)
                invalid["answers"][name].update(changes)
                rejected(invalid)

            labels = dict.fromkeys([str(i) for i in range(16)])
            questions = {str(i): dict(QUESTIONS["team"], criteria=labels) for i in range(32)}
            answer = dict(type="choice", choice="0", confidence=0.1,
                          probabilities=dict.fromkeys(labels, 1 / 16))
            app.reply = dict(reply, answers=dict.fromkeys(questions, answer),
                             usage=dict(counts, questions=32, options=512))
            payload = dict(PAYLOAD, questions=questions)
            assert call(data, NEURALDEEP, token, payload) == app.reply
            before = len(app.calls)
            questions["0"]["criteria"] = dict(labels, extra=None)
            call(data, NEURALDEEP, token, payload, 400)
            call(data, NEURALDEEP, token, dict(PAYLOAD, state="x" * (256 * 1024)), 413)
            call(data, NEURALDEEP, token, PAYLOAD, 400, {HEADER: "different"})
            assert len(app.calls) == before
            console = json.dumps(call(admin, CONSOLE, op))
        for marker in (MARKER, "private-rubric-marker", "sensitive", token, op):
            assert marker not in console and marker not in log.read_text()
        print(f"ok  synthetic {model} confidence, probabilities, usage, profile isolation, limits")


if __name__ == "__main__":
    test()
    for name in ("frida-decisions", "clef-flash"):
        neuraldeep(name)
