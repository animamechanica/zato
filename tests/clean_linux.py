"""Run the packaged gateway on stock Ubuntu and the Chat fixture separately."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def clean_install():
    root = Path(__file__).resolve().parents[1]
    archive = "zato-linux-x86_64.tar.gz"
    runner = os.getenv("ZATO_TEST_DRIVER", "python:3.13-slim")
    with tempfile.TemporaryDirectory() as shared:
        common = ["docker", "run", "--rm", "--read-only", "--cap-drop=ALL",
                  "--user", f"{os.getuid()}:{os.getgid()}",
                  "-v", f"{shared}:/work", "-w", "/work"]
        gateway = subprocess.check_output([
            *common, "-d", "--network=none", "--tmpfs", "/tmp",
            "-v", f"{root / 'target' / archive}:/pkg/{archive}:ro",
            "-v", f"{root / 'target' / archive}.sha256:/pkg/{archive}.sha256:ro",
            "ubuntu:24.04", "bash", "-ec", """
                for tool in cargo python python3; do
                    if command -v "$tool"; then exit 1; fi
                done
                (cd /pkg && sha256sum -c zato-linux-x86_64.tar.gz.sha256)
                tar xzf /pkg/zato-linux-x86_64.tar.gz
                (cd zato-linux-x86_64 && sha256sum -c zato.sha256)
                bin=./zato-linux-x86_64/zato
                "$bin" init state
                for i in 1 2; do
                    "$bin" start state 0 0 > "$i.info" &
                    pid=$!
                    until test -f "$i.stop"; do kill -0 "$pid"; sleep .05; done
                    kill -TERM "$pid"
                    wait "$pid" || test "$?" = 143
                done
            """], text=True).strip()
        try:
            subprocess.run([*common, "--network=container:" + gateway,
                            "-v", f"{root / 'tests'}:/tests:ro", "--entrypoint", "python3",
                            runner, "-B", "/tests/clean_linux.py", "client"],
                           timeout=60, check=True)
        finally:
            subprocess.run(["docker", "stop", "-t", "2", gateway],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def client():
    from contextlib import contextmanager
    import json
    from quickstart import backend, exercise, Provider, wait_until

    cycle = iter((1, 2))

    @contextmanager
    def launch(root):
        i = next(cycle)
        ready = Path(f"{i}.info")
        wait_until(lambda: ready.exists() and ready.stat().st_size)
        info = json.loads(ready.read_text())
        yield info["admin"], info["data"]
        Path(f"{i}.stop").touch()

    wait_until(lambda: Path("state/operator.key").exists())
    with backend(handler=Provider) as app:
        exercise(Path("state"), app, launch)
    print("PASS isolated Ubuntu, no Python or Cargo, JSON, SSE, restart and revoke")


if __name__ == "__main__":
    client() if sys.argv[1:] == ["client"] else clean_install()
