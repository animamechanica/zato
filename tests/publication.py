"""Private Chat stays private when an external path and alias are published."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from activation import CONFIG, change, serve
from core import ADMIN, MODELS, call, chat, issue, wait_until
from mock_chat import BIN, MODEL, ROUTE, backend, bundle
from transport import tls


def test(root, private, external):
    origin = f"https://local-app.invalid:{external.server_port}"
    key = root / "provider.key"
    key.write_text(secrets.token_hex(32))
    pins = root / "origins.json"
    pins.write_text(
        json.dumps(
            [
                dict(
                    deployment="b-01",
                    external_provider="b",
                    origin=origin,
                    ip="127.0.0.1",
                    bearer_file=str(key),
                    ca_file=str(root / "ca.pem"),
                )
            ]
        )
    )

    def configure(registry, enabled=False):
        registry["providers"][1].update(data_policy="external", processing_chain_private=False)
        registry["deployments"][1].update(
            enabled=enabled,
            base_url=origin,
            auth={"mode": "file", "ref": "file:/run/secrets/provider.key"},
        )
        if enabled:
            registry["aliases"]["chat/extra"] = MODEL
        else:
            registry["deployments"].pop()

    servers = {"a": private, "b": external}
    bundle(root, servers, configure)
    stage = root / "staged" / "next"
    stage.mkdir(parents=True)
    digest = bundle(stage, servers, lambda registry: configure(registry, True))
    stage.rename(stage.with_name(digest))
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32), ZATO_ORIGINS=str(pins))
    db = root / "db"
    op = json.loads(subprocess.check_output([BIN, "bootstrap", db], env=env))["secret"]
    with serve(root, db, env) as (admin, data):
        private_key = issue(admin, op)
        mixed = issue(admin, op, private_only=False)
        body = dict(digest=digest)
        preview = call(admin, ADMIN + "/console/inspect", op, body)
        assert preview["alias_changes"] == [dict(alias="chat/extra", model=MODEL, previous=None)]
        home, remote = preview["nodes"]
        assert home["models"] == remote["models"] == remote["changed_models"] == [MODEL]
        assert not home["changed_models"] and remote["external"] and not home["external"]
        impact = preview["impact"]
        assert impact["required"] and not impact["resets"]
        changes = {row["key"]: row for row in impact["changes"]}
        for grant, expected in [(private_key, {"a"}), (mixed, {"a", "b"})]:
            row = changes[grant["key_id"]]
            assert {o["provider"] for o in row["added"]} == expected
            assert all("chat/extra" in o["aliases"] for o in row["added"])
            assert all("chat/extra" not in o["aliases"] for o in row["removed"])
            assert all(o["private"] == (o["provider"] == "a") for o in row["added"])
        rev = impact["revision"]
        change(admin, op, rev, CONFIG + "/activate", body, 412)
        change(admin, op, rev, CONFIG + "/activate", body)
        same = call(admin, ADMIN + "/console/inspect", op, body)
        assert not same["alias_changes"]
        assert all(not n["changed_models"] and not n["removed_models"] for n in same["nodes"])
        wait_until(
            lambda: all(n["state"] == "ready" for n in call(admin, ADMIN + "/deployments", op))
        )
        only = issue(admin, op, providers=["b"])["secret"]
        assert not call(data, MODELS, only)["data"]
        pin = {"X-Zato-Deployment": "b-01"}
        call(data, ROUTE, private_key["secret"], chat(model="chat/extra"), 503, pin)
        assert not external.calls
        call(data, ROUTE, mixed["secret"], chat(model="chat/extra"), headers=pin)
        assert len(external.calls) == 1


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        with backend() as private, backend(tls=tls(root)) as external:
            test(root, private, external)
    print("PASS external path, new alias, confirmation, private-only and empty intersection")
