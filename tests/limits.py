"""Edit shared capacity and an existing grant against two disposable nodes."""
from http.client import IncompleteRead
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

from activation import CONFIG, change, serve
from core import ADMIN, CONSOLE, KEYS, POLICY, call, chat, request, wait_until
from mock_chat import BIN, ROUTE, backend, bundle

A = ADMIN + '/deployments/a-01/settings'
B = ADMIN + '/deployments/b-01/settings'
GROUPS = ADMIN + '/groups'
NODE = dict(draining=False, name='Demo', timeout_secs=30, max_inflight=10,
            group_limit=10, offer_limits={'a.chat': 10}, reason='add capacity')


def test(root, a, b):
    digest = bundle(root, {'a': a, 'b': b})
    db = root / 'control.db'
    env = dict(os.environ, ZATO_MASTER_KEY=secrets.token_hex(32))
    op = json.loads(subprocess.check_output([BIN, 'bootstrap', db], env=env))['secret']
    with serve(root, db, env) as (admin, data):
        rev = call(admin, CONFIG, op)['revision']
        prev = dict(policy=POLICY, expires_at=None)
        grant = call(admin, KEYS, op, dict(tenant_id='test', **prev))
        key, secret = grant['key_id'], grant['secret']
        edit = KEYS + '/' + key + '/settings'
        expires = int(time.time()) + 600
        new = dict(policy=dict(POLICY, providers=['a'], max_inflight=11, allow_fallbacks=False),
                   expires_at=expires)
        body = dict(previous=prev, settings=new, reason='narrow access')
        change(admin, secret, rev, edit, body, 401)
        change(data, op, rev, edit, body, 404)
        call(admin, edit, op, body, 428)
        for invalid in [dict(tenant_id='second'), dict(reason=' '), dict(previous={}),
                        dict(settings=dict(new, expires_at=1)), dict(settings=dict(policy=POLICY)),
                        dict(settings=dict(new, policy=dict(POLICY, max_inflight=0))),
                        dict(settings=dict(new, policy=dict(POLICY, models=['missing'])))]:
            change(admin, op, rev, edit, dict(body, **invalid), 400)
        for invalid in [dict(group_limit=0), dict(group_limit=65536), dict(group_limit=9),
                        dict(offer_limits={'b.chat': 3}), dict(offer_limits={'a.chat': 0})]:
            change(admin, op, rev, A, dict(NODE, **invalid), 400)
        assert call(admin, CONFIG, op)['digest'] == digest
        capacity = change(admin, op, rev, A, NODE)
        assert capacity['digest'] != digest
        change(admin, op, rev, edit, body, 412)
        rev = capacity['revision']
        group = dict(action='update', id='shared', limit=12, reserve_for='test', reason='shared GPU')
        change(data, op, rev, GROUPS, group, 404)
        change(admin, secret, rev, GROUPS, group, 401)
        call(admin, GROUPS, op, group, 428)
        for invalid in [dict(limit=9), dict(limit=65536), dict(reason=' '), dict(reserve_for='?'),
                        dict(action='create'), dict(add_nodes=['missing']), dict(add_nodes=['a-01'])]:
            change(admin, op, rev, GROUPS, dict(group, **invalid), 400)
        delete = dict(action='delete', id='shared', reason='empty group')
        change(admin, op, rev, GROUPS, delete, 400)
        updated = change(admin, op, rev, GROUPS, group)
        change(admin, op, rev, GROUPS, group, 412)
        rev = updated['revision']
        view = call(admin, CONSOLE, op)
        assert view['groups'] == [dict(id='shared', limit=12, reserve_for='test', fixed_reserve=False)]
        assert [(n['max_inflight'], n['inherits_limit']) for n in view['nodes']] == [(10, False), (12, True)]
        assert [o['limit'] for o in view['models'][0]['offers']] == [10, 2]
        move = dict(action='create', id='gpu', limit=3, add_nodes=['b-01'], reason='move')
        change(admin, op, rev, GROUPS, dict(move, id='invalid id'), 400)
        rev = change(admin, op, rev, GROUPS, move)['revision']
        b_node = call(admin, CONSOLE, op)['nodes'][1]
        assert b_node['capacity_group'] == 'gpu' and b_node['max_inflight'] == 3 and b_node['inherits_limit']
        rev = change(admin, op, rev, GROUPS, dict(group, add_nodes=['b-01'], reserve_for='', limit=10))['revision']
        rev = change(admin, op, rev, GROUPS, dict(delete, id='gpu'))['revision']
        change(admin, op, rev, B, dict(NODE, max_inflight=2, group_limit=2, offer_limits={}), 400)
        change(admin, op, rev, A, dict(NODE, max_inflight=1, group_limit=1, reserve_for='test'), 400)

        def save(_):
            conn, res = request(admin, edit, op, body, {'If-Match': f'"{rev}"'})
            assert secret.encode() not in res.read()
            conn.close()
            return res.status
        with ThreadPoolExecutor(2) as pool:
            assert sorted(pool.map(save, [1, 2])) == [200, 412]
        wait_until(lambda: all(n['state']=='ready' for n in call(admin, CONSOLE, op)['nodes']))
        streams = []
        try:
            for _ in range(10):
                conn, stream = request(data, ROUTE, secret, chat('pause', stream=True))
                streams.append((conn, stream))
                assert stream.status == 200 and b'data:' in stream.readline()
            assert len(a.calls) == 10 and not b.calls
            staged = set((root / 'staged').iterdir())
            busy = change(admin, op, rev, GROUPS, dict(move, add_nodes=['a-01'], limit=10), 409)
            assert busy['error']['code'] == 'node_in_use'
            assert set((root / 'staged').iterdir()) == staged
            call(data, ROUTE, secret, chat(), 503)
            lower = change(admin, op, rev, A, dict(NODE, max_inflight=2, group_limit=2))
            rev = lower['revision']
            assert call(admin, CONSOLE, op)['nodes'][0]['inflight'] == 10
            rev = change(admin, op, rev, GROUPS, dict(group, limit=3, reserve_for=''))['revision']
            change(admin, op, rev, edit, dict(body, previous=new, settings=prev))
            call(data, ROUTE, secret, chat(), 429)
            active = ADMIN + '/requests/active'
            call(admin, active, secret, status=401)
            call(data, active, op, status=404)
            running = call(admin, active, op)['requests']
            assert len(running) == 10 and all(r['stage'] == 'sse' and r['key_id'] == key for r in running)
            conn, stream = streams.pop(4)
            target = stream.getheader('x-request-id')
            assert target in {r['id'] for r in running}
            stop = ADMIN + '/requests/' + target + '/stop'
            call(admin, stop, secret, {}, 401)
            call(data, stop, op, {}, 404)
            assert call(admin, stop, op, {}) == dict(id=target,state='stop_requested',cancel_confirmed=None)
            try:
                assert b'[DONE]' not in stream.read()
            except IncompleteRead:
                pass
            conn.close()
            wait_until(lambda: len(call(admin, active, op)['requests']) == 9)
            call(admin, stop, op, {}, 404)
            record, = (r for r in call(admin, CONSOLE, op)['requests'] if r['id']==target)
            assert record['outcome']=='operator_stopped' and record['cancel_requested'] and record['cancel_confirmed'] is None
        finally:
            a.release.set()
            for conn, stream in streams:
                assert b'[DONE]' in stream.read()
                conn.close()
        # A buffered call is cancellable before the first byte as well.
        with ThreadPoolExecutor(1) as pool:
            delayed = pool.submit(call, data, ROUTE, secret, chat('stall'), 409)
            wait_until(lambda: any(r['stage']=='headers' for r in call(admin, active, op)['requests']))
            row, = call(admin, active, op)['requests']
            assert 'stall' not in json.dumps(row) and row['model'] and row['node'] in ('a-01', 'b-01'), row
            call(admin, ADMIN + '/requests/' + row['id'] + '/stop', op, {})
            assert delayed.result(timeout=3)['error']['code']=='operator_stopped'
        assert call(admin, active, op)['requests']==[]
        call(data, ROUTE, secret, chat())
    with serve(root, db, env) as (admin, data):
        view = call(admin, CONSOLE, op)
        assert view['config']['revision'] == rev
        assert [n['max_allowed'] for n in view['nodes']] == [3, 3]
        assert [n['max_inflight'] for n in view['nodes']] == [2, 3]
        assert view['groups'] == [dict(id='shared', limit=3, fixed_reserve=False, reserve_for=None)]
        assert [o['limit'] for o in view['models'][0]['offers']] == [10, 2]
        assert view['keys'][0]['policy'] == POLICY and view['keys'][0]['expires'] is None
        call(data, '/v1/models', secret)
        short = dict(prev, expires_at=int(time.time()) + 2)
        temporary = call(admin, KEYS, op, dict(tenant_id='test', **short))
        wait_until(lambda: time.time() >= short['expires_at'])
        change(admin, op, rev, KEYS + '/' + temporary['key_id'] + '/settings',
               dict(body, previous=short), 404)
        call(data, '/v1/models', temporary['secret'], status=401)
        pause = dict(tenant='test', enabled=False, reason='pause')
        call(admin, ADMIN + '/tenants/access', op, pause)
        change(admin, op, rev, edit, body, 404)
        call(admin, ADMIN + '/tenants/access', op, dict(pause, enabled=True))
        call(admin, KEYS + '/' + key + '/revoke', op, dict(reason='done'))
        change(admin, op, rev, edit, body, 404)
        call(data, '/v1/models', secret, status=401)
    with sqlite3.connect(db) as sql:
        assert sql.execute("SELECT COUNT(*) FROM audit_events WHERE action='group.settings'").fetchone()[0] == 5
        edits = sql.execute("SELECT details_json FROM audit_events WHERE action='key.settings'").fetchall()
        assert len(edits) == 2 and secret not in str(edits)
        assert json.loads(edits[0][0])['settings'] == new


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp, backend() as a, backend() as b:
        test(Path(temp), a, b)
    print('PASS 10 SSE streams, capacity, same key, CAS, audit, restart and inactive keys')
