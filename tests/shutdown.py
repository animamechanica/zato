"""SIGTERM with real HTTP connections and a disposable SQLite history."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time

from activation import serve, change
from core import ADMIN, CONSOLE, ROUTE, backend, call, chat, issue, request, wait_until
from mock_chat import App, BIN, bundle


class Stream(App):
    def stream(self, *args):
        try:
            super().stream(*args)
        except (BrokenPipeError, ConnectionResetError):
            self.server.cancelled.set()


def test(root, app, finish):
    bundle(root, {'a': app})
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    db = root/'control.db'
    op = json.loads(subprocess.check_output([BIN, 'bootstrap', db], env=env))['secret']
    gateway = subprocess.Popen([BIN, 'serve', root, db, '0', '0'], env=env,
                               stdout=subprocess.PIPE)
    try:
        info = json.loads(gateway.stdout.readline())
        admin, data = info['admin'], info['data']
        wait_until(lambda: call(admin, ADMIN+'/deployments', op)[0]['state']=='ready')
        change(admin, op, 1, ADMIN+'/logging', dict(local=True, otel=False))
        token = issue(admin, op, providers=['a'])['secret']
        c, response = request(data, ROUTE, token, chat('pause', stream=True))
        assert response.status == 200 and b'data:' in response.readline()
        start = time.monotonic()
        gateway.terminate()

        def closed():
            try:
                with socket.create_connection(('127.0.0.1', int(data.split(':')[-1])), timeout=.1):
                    return False
            except (ConnectionRefusedError, ConnectionResetError):
                return True

        wait_until(closed)
        assert gateway.poll() is None
        if finish:
            app.release.set()
            assert b'[DONE]' in response.read()
        assert gateway.wait(timeout=5) == 0
        assert time.monotonic()-start < 5
        c.close()
    finally:
        app.release.set()
        if gateway.poll() is None:
            gateway.kill()
        gateway.communicate(timeout=5)
    with serve(root, db, env) as (admin, data):
        rows = call(admin, CONSOLE, op)['requests']
        assert len(app.calls) == len(rows) == 1
        assert rows[0]['outcome'] == ('ok' if finish else 'incomplete'), rows[0]['outcome']


if __name__ == '__main__':
    for finish in [True, False]:
        with tempfile.TemporaryDirectory() as temp, backend(handler=Stream) as app:
            test(Path(temp), app, finish)
    print('PASS SIGTERM, admission closed, short SSE drained, long SSE interrupted, history restored')
