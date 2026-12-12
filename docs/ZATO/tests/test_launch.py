import json
import sys
import unittest
from pathlib import Path

import jsonschema
import yaml

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from validate_config import ConfigError, validate


class LaunchTests(unittest.TestCase):
    def setUp(self):
        self.registry = yaml.safe_load((ROOT / 'examples/registry.yaml').read_text())
        self.first = self.registry['deployments'][0]
        self.offer = self.first['offerings'][0]

    def reject(self, reason):
        with self.assertRaisesRegex(ConfigError, reason):
            validate(ROOT, registry_override=self.registry, allow_fixture=True)

    def test_group_required(self):
        self.first['capacity_group'] = 'undefined'
        self.reject('capacity group')

    def test_no_static_production_health(self):
        self.registry['fixture_only'] = False
        self.reject('observed_state')

    def test_range_order(self):
        self.offer['domains']['max_tokens']['min'] = 4097
        self.reject('empty parameter domain')

    def test_unknown_parameter(self):
        self.offer['domains']['missing'] = ['low', 'high']
        self.reject('undeclared')

    def test_policy(self):
        schema = json.loads((ROOT / 'schemas/key-policy.schema.json').read_text())
        policy = json.loads((ROOT / 'examples/api/key-policy.json').read_text())
        api = yaml.safe_load((ROOT / 'examples/api/admin.openapi.yaml').read_text())
        self.assertEqual(len(api['paths']), 11)
        self.assertTrue(all(path.startswith('/admin/v1/') for path in api['paths']))
        schema.pop('$schema')
        self.assertEqual(api['components']['schemas']['KeyPolicy'], schema)
        jsonschema.validate(policy, schema)
        for override in [{'models': ['*']}, {'operations': []},
                         {'admin': True}, {'max_inflight': 0}]:
            with self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(policy | override, schema)

    def test_analytics(self):
        api = yaml.safe_load((ROOT / 'examples/api/admin.openapi.yaml').read_text())
        path = api['paths']['/admin/v1/analytics']
        self.assertEqual(list(path), ['post'])
        post = path['post']
        self.assertEqual(post.get('security', api['security']), [{'Operator': []}])
        self.assertTrue({'200', '400', '401', '413', '429', '503'}
                        <= post['responses'].keys())
        self.assertTrue(post['requestBody']['required'])
        payload = post['requestBody']['content']['application/json']
        query = payload['schema'] | {'components': api['components']}
        example = payload['example']
        jsonschema.validate(example, query)
        for hours in (1, 6, 24, 168, 720):
            for group in ('tenant', 'key_id', 'node', 'model'):
                jsonschema.validate(dict(hours=hours, group=group), query)
        for invalid in [dict(hours=12), dict(group='provider'), dict(limit=5),
                        dict(filters={'node': ''}), dict(filters={'secret': 'x'})]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(example | invalid, query)

        payload = post['responses']['200']['content']['application/json']
        schema = payload['schema'] | {'components': api['components']}
        report = payload['example']
        jsonschema.validate(report, schema)
        self.assertEqual(report['end'] - report['start'], report['step'] * 30)
        total = report['total']
        self.assertEqual(total['hit_rate'], total['cached'] / total['cache_input'])
        self.assertEqual(sum(r['requests'] for r in report['series']), total['requests'])
        for invalid in [dict(series=report['series'][:-1]),
                        dict(total=total | {'hit_rate': 1.1}),
                        dict(metrics={'gufo.cache_hit': [0, 0]}),
                        dict(metrics={'raw': [1, 2]}), dict(events=[])]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(report | invalid, schema)

    def test_deployment_settings(self):
        api = yaml.safe_load((ROOT / 'examples/api/admin.openapi.yaml').read_text())
        path = api['paths']['/admin/v1/deployments/{id}/settings']
        post = path['post']
        self.assertTrue({'200', '400', '412', '413', '428'} <= post['responses'].keys())
        match = next(p for p in post['parameters'] if p['name'] == 'If-Match')
        self.assertTrue(match['required'])
        jsonschema.validate('"3"', match['schema'])
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate('3', match['schema'])

        payload = post['requestBody']['content']['application/json']
        schema = payload['schema'] | {'components': api['components']}
        update = payload['example']
        jsonschema.validate(update, schema)
        jsonschema.validate({k: v for k, v in update.items() if k != 'name'}, schema)
        for invalid in [dict(base_url='https://other.example'), dict(auth_mode='none'),
                        dict(name='я'*81), dict(name='node\n'), dict(reason=' '),
                        dict(max_inflight=0), dict(timeout_secs=31), dict(draining=1)]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(update | invalid, schema)

        details = path['get']['responses']['200']['content']['application/json']
        schema = details['schema'] | {'components': api['components']}
        node = {k: self.first[k] for k in ('id', 'app', 'base_url')}
        fields = ('model', 'upstream_model', 'operation', 'profile')
        node.update(auth_mode=self.first['auth']['mode'], revision=3,
                    offerings=[{k: self.offer[k] for k in fields}])
        jsonschema.validate(node, schema)
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(node | {'auth': self.first['auth']}, schema)

    def test_certification(self):
        schema = json.loads((ROOT / 'schemas/certification.schema.json').read_text())
        evidence = dict(offering=self.offer['id'], profile=self.offer['profile'],
                        model_revision='demo-v1', runtime='mock-1', sdk='test-1',
                        suite='test-1', checked_at='2026-12-12T00:00:00Z',
                        environment='loopback', contract_sha256='a'*64,
                        tests_passed=True)
        jsonschema.validate(evidence, schema)
        with self.assertRaises(jsonschema.ValidationError):
            jsonschema.validate(evidence | {'tests_passed': False}, schema)
