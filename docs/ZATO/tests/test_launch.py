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
        self.assertEqual(len(api['paths']), 9)
        self.assertTrue(all(path.startswith('/admin/v1/') for path in api['paths']))
        schema.pop('$schema')
        self.assertEqual(api['components']['schemas']['KeyPolicy'], schema)
        jsonschema.validate(policy, schema)
        for override in [{'models': ['*']}, {'operations': []},
                         {'admin': True}, {'max_inflight': 0}]:
            with self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(policy | override, schema)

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
