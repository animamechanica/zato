"""Execute the documented workflow with the real binary and a local fixture."""
from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.parse import urldefrag, urlsplit

from connect import Provider, models
from core import ADMIN, MODELS, call
from mock_chat import BIN, ROOT, backend


def links(root):
    for path in [root / "llms.txt", *(root / "docs").glob("AGENT*.md")]:
        text = path.read_text()
        for link in re.findall(r"\]\(([^)]+)\)", text):
            url = urlsplit(link)
            if url.scheme or url.netloc:
                assert url.scheme == "https" and url.hostname and url.username is None, (path, link)
                continue
            name, anchor = urldefrag(link)
            target = path.parent / name if name else path
            assert target.is_file(), (path, link)
            if anchor:
                assert f'id="{anchor}"' in target.read_text(), (path, link)


def snippets(name):
    text = (ROOT / "docs" / name).read_text()
    return re.findall(r"^```python\n(.*?)^```$", text, re.M | re.S)


def reference(ns):
    # Route both reference examples to this same private test installation.
    blocks = snippets("AGENT_API.md")
    scope = {}
    for block in blocks:
        source = (block.replace('data_port = 8080', f'data_port = {ns["data_port"]}')
                  .replace('admin_port = 9091', f'admin_port = {ns["control_port"]}')
                  .replace('"state/client.key"', repr(str(ns["client_file"])))
                  .replace('"state/operator.key"', repr(str(ns["state"] / "operator.key"))))
        exec(compile(source, "AGENT_API.md", "exec"), scope)
    assert scope["answer"]["choices"][0]["finish_reason"] == "stop"
    assert scope["rev"] == ns["active"]["revision"]
    assert scope["nodes"][0]["state"] == "ready"
    receipt, _ = scope["data"]("/api/v1/receipts/" + scope["rid"])
    assert receipt["outcome"] == "ok"


def exercise(root, app):
    app.scans, app.wrong, app.catalog = 0, False, models("tiny")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("ZATO_", "OTEL_"))}
    subprocess.run([BIN, "init", "state"], cwd=root, env=env, check=True,
                   stdout=subprocess.DEVNULL)
    proc = subprocess.Popen([BIN, "supervise", "start", "state", "0", "0"],
                            cwd=root, env=env, stdout=subprocess.PIPE)
    try:
        info = json.loads(proc.stdout.readline())
        state = root / "state"
        operator = (state / "operator.key").read_text().strip()
        ns, output = {}, io.StringIO()
        blocks = snippets("AGENT_SETUP.md")
        assert len(blocks) == 9
        with redirect_stdout(output):
            for i, block in enumerate(blocks):
                exec(compile(block, f"AGENT_SETUP.md block {i+1}", "exec"), ns)
                if i == 0:
                    ns.update(state=state, client_file=state / "demo-agent.key",
                              origin=f"http://127.0.0.1:{app.server_port}/v1",
                              data_port=int(info["data"].split(":")[-1]),
                              control_port=int(info["admin"].split(":")[-1]))
                if i == 3:
                    assert ns["admin"]("config") == ns["before"]
                    assert len(app.calls) == 2
                if i == 5:
                    client = ns["client_file"].read_text().strip()
                    assert ns["client_file"].stat().st_mode & 0o777 == 0o600
                if i == 6:
                    assert len(app.calls) == 2
                    assert len(ns["catalog"]["offers"]) == 1
                if i == 7:
                    assert len(app.calls) == 3
                    assert app.calls[-1][2]["model"] == "tiny"
                    assert "Authorization" not in app.calls[-1][1]
                    reference(ns)
                    assert len(app.calls) == 4
        assert operator not in output.getvalue() and client not in output.getvalue()
        call(info["data"], MODELS, client, status=401)
        assert call(info["admin"], ADMIN + "/config", operator) == ns["active"]
    finally:
        proc.terminate()
        proc.communicate(timeout=10)
        assert proc.returncode == 0


if __name__ == "__main__":
    links(ROOT)
    with tempfile.TemporaryDirectory() as work, backend(handler=Provider) as app:
        exercise(Path(work), app)
    print("PASS documented setup, preview, publication, scoped Chat and revoke")
