"""Remote music session. Delivered via SSH stdin by media_apps.py."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sys
import tempfile
import threading


def main():
    os.umask(0o077)
    root = Path.cwd()
    settings = json.loads(sys.stdin.buffer.readline(32768))
    if root != Path(settings["directory"]) or not (root / "installed").is_file():
        raise SystemExit("Install MusicGen in the selected directory first")
    for name in ("listener.py", "music.py", "generate.py", "weights.sha256", "requirements.txt"):
        if hashlib.sha256((root / name).read_bytes()).hexdigest() != settings["hashes"][name]:
            raise SystemExit("MusicGen installation differs from the package")
    from listener import serve
    from music import application
    test = settings["test"]
    state = root / "jobs"
    if test:
        if not re.fullmatch("[a-f0-9]{32}", test):
            raise ValueError("invalid test ID")
        state = root / ("test-" + test)
    keep = False

    def watch():
        nonlocal keep
        # The SSH pipe closes when the gateway exits or the connection is lost.
        keep = sys.stdin.buffer.readline(8) == b"keep\n"
        os.kill(os.getpid(), signal.SIGTERM)

    with tempfile.TemporaryDirectory(prefix="zato-music-", dir="/dev/shm") as session:
        tls = Path(session)
        for name in ("cert", "key", "token"):
            (tls / name).write_text(settings[name])
        with application(state, root / "runner", settings["wav_ttl"]) as handler:
            threading.Thread(target=watch, daemon=True).start()
            sys.stdout.buffer.write(b"+")
            sys.stdout.buffer.flush()
            serve(handler, 58244 if test else 58243, tls / "cert", tls / "key", tls / "token")
    if test and not keep:
        shutil.rmtree(state)


if __name__ == "__main__":
    main()
