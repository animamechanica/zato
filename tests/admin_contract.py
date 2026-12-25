"""Cross-check documented operator methods without invoking a mutation."""
from contextlib import closing
from pathlib import Path
import tempfile

import yaml

from core import connect, gateway
from mock_chat import ROOT, backend


def main():
    spec = yaml.safe_load((ROOT / "docs/ZATO/examples/api/admin.openapi.yaml").read_text())
    with tempfile.TemporaryDirectory() as tmp, backend() as app, gateway(
            Path(tmp), {"a": app}) as (_, admin, op, _):
        for path, item in spec["paths"].items():
            methods = {name.upper() for name in item if name not in ("parameters", "summary", "description")}
            if "GET" in methods:
                methods.add("HEAD")
            with closing(connect(admin)) as conn:
                conn.request("OPTIONS", path.replace("{id}", "a"),
                             headers={"Authorization": "Bearer " + op})
                response = conn.getresponse()
                assert response.status == 405, (path, response.status)
                allowed = {m.strip() for m in response.getheader("Allow", "").split(",")}
                assert methods == allowed, (path, methods, allowed)
    print("PASS operator methods", len(spec["paths"]), "paths")


if __name__ == "__main__":
    main()
