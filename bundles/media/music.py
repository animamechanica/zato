"""Private MusicGen job owner. One runner, two waiting jobs, one durable store."""
import argparse
from contextlib import ExitStack, contextmanager
import fcntl
import hashlib
from http.server import BaseHTTPRequestHandler
import io
import json
import os
from pathlib import Path
import re
import resource
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import wave

MAX_WAV = 4 << 20
MAX_AUDIO = 128 << 20
MAX_JOBS = 8192
MAX_RSS_KIB = 8 << 20
TIMEOUT = 600
PUBLIC = r"job_[a-f0-9]{32}"
CREATE = "/api/v1/music/generations"
JOBS = "/api/v1/jobs/"


def execute(runner, parent):
    # Apply limits in the child, never in the threaded HTTP process.
    resource.setrlimit(resource.RLIMIT_FSIZE, (MAX_WAV, MAX_WAV))
    if sys.platform == "linux":
        import ctypes
        # PR_SET_PDEATHSIG. Also cover a parent exit before prctl.
        if ctypes.CDLL(None).prctl(1, signal.SIGKILL, 0, 0, 0) or os.getppid() != parent:
            raise SystemExit(1)
    os.execv(runner, [runner])


def stop(proc):
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    proc.wait()


def audio(proc, output, duration):
    deadline = time.monotonic() + TIMEOUT
    while True:
        try:
            if proc.wait(timeout=0.5):
                raise ValueError
            break
        except subprocess.TimeoutExpired:
            if time.monotonic() >= deadline:
                raise TimeoutError
            # The runner also monitors itself on systems without /proc.
            if sys.platform == "linux":
                try:
                    pages = Path(f"/proc/{proc.pid}/statm").read_text().split()[1]
                except (OSError, IndexError):
                    if proc.poll() is not None:
                        continue
                    raise
                if int(pages) * os.sysconf("SC_PAGE_SIZE") > MAX_RSS_KIB * 1024:
                    raise MemoryError
    output.seek(0)
    data = output.read(MAX_WAV + 1)
    with wave.open(io.BytesIO(data)) as wav:
        frames = wav.getnframes()
        if (len(data) > MAX_WAV or wav.getparams()[:3] != (1, 2, 32000)
                or abs(frames / 32000 - duration) > 0.15
                or len(wav.readframes(frames)) != 2 * frames):
            raise ValueError
    return data


