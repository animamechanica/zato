"""Loopback music adapter. Its in-memory state outlives the gateway under test."""
from contextlib import contextmanager
import io
import json
import threading
import wave

from media import add
from mock_chat import App, backend

CREATE = "/api/v1/music/generations"
JOBS = "/api/v1/jobs/"
MODEL = "demo/music@r1"
OP = "music.generate"
SUBMIT = "/engine/music"
PRIVATE = "internal-adapter-marker"


def music(registry, routes, bindings):
    # Spare capacity lets an erroneous second submit reach either adapter.
    registry["capacity_groups"]["shared"] = 8
    add(registry, routes, bindings, "music", OP, "zato.music-job.v1", CREATE,
        "json", "native-job", ["prompt", "duration", "lyrics"], ["durable_jobs"])
    registry["aliases"]["music/default"] = MODEL


def wav():
    buf = io.BytesIO()
    with wave.open(buf, "wb") as stream:
        stream.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
        stream.writeframes(bytes(range(256)) * 16)
    return buf.getvalue()


RESULT = wav()


class Adapter(App):
    def reply(self, status, value):
        audio = isinstance(value, bytes)
        body = value if audio else json.dumps(value).encode()
        try:
            self.send_response(status)
            self.send_header("Content-Type", "audio/wav" if audio else "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Location", self.private_url())
            self.send_header("Set-Cookie", PRIVATE)
            self.send_header("X-Internal", PRIVATE)
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            # The timeout and process-death cases deliberately abandon this socket.
            pass

    def private_url(self):
        return f"http://127.0.0.1:{self.server.server_port}/{PRIVATE}"

    def describe(self, job):
        return dict(job, model="music-internal", status_url=self.private_url(),
                    result_url=self.private_url(), private=PRIVATE)

    def do_GET(self):
        if self.path in ("/health", "/metrics", "/v1/status"):
            return super().do_GET()
        self.resource()

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path != SUBMIT:
            return self.resource()
        app = self.server
        key = self.headers.get("Idempotency-Key")
        # Count wire calls separately from deduplicated native jobs.
        with app.lock:
            app.calls.append(("POST", self.path))
            app.submits.append((key, json.loads(raw), self.headers))
            job = app.jobs.setdefault(key, dict(id=f"native_{len(app.jobs)}", status="queued"))
            mode = app.mode
        app.received.set()
        if mode == "hold":
            app.release.wait(8)
        if mode == "lost":
            self.close_connection = True
            return
        result = self.describe(job)
        if mode == "bad":
            result.update(status="unexpected")
        if mode == "path":
            result.update(id="../other")
        if mode == "collision":
            result.update(id="native_0")
        self.reply(202, result)

    def resource(self):
        app = self.server
        app.calls.append((self.command, self.path))
        public = self.headers.get("X-Zato-Job-Id")
        if public not in app.jobs:
            return self.reply(404, {"detail": PRIVATE})
        if self.path.startswith(JOBS + "by-key/") and self.command == "GET":
            job = app.jobs[public]
            if app.mode == "missing" or self.path != JOBS + "by-key/" + public:
                return self.reply(404, {"detail": PRIVATE})
            return self.reply(200, self.describe(job))
        for owner, job in app.jobs.items():
            if public != owner:
                continue
            path = JOBS + job["id"]
            if self.path == path and self.command == "GET":
                result = self.describe(job)
                if app.mode == "expired":
                    result.update(result_expires_at=12345, result_expired=True)
                if app.mode == "mismatch":
                    result.update(id="other_native_job")
                return self.reply(200, result)
            if self.path == path + "/cancel" and self.command == "POST":
                if app.mode == "bad_cancel":
                    return self.reply(200, {"private": PRIVATE})
                job.update(status="cancelled")
                return self.reply(202, self.describe(job))
            if self.path == path + "/result" and self.command == "GET":
                if app.mode == "expired":
                    return self.reply(410, {"detail":PRIVATE})
                if app.mode == "redirect":
                    return self.reply(302, {"private": PRIVATE})
                if app.mode == "json":
                    return self.reply(200, {"result_url": self.private_url()})
                return self.reply(200, RESULT)
        self.reply(404, {"detail": PRIVATE})


@contextmanager
def adapter(handler=Adapter, *, port=0):
    with backend(handler=handler, port=port) as app:
        app.lock = threading.Lock()
        app.received = threading.Event()
        app.jobs = {}
        app.submits = []
        app.mode = ""
        yield app
