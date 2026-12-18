"""Client directory, explicit key ownership, suspension and restart."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time

from activation import serve
from core import ADMIN, KEYS, POLICY, call, request, chat, ROUTE, wait_until
from mock_chat import App, BIN, bundle
from job_fixture import Adapter, MODEL, OP, adapter, music
from jobs import submit, wire


class Mixed(Adapter):
    def do_POST(self):
        if self.path == '/engine/chat':
            App.do_POST(self)
        else:
            super().do_POST()


SEARCH = ADMIN + '/tenants/search'
ACCESS = ADMIN + '/tenants/access'


def test(root, a, b):
    bundle(root, {'a': a, 'b': b}, extra=music)
    db = root / 'control.db'
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    op = json.loads(subprocess.check_output([BIN, 'bootstrap', db], env=env))['secret']
    policy = dict(POLICY, operations=['llm.chat', OP], models=POLICY['models'] + [MODEL])
    grant = dict(tenant_id='alice', policy=policy, expires_at=None, new_tenant=True)
    pause = dict(tenant='alice', enabled=False, reason='maintenance')
    with serve(root, db, env) as (admin, data):
        first = call(admin, KEYS, op, grant)
        call(admin, KEYS, op, grant, 412)
        call(admin, KEYS, op, dict(grant, tenant_id='bob', new_tenant=False), 412)
        bob = call(admin, KEYS, op, dict(grant, tenant_id='bob'))
        for _ in range(149):
            second = call(admin, KEYS, op, dict(grant, new_tenant=False))
        page = dict(search='alice', offset=125)
        call(admin, SEARCH, first['secret'], page, 401)
        result = call(admin, SEARCH, op, page)
        assert not result['more'] and result['items'][-1]['id'] == first['key_id']
        assert len(result['items']) == 25 and first['secret'] not in json.dumps(result)
        assert call(admin, SEARCH, op, dict(search=first['key_id'], offset=0))['items'] == result['items'][-1:]
        wait_until(lambda: all(n['state']=='ready' for n in call(admin, ADMIN+'/deployments', op)))
        job = submit(data, first['secret'], 'shared-owner')
        for key in (first, second):
            assert wire(data, job['status_url'], key['secret'])['id'] == job['id']
        wire(data, job['status_url'], bob['secret'], 404)
        expires = int(time.time()) + 2
        short = call(admin, KEYS, op, dict(grant, new_tenant=False, expires_at=expires))
        call(data, '/v1/models', short['secret'])
        conn, stream = request(data, ROUTE, first['secret'], chat('pause', stream=True))
        assert stream.status == 200 and b'data:' in stream.readline()
        call(admin, ACCESS, op, dict(pause, reason=' '), 400)
        call(admin, ACCESS, op, pause)
        for key in [first, second]:
            call(data, '/v1/models', key['secret'], status=401)
        call(data, '/v1/models', bob['secret'])
        a.release.set()
        b.release.set()
        assert b'[DONE]' in stream.read()
        conn.close()
    with serve(root, db, env) as (admin, data):
        call(data, '/v1/models', first['secret'], status=401)
        call(admin, KEYS+'/'+first['key_id']+'/revoke', op, dict(reason='rotation'))
        wait_until(lambda: time.time() >= expires)
        call(admin, ACCESS, op, dict(pause, enabled=True))
        call(data, '/v1/models', short['secret'], status=401)
        call(data, '/v1/models', first['secret'], status=401)
        call(data, '/v1/models', second['secret'])


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp, adapter(handler=Mixed) as a, adapter(handler=Mixed) as b:
        test(Path(temp), a, b)
    print('PASS 150 keys, search, ownership, pause, open SSE, restart, resume and revocation')
