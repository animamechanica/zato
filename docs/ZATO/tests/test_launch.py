import json
import re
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
        self.offer['domains']['temperature'] = {'min': 10, 'max': 1}
        self.reject('empty parameter domain')

    def test_unknown_parameter(self):
        self.offer['domains']['missing'] = ['low', 'high']
        self.reject('undeclared')

    def test_policy(self):
        schema = json.loads((ROOT / 'schemas/key-policy.schema.json').read_text())
        policy = json.loads((ROOT / 'examples/api/key-policy.json').read_text())
        api = yaml.safe_load((ROOT / 'examples/api/admin.openapi.yaml').read_text())
        # Catch newly registered endpoints too. tests/admin_contract.py checks
        # each documented method against the running gateway's Allow header.
        router = (ROOT.parents[1] / 'src/admin.rs').read_text()
        routes = re.findall(r'\.route\(\s*"(/admin/v1/[^"]+)"', router)
        self.assertCountEqual(routes, api['paths'].keys())
        schema.pop('$schema')
        self.assertEqual(api['components']['schemas']['KeyPolicy'], schema)
        jsonschema.validate(policy, schema)
        for override in [{'models': ['*']}, {'operations': []},
                         {'admin': True}, {'max_inflight': 0}]:
            with self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(policy | override, schema)

    def test_logging(self):
        api = yaml.safe_load((ROOT / 'examples/api/admin.openapi.yaml').read_text())
        path = api['paths']['/admin/v1/logging']
        self.assertEqual(list(path), ['post'])
        post = path['post']
        self.assertEqual(post.get('security', api['security']), [{'Operator': []}])
        self.assertTrue({'200', '400', '401', '412', '413', '428', '503'}
                        <= post['responses'].keys())
        match = next(p for p in post['parameters'] if p['name'] == 'If-Match')
        self.assertEqual(match['in'], 'header')
        self.assertTrue(match['required'])
        jsonschema.validate(match['example'], match['schema'])
        for value in ('2', '"0"', '*'):
            with self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(value, match['schema'])

        self.assertTrue(post['requestBody']['required'])
        request = post['requestBody']['content']['application/json']
        for local in (True, False):
            for otel in (True, False):
                jsonschema.validate(dict(local=local, otel=otel), request['schema'])
        update = request['example']
        jsonschema.validate(update, request['schema'])
        for consent in (True, False):
            jsonschema.validate(dict(update, node_history=consent), request['schema'])
        for invalid in [dict(update, node_history='false'),
                        dict(local=True), dict(otel=True), dict(update, local=1),
                        dict(update, otel='true'), dict(update, stderr=True),
                        dict(update, destination='https://other.example/v1/logs')]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(invalid, request['schema'])

        payload = post['responses']['200']['content']['application/json']
        schema = payload['schema'] | {'components': api['components']}
        enabled = payload['example']
        jsonschema.validate(enabled, schema)
        disabled = dict(enabled, destination=None, otel=False)
        jsonschema.validate(disabled, schema)
        jsonschema.validate(dict(disabled, available=False, revision=0), schema)
        for invalid in [dict(revision=0), dict(failed_batches=-1), dict(token='x'),
                        dict(destination=None), dict(destination='http://other.example/v1/logs'),
                        dict(destination='https://user@other.example/v1/logs')]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(enabled | invalid, schema)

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
        windows = (1, 6, 24, 168, 720, 2160, 8760, 17520)
        for hours in windows:
            for group in ('tenant', 'key_id', 'node', 'model', 'provider'):
                jsonschema.validate(dict(hours=hours, group=group), query)
        for invalid in [dict(hours=12), dict(hours=17521), dict(group='unknown'), dict(limit=5),
                        dict(filters={'node': ''}), dict(filters={'secret': 'x'})]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(example | invalid, query)

        payload = post['responses']['200']['content']['application/json']
        schema = payload['schema'] | {'components': api['components']}
        report = payload['example']
        jsonschema.validate(report, schema)
        steps = api['components']['schemas']['AnalyticsReport']['properties']['step']['enum']
        columns = {168: 28, 8760: 73, 17520: 73}
        self.assertEqual(steps, [hours * 3_600_000 // columns.get(hours, 30) for hours in windows])
        self.assertEqual(report['end'] % 60_000, 0)
        self.assertEqual(report['end'] - report['start'], report['step'] * 30)
        total = report['total']
        self.assertEqual(total['hit_rate'], total['cached'] / total['cache_input'])
        self.assertEqual(sum(r['requests'] for r in report['series']), total['requests'])
        quality = dict(version=2, current=False, state='empty', lost=0,
                       until=report['start'] + report['step'], missing_ms=0,
                       covered_ms=report['step'], **{'from': report['start']})
        point = dict(report['series'][0], quality=quality)
        series = [point, *report['series'][1:]]
        jsonschema.validate(dict(report, series=series, events=[], lost=0), schema)
        for invalid in [dict(series=report['series'][:-1]), dict(lost=-1),
                        dict(series=[dict(point, quality=dict(quality, lost=-1)),
                                     *series[1:]]),
                        dict(total=dict(total, cache_coverage=1.1)),
                        dict(total=total | {'hit_rate': 1.1}),
                        dict(metrics={'gufo.cache_hit': [0, 0]}),
                        dict(metrics={'raw': [1, 2]}), dict(events=[dict(action='bad')])]:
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
        jsonschema.validate(update | {'token_hints': {'a.chat': {'output': 512}, 'a.respond': {}}}, schema)
        prices = dict(reason='Compare local calls with a cloud model',
                      pricing={'a.chat': {'reference': {'input_per_million': 1, 'output_per_million': 4}}})
        jsonschema.validate(prices, schema)
        jsonschema.validate(dict(prices, pricing={'a.chat': {}}), schema)
        for invalid in [prices | update, dict(prices, pricing={}),
                        dict(prices, pricing={'a.chat': {'rate': {'per_request': -1}}})]:
            with self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(invalid, schema)
        for invalid in [dict(token_hints={'a.chat': {'context': 0}}), dict(base_url='https://other.example'), dict(auth_mode='none'),
                        dict(name='я'*81), dict(name='node\n'), dict(reason=' '),
                        dict(max_inflight=0), dict(timeout_secs=91), dict(draining=1)]:
            with self.subTest(invalid=invalid), self.assertRaises(jsonschema.ValidationError):
                jsonschema.validate(update | invalid, schema)

        details = path['get']['responses']['200']['content']['application/json']
        schema = details['schema'] | {'components': api['components']}
        node = {k: self.first[k] for k in ('id', 'app', 'base_url')}
        fields = ('id', 'approved', 'model', 'upstream_model', 'operation', 'profile')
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
