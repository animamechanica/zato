"""One synchronous image request backed by one NeuralDeep Qwen-Image task."""
import argparse
import base64
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler
import ipaddress
import json
from pathlib import Path
import re
import socket
import ssl
import struct
import threading
import time
import zlib

HOST = "api.neuraldeep.ru"
TLS = ssl.create_default_context()
MAX_JSON = 64 * 1024
MAX_PNG = 12 * 1024 * 1024
TIMEOUT = 105
POLL = 2
SIZES = {"512x512": 512, "1024x1024": 1024}


class Failure(Exception):
    def __init__(self, status=502):
        self.status = status


def remaining(deadline):
    left = deadline - time.monotonic()
    if left <= 0:
        raise TimeoutError
    return left


def interrupt(sock):
    # A per-read timeout alone cannot bound a slow trickle of bytes.
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


def fetch(port, deadline, headers, path, body=None, *, image=False):
    # Explicit socket: no proxy, public DNS, redirect or implicit reconnect.
    with socket.create_connection(("127.0.0.1", port), timeout=remaining(deadline)) as raw:
        raw.settimeout(remaining(deadline))
        with TLS.wrap_socket(raw, server_hostname=HOST) as sock:
            conn = HTTPConnection(HOST)
            conn.auto_open = False
            conn.sock = sock
            timer = threading.Timer(remaining(deadline), interrupt, (sock,))
            timer.start()
            try:
                conn.request("GET" if body is None else "POST", path, body, headers)
                with conn.getresponse() as res:
                    if image and res.status == 202:
                        return None
                    if res.status in (429, 503):
                        raise Failure(res.status)
                    if res.status != 200 and not (body and res.status in (201, 202)):
                        raise Failure
                    allowed = (("image/png", "application/octet-stream") if image
                               else ("application/json",))
                    if res.headers.get_content_type() not in allowed or "Content-Encoding" in res.headers:
                        raise Failure
                    limit = MAX_PNG if image else MAX_JSON
                    data = res.read(limit + 1)
                    remaining(deadline)
                    if len(data) > limit or res.length:
                        raise Failure
                    return data if image else json.loads(data)
            finally:
                timer.cancel()
                conn.close()


def check_png(data, size):
    if (not data.startswith(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" + struct.pack(">II", size, size))
            or not data.endswith(b"\0\0\0\0IEND\xaeB\x60\x82")):
        raise Failure
    view = memoryview(data)
    offset, pixels = 8, False
    while offset + 12 <= len(data):
        length, tag = struct.unpack_from(">I4s", view, offset)
        end = offset + 8 + length
        if (end + 4 > len(data) or (tag == b"IHDR" and offset != 8)
                or zlib.crc32(view[offset + 4:end]) != struct.unpack_from(">I", view, end)[0]):
            raise Failure
        offset = end + 4
        if tag == b"IEND":
            if pixels and not length and offset == len(data):
                return
            break
        pixels |= tag == b"IDAT" and length > 0
    raise Failure


def generate(port, deadline, headers, prompt, size):
    # Only the subscription model. A model override could select a paid route.
    options = dict(width=size, height=size, num_images=1)
    payload = json.dumps(dict(prompt=prompt, options=options)).encode()
    job = fetch(port, deadline, headers, "/v1/images/generate", payload)
    uid = job["task_uid"]
    if not isinstance(uid, str) or not re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", uid):
        raise Failure
    path = "/v1/images/tasks/" + uid
    while True:
        status = fetch(port, deadline, headers, path)
        if status.get("task_uid", uid) != uid:
            raise Failure
        if status["status"] == "finished":
            png = fetch(port, deadline, headers, path + "/result", image=True)
            if png is not None:
                check_png(png, size)
                return dict(created=int(time.time()), data=[
                    dict(b64_json=base64.b64encode(png).decode("ascii"))])
        elif status["status"] not in ("queued", "processing"):
            raise Failure
        time.sleep(min(POLL, remaining(deadline)))


class Handler(BaseHTTPRequestHandler):
    timeout = 10
    slot = threading.BoundedSemaphore(1)
    tunnel_port: int
    provider_token: Path

    def log_message(self, *args):
        pass

    def answer(self, status, result=None):
        raw = json.dumps(result or {}).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def credential(self):
        token = self.provider_token.read_text().strip()
        if not 1 <= len(token) <= 4096 or not all("!" <= c <= "~" for c in token):
            raise Failure(503)
        return "Bearer " + token

    def do_GET(self):
        if self.path != "/healthz":
            return self.answer(404)
        try:
            self.credential()
        except (OSError, ValueError, Failure):
            return self.answer(503)
        self.answer(200, {"ok": True})

    def request_data(self, deadline):
        if self.headers.get_content_type() != "application/json" or "Content-Encoding" in self.headers:
            raise Failure(415)
        if "Transfer-Encoding" in self.headers or len(self.headers.get_all("Content-Length", [])) != 1:
            raise Failure(400)
        try:
            n = int(self.headers["Content-Length"])
            if not 0 < n <= MAX_JSON:
                raise Failure(413)
            raw = bytearray()
            while len(raw) < n:
                self.connection.settimeout(min(self.timeout, remaining(deadline)))
                chunk = self.rfile.read1(n - len(raw))
                if not chunk:
                    raise Failure(400)
                raw.extend(chunk)
            data = json.loads(raw)
            allowed = {"prompt", "model", "n", "size", "response_format"}
            if (not isinstance(data, dict) or data.keys() - allowed
                    or data["model"] != "image-generate"
                    or data.get("response_format", "b64_json") != "b64_json"
                    or type(data.get("n", 1)) is not int or data.get("n", 1) != 1
                    or not isinstance(data["prompt"], str) or not data["prompt"].strip()
                    or len(data["prompt"]) > 4000):
                raise Failure(400)
            return data["prompt"], SIZES[data.get("size", "1024x1024")]
        except (KeyError, TypeError, RecursionError, ValueError):
            raise Failure(400) from None

    def do_POST(self):
        if self.path != "/v1/images/generations":
            return self.answer(404)
        if not self.slot.acquire(blocking=False):
            return self.answer(429)
        deadline = time.monotonic() + TIMEOUT
        try:
            prompt, size = self.request_data(deadline)
            headers = {"Authorization": self.credential(), "Content-Type": "application/json"}
            if client := self.headers.get("X-Forwarded-For"):
                headers["X-Forwarded-For"] = str(ipaddress.ip_address(client))
            result = generate(self.tunnel_port, deadline, headers, prompt, size)
            self.connection.settimeout(min(self.timeout, remaining(deadline)))
        except Failure as e:
            self.answer(e.status)
        except TimeoutError:
            self.answer(504)
        except Exception:
            self.answer(504 if time.monotonic() >= deadline else 502)
        else:
            self.answer(200, result)
        finally:
            self.slot.release()


if __name__ == "__main__":
    from listener import serve

    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("port", "tunnel-port"):
        parser.add_argument("--" + arg, type=int, required=True)
    for arg in ("cert", "key", "token", "provider-token"):
        parser.add_argument("--" + arg, required=True)
    args = parser.parse_args()
    if not 1 <= args.tunnel_port <= 65535:
        parser.error("invalid tunnel port")
    Handler.tunnel_port = args.tunnel_port
    Handler.provider_token = Path(args.provider_token)
    serve(Handler, args.port, args.cert, args.key, args.token)
