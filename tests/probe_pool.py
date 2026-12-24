"""Bound concurrent health checks and reuse pooled HTTP/1.1 connections."""
from contextlib import ExitStack
from pathlib import Path
import tempfile
import threading
import time

from core import gateway
from mock_chat import App, backend


class Probes(App):
    protocol_version = "HTTP/1.1"
    lock = threading.Lock()
    active = peak = 0

    def do_GET(self):
        if self.path != "/health":
            # Telemetry discovery shares the same pool. Keep its negative
            # responses reusable too, as send_error forces Connection: close.
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        with Probes.lock:
            self.server.probes.append(self.client_address)
            Probes.active += 1
            Probes.peak = max(Probes.active, Probes.peak)
        try:
            # Give every initial monitor a chance to dispatch concurrently.
            time.sleep(.25)
            self.send_response(200)
            self.send_header("Content-Length", str(32 * 1024))
            self.end_headers()
            self.wfile.write(b"x" * 32768)
        finally:
            with Probes.lock:
                Probes.active -= 1


if __name__ == "__main__":
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        apps = {f"node{i}": stack.enter_context(backend(handler=Probes)) for i in range(12)}
        stack.enter_context(gateway(root, apps))
        deadline = time.monotonic() + 15
        while True:
            with Probes.lock:
                if Probes.active == 0 and all(len(a.probes) >= 2 for a in apps.values()):
                    break
            assert time.monotonic() < deadline
            time.sleep(.05)
        for app in apps.values():
            assert app.probes[0] == app.probes[1], app.probes
        assert 1 <= Probes.peak <= 8, Probes.peak
        print("PASS 12 nodes, repeated probes reused connections, peak concurrency", Probes.peak)
