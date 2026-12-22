"""Disposable TLS loopback fixture for the Linux load test."""

from contextlib import contextmanager
import http.client
import json
import os
import secrets
import socket
import ssl
import subprocess
import time

HOST = "127.0.0.1"


@contextmanager
def ingress(folder, data):
    folder.mkdir(mode=0o700)
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        port = sock.getsockname()[1]
    subprocess.run(
        [
            "openssl",
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-x509",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=zato-private-test",
            "-addext",
            "subjectAltName=IP:" + HOST,
            "-keyout",
            "tls.key",
            "-out",
            "tls.pem",
        ],
        cwd=folder,
        check=True,
        stderr=subprocess.PIPE,
    )
    config = {
        "tls": {
            "stores": {
                "default": {
                    "defaultCertificate": {
                        "certFile": "/fixture/tls.pem",
                        "keyFile": "/fixture/tls.key",
                    }
                }
            }
        },
        "http": {
            "routers": {
                "guest": {
                    "rule": 'PathPrefix("/v1/") || PathPrefix("/api/v1/")',
                    "tls": {},
                    "service": "data",
                    "entryPoints": ["guest"],
                }
            },
            "services": {"data": {"loadBalancer": {"servers": [{"url": data}]}}},
        },
    }
    (folder / "dynamic.yml").write_text(json.dumps(config))
    image = os.environ.get("ZATO_TEST_TRAEFIK", "traefik:v3.6.23")
    name = "zato-guest-" + secrets.token_hex(6)
    proc = subprocess.Popen(
        [
            "docker",
            "run",
            "--rm",
            "--pull=never",
            "--network=host",
            "--name",
            name,
            "--user",
            str(os.getuid()),
            "--cap-drop=ALL",
            "--read-only",
            "-v",
            str(folder) + ":/fixture:ro",
            image,
            "--global.checknewversion=false",
            "--global.sendanonymoususage=false",
            "--entrypoints.guest.address=" + HOST + ":" + str(port),
            "--entrypoints.guest.transport.lifecycle.gracetimeout=1s",
            "--providers.file.watch=false",
            "--providers.file.filename=/fixture/dynamic.yml",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    try:
        # The TCP port opens before Traefik loads the certificate and routes.
        ctx = ssl.create_default_context(cafile=str(folder / "tls.pem"))
        for _ in range(120):
            if proc.poll() is not None:
                raise RuntimeError("test ingress exited before readiness")
            probe = http.client.HTTPSConnection(HOST, port, context=ctx, timeout=1)
            try:
                probe.request("GET", "/v1/models")
                if probe.getresponse().status == 401:
                    break
            except (OSError, http.client.HTTPException):
                pass
            finally:
                probe.close()
            time.sleep(0.1)
        else:
            raise TimeoutError("ingress")
        yield port, (folder / "tls.pem").read_text()
    finally:
        if proc.poll() is None:
            subprocess.run(
                ["docker", "stop", "-t", "4", name], stdout=subprocess.DEVNULL, check=True
            )
        logs = proc.communicate(timeout=10)[0]
        assert b"zk_" not in logs and b"synthetic-marker" not in logs
