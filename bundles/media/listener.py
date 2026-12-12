"""Authenticated loopback HTTPS shared by the standalone media applications."""
import hmac
from http.server import ThreadingHTTPServer
from pathlib import Path
import signal
import ssl
import threading


def serve(handler, port, cert, key, token):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    secret = Path(token).read_bytes().strip()
    if not secret:
        raise ValueError("empty app token")

    class Authenticated(handler):
        def log_message(self, *args):
            pass

        def parse_request(self):
            if not super().parse_request():
                return False
            self.close_connection = True
            values = self.headers.get_all("Authorization", [])
            if len(values) != 1 or not hmac.compare_digest(
                    values[0].encode(), b"Bearer " + secret):
                self.send_error(401)
                return False
            return True

    class Listener(ThreadingHTTPServer):
        # A stalled handshake must not block other requests or shutdown.
        slots = threading.BoundedSemaphore(12)

        def process_request(self, sock, address):
            if not self.slots.acquire(False):
                self.shutdown_request(sock)
                return
            super().process_request(sock, address)

        def process_request_thread(self, sock, address):
            try:
                sock.settimeout(10)
                with context.wrap_socket(sock, server_side=True) as secure:
                    self.finish_request(secure, address)
            except OSError:
                pass
            finally:
                self.slots.release()

    with Listener(("127.0.0.1", port), Authenticated) as server:
        stopping = threading.Event()
        for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(sig, lambda *_: stopping.set())
        server.timeout = 0.25
        while not stopping.is_set():
            server.handle_request()