class Jobs:
    def __init__(self, db, runner, wav_ttl=0):
        if not 0 <= wav_ttl <= 10 * 365 * 86400:
            raise ValueError("invalid WAV lifetime")
        self.wav_ttl = wav_ttl
        self.db = db
        self.runner = runner
        self.cv = threading.Condition()
        self.warned = False
        self.closing = False
        self.active = None
        db.execute("PRAGMA secure_delete=ON")
        db.execute("""CREATE TABLE IF NOT EXISTS jobs (
            id TEXT PRIMARY KEY, public TEXT UNIQUE, digest BLOB,
            status TEXT, request BLOB, wav BLOB)""")
        # Never backdate a new retention policy onto an existing result.
        if "expires" not in {r[1] for r in db.execute("PRAGMA table_info(jobs)")}:
            db.execute("ALTER TABLE jobs ADD COLUMN expires INTEGER")
        db.execute("""CREATE INDEX IF NOT EXISTS jobs_expiry ON jobs(expires)
                     WHERE wav IS NOT NULL AND expires IS NOT NULL""")
        # A previous process may have started work. Never start it again.
        db.execute("UPDATE jobs SET status='failed',request=NULL WHERE status='running'")
        self.worker = threading.Thread(target=self.work)
        self.worker.start()

    def expire(self):
        # Called under cv. Preserve ID, digest and terminal status forever.
        self.db.execute("""UPDATE jobs SET wav=NULL WHERE status='succeeded'
                           AND wav IS NOT NULL AND expires<=?""", (int(time.time()),))

    def capacity(self):
        with self.cv:
            self.expire()
            count, busy, used = self.db.execute("""
                SELECT count(*),sum(status IN ('running','queued')),sum(length(wav))
                FROM jobs""").fetchone()
            reserved = (busy or 0) * MAX_WAV
            free = max(0, MAX_AUDIO - (used or 0) - reserved)
            remaining = max(0, MAX_JOBS - count)
            warning = free < 2 * MAX_WAV or remaining <= MAX_JOBS // 10
            if warning and not self.warned:
                print(f"music quota low: {free} WAV bytes, {remaining} receipts left",
                      file=sys.stderr, flush=True)
            self.warned = warning
            return dict(free_bytes=free, reserved_bytes=reserved,
                        remaining_receipts=remaining, wav_ttl_seconds=self.wav_ttl,
                        warning=warning)

    def submit(self, public, body):
        digest = hashlib.sha256(public.encode() + body).digest()
        with self.cv:
            row = self.db.execute("SELECT id,status,digest FROM jobs WHERE public=?",
                                  (public,)).fetchone()
            if row:
                if row[2] != digest:
                    return 409, {}
                _, result = self.follow(public, JOBS + row[0], "GET")
                return 202, result
            capacity = self.capacity()
            if capacity["remaining_receipts"] == 0:
                return 503, dict(error="receipt_limit")
            if self.closing or not self.worker.is_alive():
                return 503, {}
            # ZATO has already reserved this ID. A terminal receipt for overload
            # lets it reconcile a lost response without submitting a duplicate.
            accept = (capacity["reserved_bytes"] < 3 * MAX_WAV
                      and capacity["free_bytes"] >= MAX_WAV)
            status = "queued" if accept else "failed"
            job = uuid.uuid4().hex
            self.db.execute("""INSERT INTO jobs(id,public,digest,status,request)
                            VALUES (?,?,?,?,?)""",
                            (job, public, digest, status, body if accept else None))
            self.capacity()
            self.cv.notify()
            return 202, dict(id=job, status=status)

    def follow(self, public, path, method):
        with self.cv:
            # All transitions and owner checks share a lock. No ID is reused.
            self.expire()
            row = self.db.execute("""SELECT id,status,expires,wav IS NULL
                                   FROM jobs WHERE public=?""", (public,)).fetchone()
            if not row:
                return 404, {}
            job, status, expires, missing = row
            base = JOBS + job
            if method == "POST" and path == base + "/cancel":
                if status in ("queued", "running"):
                    if status == "running":
                        stop(self.active)
                    status = "cancelled"
                    self.db.execute("UPDATE jobs SET status=?,request=NULL WHERE id=?",
                                    (status, job))
            elif method == "GET" and path == base + "/result":
                if status != "succeeded":
                    return 409, {}
                if missing and expires is not None:
                    return 410, dict(error="result_expired")
                return 200, self.db.execute("SELECT wav FROM jobs WHERE id=?", (job,)).fetchone()[0]
            elif method != "GET" or path not in (base, JOBS + "by-key/" + public):
                return 404, {}
            result = dict(id=job, status=status)
            if status == "succeeded" and expires is not None:
                result.update(result_expires_at=expires, result_expired=bool(missing))
            return 200, result

    def start(self, files, body):
        tmp = files.enter_context(tempfile.TemporaryDirectory())
        output = files.enter_context(tempfile.TemporaryFile(dir=tmp))
        with tempfile.TemporaryFile(dir=tmp) as src:
            src.write(body)
            src.seek(0)
            self.active = subprocess.Popen(
                [sys.executable, "-IB", Path(__file__).resolve(), "execute", self.runner,
                 str(os.getpid())],
                stdin=src, stdout=output, stderr=subprocess.DEVNULL, start_new_session=True,
                cwd=tmp, env=dict(PATH=os.defpath, HOME=tmp, TMPDIR=tmp))
        return output

    def work(self):
        while True:
            with ExitStack() as files:
                with self.cv:
                    if self.closing:
                        return
                    self.expire()
                    row = self.db.execute("""SELECT id,request FROM jobs
                        WHERE status='queued' ORDER BY rowid LIMIT 1""").fetchone()
                    if not row:
                        self.cv.wait(timeout=60)
                        continue
                    job, body = row
                    self.db.execute("""UPDATE jobs SET status='running',request=NULL
                        WHERE id=?""", (job,))
                    try:
                        duration = json.loads(body)["duration"]
                        output = self.start(files, body)
                    except OSError:
                        self.db.execute("UPDATE jobs SET status='failed' WHERE id=?", (job,))
                        continue
                    finally:
                        del body, row
                try:
                    result = audio(self.active, output, duration)
                except Exception:
                    result = None
                with self.cv:
                    stop(self.active)
                    self.active = None
                    expires = int(time.time()) + 1 + self.wav_ttl if result and self.wav_ttl else None
                    self.db.execute("""UPDATE jobs SET status=?,wav=?,expires=?
                        WHERE id=? AND status='running'""",
                                    ("succeeded" if result else "failed", result, expires, job))

    def close(self):
        with self.cv:
            self.closing = True
            if self.active:
                stop(self.active)
            self.cv.notify()
        self.worker.join()


