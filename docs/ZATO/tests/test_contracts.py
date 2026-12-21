import copy
import json
import sqlite3
import sys
import unittest
from pathlib import Path
import jsonschema
import yaml
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from validate_config import validate, ConfigError


class RegistryTests(unittest.TestCase):
    def setUp(self):
        self.registry = yaml.safe_load((ROOT / 'examples/registry.yaml').read_text())
        self.routes = yaml.safe_load((ROOT / 'examples/routes.yaml').read_text())

    def check(self):
        return validate(ROOT, allow_fixture=True, registry_override=self.registry,
                        routes_override=self.routes)

    def test_fixture_is_internally_consistent(self):
        self.assertEqual(self.check()['deployments'], 12)

    def test_default_rejects_fixtures(self):
        with self.assertRaises(ConfigError):
            validate(ROOT)

    def test_duplicate_ids_rejected(self):
        self.registry['providers'].append(copy.deepcopy(self.registry['providers'][0]))
        with self.assertRaises(ConfigError):
            self.check()

    def test_duplicate_offering_ids_rejected(self):
        self.registry['deployments'][1]['offerings'][0]['id'] = (
            self.registry['deployments'][0]['offerings'][0]['id'])
        with self.assertRaises(ConfigError):
            self.check()

    def test_missing_app_reference(self):
        self.registry['deployments'][0]['app'] = 'missing'
        with self.assertRaises(ConfigError):
            self.check()

    def test_missing_model_reference(self):
        self.registry['deployments'][0]['offerings'][0]['model'] = 'missing'
        with self.assertRaises(ConfigError):
            self.check()

    def test_alias_chain_or_cycle_not_supported(self):
        self.registry['aliases']['chat/default'] = 'chat/other'
        self.registry['aliases']['chat/other'] = 'chat/default'
        with self.assertRaises(ConfigError):
            self.check()

    def test_url_userinfo_forbidden(self):
        self.registry['deployments'][0]['base_url'] = 'https://key:secret@host.example'
        with self.assertRaises(ConfigError):
            self.check()

    def test_url_query_forbidden(self):
        self.registry['deployments'][0]['base_url'] = 'https://host.example?redirect=https://evil.example'
        with self.assertRaises(ConfigError):
            self.check()

    def test_secret_reference_not_inline_value(self):
        self.registry['deployments'][0]['auth']['ref'] = 'sk-not-an-absolute-reference'
        with self.assertRaises(ConfigError):
            self.check()

    def test_manifest_unknown_field_rejected(self):
        app = yaml.safe_load((ROOT / 'examples/apps/ollama.app.yaml').read_text())
        app['run_arbitrary_shell'] = 'echo no'
        schema = json.loads((ROOT / 'schemas/app.schema.json').read_text())
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(app, schema)

    def test_manifest_path_traversal_rejected(self):
        app = yaml.safe_load((ROOT / 'examples/apps/ollama.app.yaml').read_text())
        app['operations'][0]['path'] = '/../admin'
        schema = json.loads((ROOT / 'schemas/app.schema.json').read_text())
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(app, schema)

    def test_duplicate_route(self):
        self.routes['routes'].append(copy.deepcopy(self.routes['routes'][0]))
        with self.assertRaises(ConfigError):
            self.check()

    def test_admin_cannot_be_public_route(self):
        self.routes['routes'][0]['path'] = '/api/v1/admin/keys'
        with self.assertRaises(ConfigError):
            self.check()

    def test_multipart_selector_mismatch(self):
        self.routes['routes'][0]['model_selector'] = 'multipart.model'
        with self.assertRaises(ConfigError):
            self.check()

    def test_offering_profile_requires_app_support(self):
        self.registry['deployments'][0]['offerings'][0]['profile'] = 'imaginary.full.v1'
        with self.assertRaises(ConfigError):
            self.check()

    def test_fingerprint_mismatch_at_activation(self):
        self.registry['deployments'][0]['offerings'][0]['output_fingerprint'] = 'wrong'
        with self.assertRaises(ConfigError):
            self.check()

    def test_transport_mismatch_at_activation(self):
        self.routes['routes'][0]['response'] = 'binary'
        with self.assertRaises(ConfigError):
            self.check()

    def test_native_music_request_schema(self):
        api = yaml.safe_load((ROOT / 'examples/api/openapi.yaml').read_text())
        payload = json.loads((ROOT / 'examples/api/music-request.json').read_text())
        jsonschema.validate(payload, api['components']['schemas']['MusicRequest'])

    def test_native_job_schema(self):
        api = yaml.safe_load((ROOT / 'examples/api/openapi.yaml').read_text())
        payload = json.loads((ROOT / 'examples/api/music-job-response.json').read_text())
        schema = api['components']['schemas']['Job']
        jsonschema.validate(payload, schema)
        url = payload['status_url'] + '/result'
        ready = dict(payload, status='succeeded', result_url=url)
        jsonschema.validate(ready, schema)
        expired = dict(ready, result_expired=True, result_expires_at=1800000000)
        jsonschema.validate(dict(expired, result_url=None), schema)
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(expired, schema)

    def test_scoped_catalog(self):
        api = yaml.safe_load((ROOT / 'examples/api/openapi.yaml').read_text())
        response = api['paths']['/api/v1/catalog']['get']['responses']['200']
        schema = response['content']['application/json']['schema']
        catalog = json.loads((ROOT / 'examples/api/catalog-response.json').read_text())
        jsonschema.validate(catalog, schema)
        chat, other = catalog['offers']
        self.assertEqual(chat['model'], catalog['aliases']['chat/default'])
        self.assertNotEqual(chat['streaming'], other['streaming'])
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(dict(catalog, offers=[dict(chat, observation='ok')]), schema)


class SQLiteTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(':memory:')
        self.db.executescript((ROOT / 'examples/sql/control-plane.sql').read_text())
        self.db.executemany('INSERT INTO tenants(tenant_id) VALUES (?)', [('a',), ('b',)])

    def tearDown(self):
        self.db.close()

    def resource(self, tenant='a', public='job-1', state='active', owner='native-1'):
        self.db.execute('''INSERT INTO resource_bindings
            (tenant_id,public_id,kind,owner_deployment,owner_resource_id,model_id,profile,state,created_at)
            VALUES (?,?,'job','music-01',?,'demo/music@r1','zato.music-job.v1',?,1)''',
            (tenant, public, owner, state))

    def test_foreign_keys_enabled(self):
        self.assertEqual(self.db.execute('PRAGMA foreign_keys').fetchone()[0], 1)

    def test_key_requires_existing_tenant(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO api_keys VALUES (?,?,?,?,?,?,?)',
                            ('k', 'missing', bytes(32), '{}', 1, None, None))

    def test_bad_verifier_length_rejected(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO api_keys VALUES (?,?,?,?,?,?,?)',
                            ('k', 'a', b'short', '{}', 1, None, None))

    def test_policy_json_checked(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO api_keys VALUES (?,?,?,?,?,?,?)',
                            ('k', 'a', bytes(32), 'not json', 1, None, None))

    def test_expiry_order_checked(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO api_keys VALUES (?,?,?,?,?,?,?)',
                            ('k', 'a', bytes(32), '{}', 10, 9, None))

    def test_activation_compare_and_swap(self):
        self.db.executemany('INSERT INTO config_revisions VALUES (?,?,?,?,?)',
                            [(1, 'a'*64, '{}', 1, 'operator'), (2, 'b'*64, '{}', 2, 'operator')])
        self.db.execute('INSERT INTO active_config VALUES (1,1,1)')
        q = 'UPDATE active_config SET revision_id=2, activated_at=2 WHERE singleton=1 AND revision_id=?'
        self.assertEqual(self.db.execute(q, (1,)).rowcount, 1)
        self.assertEqual(self.db.execute(q, (1,)).rowcount, 0)

    def test_pending_can_have_no_owner_ack(self):
        self.resource(state='pending', owner=None)
        self.assertEqual(self.db.execute('SELECT state FROM resource_bindings').fetchone()[0], 'pending')

    def test_active_requires_owner_resource(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.resource(owner=None)

    def test_cross_tenant_idempotency_binding_rejected(self):
        self.resource()
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO idempotency_records VALUES (?,?,?,?,?,?,?)',
                            ('b', 'music.generate', bytes(32), b'x'*32, 'job-1', 1, 2))

    def test_tenant_scoped_resource_query(self):
        self.resource()
        self.assertIsNone(self.db.execute('SELECT owner_resource_id FROM resource_bindings '
                           'WHERE tenant_id=? AND public_id=?', ('b', 'job-1')).fetchone())

    def test_duplicate_idempotency_key_rejected(self):
        self.resource()
        args = ('a', 'music.generate', bytes(32), b'x'*32, 'job-1', 1, 2)
        self.db.execute('INSERT INTO idempotency_records VALUES (?,?,?,?,?,?,?)', args)
        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute('INSERT INTO idempotency_records VALUES (?,?,?,?,?,?,?)', args)


if __name__ == '__main__':
    unittest.main()
