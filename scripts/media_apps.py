"""Launch isolated image and music applications with pinned HTTPS on loopback and SSH."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import secrets
import select
import shlex
import signal
import ssl
import subprocess
import sys
import tempfile
import time
from urllib.request import build_opener, HTTPSHandler, ProxyHandler, Request

ROOT = Path(__file__).resolve().parents[1]
APPS = ROOT / "bundles/media"
HOME = ROOT / "local-state/media"
PORTS = {"images": 58242, "music": 58243}


def music_tunnel(tmp, token, test):
    host = os.environ.get("ZATO_MUSIC_HOST", "")
    directory = os.environ.get("ZATO_MUSIC_HOME", "")
    if not host or host.startswith("-") or not Path(directory).is_absolute():
        raise RuntimeError("Set ZATO_MUSIC_HOST and absolute ZATO_MUSIC_HOME")
    code = Path(__file__).with_name("music_session.py").read_bytes()
    ttl = int(os.environ.get("ZATO_MUSIC_WAV_TTL_SECONDS", "0"))
    if not 0 <= ttl <= 10 * 365 * 86400:
        raise ValueError("invalid ZATO_MUSIC_WAV_TTL_SECONDS")
    settings = dict(directory=directory, test=test, wav_ttl=ttl, token=token.read_text().strip(),
                    key=(tmp / "app.key").read_text(), cert=(tmp / "app.pem").read_text(),
                    hashes={name: hashlib.sha256((APPS / name).read_bytes()).hexdigest()
                            for name in ("listener.py", "music.py", "generate.py",
                                         "weights.sha256", "requirements.txt")})
    command = (f"cd {shlex.quote(directory)} && exec env -i PATH=/usr/bin:/bin "
               "nice -n 10 python3 -B -c 'import sys; "
               f"exec(compile(sys.stdin.buffer.read({len(code)}), \"music_session.py\", \"exec\"))'")
    port = 58244 if test else 58243
    ssh = ["ssh", "-o", "BatchMode=yes", "-F", "none", "-o", "ExitOnForwardFailure=yes",
           "-o", "ConnectTimeout=8", "-o", "ServerAliveInterval=15",
           "-o", "ServerAliveCountMax=2", "-o", "ControlPath=none", "-T",
           "-L", f"127.0.0.1:{PORTS['music']}:127.0.0.1:{port}", host, command]
    env = {k: os.environ[k] for k in ("PATH", "HOME", "SSH_AUTH_SOCK") if k in os.environ}
    proc = subprocess.Popen(ssh, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)
    try:
        proc.stdin.write(code + json.dumps(settings).encode() + b"\n")
        proc.stdin.flush()
        if not select.select([proc.stdout], [], [], 10)[0] or proc.stdout.read(1) != b"+":
            raise RuntimeError("Remote music session unavailable")
    except (OSError, RuntimeError):
        stop(proc)
        raise
    finally:
        proc.stdout.close()
    return proc


def certificate(directory, name):
    def openssl(*cmd):
        subprocess.run(["openssl", *cmd], check=True, cwd=directory,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    # A separate CA for each local target. Nothing is installed system-wide.
    directory.mkdir(mode=0o700)
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
            "-nodes", "-x509", "-keyout", "ca.key", "-out", "ca.pem", "-days", "365",
            "-subj", "/CN=ZATO local root", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", "subjectKeyIdentifier=hash")
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
            "-nodes", "-keyout", "app.key", "-out", "app.csr", "-subj", "/CN=" + name)
    (directory / "ext").write_text(f"subjectAltName=DNS:{name},IP:127.0.0.1\n"
                                   "basicConstraints=critical,CA:FALSE\n"
                                   "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid,issuer\n")
    openssl("x509", "-req", "-in", "app.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-out", "app.pem", "-extfile", "ext", "-days", "365")
    (directory / "ca.key").unlink()


def stop(proc, *, preserve=False):
    if proc.stdin:
        try:
            if preserve:
                proc.stdin.write(b"keep\n")
            proc.stdin.close()
        except BrokenPipeError:
            pass
    elif proc.poll() is None:
        proc.terminate()
    if proc.poll() is None:
        try:
            proc.wait(timeout=6)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


class Applications:
    def __init__(self, tmp, state, services, test, enabled):
        if not enabled or not set(enabled) <= PORTS.keys() or len(set(enabled)) != len(enabled):
            raise ValueError("Select music, images or both in ZATO_MEDIA_APPS")
        if "images" in enabled and (not services or services.get("external_provider") != "neuraldeep"):
            raise ValueError("Images require the NeuralDeep services profile")
        self.enabled = tuple(enabled)
        self.retry = {}
        self.pins, self.running = [], {}
        state.mkdir(mode=0o700, exist_ok=True, parents=True)
        if state.is_symlink() or state.stat().st_mode & 0o077:
            raise ValueError("media state must be private")
        self.test = secrets.token_hex(16) if test else ""
        for app in self.enabled:
            port = PORTS[app]
            dest = tmp / app
            host = f"{app}.zato.invalid"
            certificate(dest, host)
            # Job ownership includes the credential. Reuse across restarts.
            token = state / ("zato-" + app)
            if not token.exists():
                with os.fdopen(os.open(token, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as f:
                    f.write(secrets.token_hex(32))
            if token.is_symlink() or token.stat().st_mode & 0o077:
                raise ValueError("media credential must be private")
            pin = dict(deployment=app, origin=f"https://{host}:{port}", ip="127.0.0.1",
                       ca_file=str(dest / "ca.pem"), bearer_file=str(token))
            if app == "images":
                pin.update(external_provider="neuraldeep")
                self.images = [sys.executable, "-B", APPS / "images.py", "--port", str(port),
                               "--cert", dest / "app.pem", "--key", dest / "app.key",
                               "--token", token, "--provider-token", services["bearer_file"],
                               "--tunnel-port", str(services["tunnel_port"])]
            self.pins.append(pin)

    def supervise(self):
        for name in self.enabled:
            if self.retry.get(name, 0) > time.monotonic():
                continue
            proc = self.running.get(name)
            if proc and proc.poll() is None:
                continue
            if proc:
                stop(self.running.pop(name))
            try:
                self.start(name, probe=False)
            except (OSError, RuntimeError):
                self.retry[name] = time.monotonic() + 10
                print(f"{name} unavailable", file=sys.stderr)

    def start(self, app, *, probe=True):
        pin = next(p for p in self.pins if p["deployment"] == app)
        if app == "music":
            proc = music_tunnel(Path(pin["ca_file"]).parent, Path(pin["bearer_file"]), self.test)
        else:
            proc = subprocess.Popen(self.images, env={"PATH": os.defpath},
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        self.running[app] = proc
        self.retry[app] = time.monotonic() + 10
        if not probe:
            return
        ctx = ssl.create_default_context(cafile=pin["ca_file"])
        opener = build_opener(ProxyHandler({}), HTTPSHandler(context=ctx))
        token = Path(pin["bearer_file"]).read_text().strip()
        req = Request(f"https://127.0.0.1:{PORTS[app]}/healthz",
                      headers={"Authorization": "Bearer " + token})
        for _ in range(120):
            if proc.poll() is not None:
                break
            try:
                with opener.open(req, timeout=1) as r:
                    if r.status == 200:
                        return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError(f"{app} unavailable")


@contextmanager
def applications(state, services, *, test=True, enabled=tuple(PORTS)):
    with tempfile.TemporaryDirectory(prefix="zato-media-", dir="/tmp") as tmp:
        apps = Applications(Path(tmp).resolve(), state, services, test, enabled)
        try:
            if test:
                for app in enabled:
                    apps.start(app)
            yield apps
        finally:
            for proc in apps.running.values():
                stop(proc)


def main():
    os.umask(0o077)
    pins = json.loads(Path(os.environ["ZATO_ORIGINS"]).read_text())
    services = next((p for p in pins if p["deployment"] == "services"), None)
    enabled = os.environ.get("ZATO_MEDIA_APPS", "images,music").split(",")
    stopping = False

    def halt(*_):
        nonlocal stopping
        stopping = True

    for sig in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        signal.signal(sig, halt)
    with applications(HOME / "state", services, test=False, enabled=enabled) as apps:
        path = Path(apps.pins[0]["ca_file"]).parent.parent / "origins.json"
        path.write_text(json.dumps(pins + apps.pins))
        if stopping:
            return 0
        gateway = subprocess.Popen(sys.argv[1:], env=dict(os.environ, ZATO_ORIGINS=str(path)))
        try:
            # Start the gateway first. The gateway probes pinned apps independently.
            while not stopping and gateway.poll() is None:
                apps.supervise()
                try:
                    return gateway.wait(timeout=0.25)
                except subprocess.TimeoutExpired:
                    pass
            return gateway.poll()
        finally:
            stop(gateway)


if __name__ == "__main__":
    sys.exit(main())