class Handler(BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *args):
        pass

    def submit(self):
        if self.headers.get("Transfer-Encoding") or self.headers.get("Content-Encoding"):
            return 400, {}
        n = int(self.headers.get("Content-Length", "0"))
        if not 0 < n <= 16384:
            return 413, {}
        raw = self.rfile.read(n)
        keys = self.headers.get_all("Idempotency-Key", [])
        if (len(keys) != 1 or not re.fullmatch(PUBLIC, keys[0])
                or self.headers.get_content_type() != "application/json"):
            return 400, {}
        data = json.loads(raw)
        if (len(raw) != n or not isinstance(data, dict)
                or set(data) != {"prompt", "duration", "model"}
                or data.pop("model") != "musicgen-small"
                or not isinstance(data["prompt"], str) or not data["prompt"].strip()
                or type(data["duration"]) not in (float, int) or not 1 <= data["duration"] <= 15):
            return 400, {}
        return self.jobs.submit(keys[0], json.dumps(data, sort_keys=True).encode())

    def handle_api(self):
        if self.path == "/healthz" and self.command == "GET":
            return (200 if self.jobs.worker.is_alive() and not self.jobs.closing
                    else 503), self.jobs.capacity()
        if self.path == CREATE and self.command == "POST":
            return self.submit()
        keys = self.headers.get_all("X-Zato-Job-Id", [])
        if len(keys) != 1 or not re.fullmatch(PUBLIC, keys[0]):
            return 404, {}
        return self.jobs.follow(keys[0], self.path, self.command)

    def do_GET(self):
        try:
            code, result = self.handle_api()
        except (ValueError, RecursionError):
            code, result = 400, {}
        except (sqlite3.Error, OSError):
            code, result = 503, {}
        binary = isinstance(result, bytes)
        body = result if binary else json.dumps(result).encode()
        self.send_response(code)
        self.send_header("Content-Type", "audio/wav" if binary else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET


@contextmanager
def application(state, runner, wav_ttl=0):
    state = Path(state)
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (state.is_symlink() or state.stat().st_mode & 0o077
            or not Path(runner).is_file() or not os.access(runner, os.X_OK)):
        raise ValueError("private state directory and executable runner required")
    with (state / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        db = sqlite3.connect(state / "jobs.db", isolation_level=None, check_same_thread=False)
        try:
            class Bound(Handler):
                jobs = Jobs(db, str(Path(runner).resolve()), wav_ttl)
            try:
                yield Bound
            finally:
                Bound.jobs.close()
        finally:
            db.close()


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "execute":
        execute(sys.argv[2], int(sys.argv[3]))
    from listener import serve
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("state", "runner", "cert", "key", "token"):
        parser.add_argument("--" + arg, required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--wav-ttl-seconds", type=int, default=0,
                        help="Retention for new results only. Zero keeps WAV files indefinitely.")
    args = parser.parse_args()
    with application(args.state, args.runner, args.wav_ttl_seconds) as handler:
        serve(handler, args.port, args.cert, args.key, args.token)
