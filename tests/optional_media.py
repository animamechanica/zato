"""Private Chat stays up when the independently pinned music app is offline."""
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from unittest.mock import patch

from activation import serve
from core import ADMIN, ROUTE, backend, call, chat, issue
from job_fixture import Adapter, music, OP
from jobs import grant, submit
from mock_chat import BIN, ROOT, bundle
sys.path.insert(0, str(ROOT/'scripts'))
import media_apps


def wait(test, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if test():
            return
        time.sleep(0.1)
    raise AssertionError("media app condition not reached")


def test(root, chat_app, app):
    with patch.dict(media_apps.PORTS, music=app.server_port), media_apps.applications(
            root/'state', None, enabled=['music'], test=False) as apps:
        assert len(apps.pins) == 1
        pin, = apps.pins
        with patch.object(media_apps,'music_tunnel',side_effect=RuntimeError('offline')) as start:
            apps.supervise()
            apps.supervise()
            assert start.call_count == 1 and not apps.running

        def configure(r):
            a, b = r['deployments']
            a['offerings'] = [o for o in a['offerings'] if o['operation']!='music.generate']
            b['offerings'] = [o for o in b['offerings'] if o['operation']==OP]
            b.update(id='music', base_url=pin['origin'],
                     auth={'mode':'file','ref':'file:/run/secrets/zato-music'})

        bundle(root, {'a':chat_app,'b':app}, configure, extra=music)
        pins = root/'pins'
        pins.write_text(json.dumps(apps.pins))
        db = root/'db'
        env = dict(os.environ,ZATO_MASTER_KEY=secrets.token_hex(32),ZATO_ORIGINS=str(pins))
        op = json.loads(subprocess.check_output([BIN,'bootstrap',db],env=env))['secret']
        with serve(root, db, env) as (admin, data):
            def states():
                return [d['state'] for d in call(admin,ADMIN+'/deployments',op)]
            wait(lambda:states()==['ready','unavailable'])
            key = issue(admin,op,providers=['a'])['secret']
            call(data,ROUTE,key,chat())
            assert len(chat_app.calls)==1
            music_key = grant(admin,op,providers=['b'])['secret']
            submit(data,music_key,'cold',503)
            tls=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            directory=Path(pin['ca_file']).parent
            tls.load_cert_chain(directory/'app.pem',directory/'app.key')
            app.server_activate()
            app.socket=tls.wrap_socket(app.socket,server_side=True)
            app.calls,app.probes,app.submits,app.jobs,app.mode=[],[],[],{},''
            app.lock,app.received=threading.Lock(),threading.Event()
            worker=threading.Thread(target=app.serve_forever,daemon=True)
            worker.start()
            try:
                wait(lambda:states()==['ready','ready'],seconds=12)
                submit(data,music_key,'warm')
                assert len(app.submits)==1
            finally:
                app.shutdown()
                worker.join()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp, backend() as chat_app, ThreadingHTTPServer(
            ('127.0.0.1',0),Adapter,bind_and_activate=False) as app:
        app.server_bind()
        test(Path(temp),chat_app,app)
    print('PASS music-only pins, cold start, chat, retry backoff and recovery')
