"""Local structural/reference validation only; not a URL/DNS sandbox or certifier."""
from __future__ import annotations
import argparse
import json
from pathlib import Path
from urllib.parse import urlsplit
from typing import Any
import jsonschema
import yaml


class ConfigError(ValueError):
    pass


def unique_index(items: list[dict[str, Any]], name: str) -> dict[str, dict[str, Any]]:
    result: dict[str, dict[str, Any]] = {}
    for item in items:
        if item['id'] in result:
            raise ConfigError(f'duplicate {name}: {item["id"]}')
        result[item['id']] = item
    return result


def validate(root: Path, *, allow_fixture: bool = False,
             registry_override: dict[str, Any] | None = None,
             routes_override: dict[str, Any] | None = None) -> dict[str, int]:
    schemas = {name: json.loads((root / 'schemas' / f'{name}.schema.json').read_text())
               for name in ('app', 'registry', 'routes')}
    for schema in schemas.values():
        jsonschema.Draft202012Validator.check_schema(schema)
    apps_list = [yaml.safe_load(path.read_text()) for path in sorted(
        (root / 'examples/apps').glob('*.app.yaml'))]
    for app in apps_list:
        jsonschema.validate(app, schemas['app'])
        keys = [(o['id'], o['profile']) for o in app['operations']]
        if len(keys) != len(set(keys)):
            raise ConfigError('duplicate operation/profile in app')
    apps = unique_index(apps_list, 'app')
    registry = registry_override if registry_override is not None else yaml.safe_load(
        (root / 'examples/registry.yaml').read_text())
    routes = routes_override if routes_override is not None else yaml.safe_load(
        (root / 'examples/routes.yaml').read_text())
    jsonschema.validate(registry, schemas['registry'])
    jsonschema.validate(routes, schemas['routes'])
    if registry['fixture_only'] and not allow_fixture:
        raise ConfigError('fixture registry rejected; use --allow-fixtures for local checks only')
    providers = unique_index(registry['providers'], 'provider')
    models = unique_index(registry['models'], 'model')
    deployments = unique_index(registry['deployments'], 'deployment')
    for alias, target in registry['aliases'].items():
        if alias in models or target not in models:
            raise ConfigError('alias must be distinct and point directly to a model')
    for provider in providers.values():
        if provider['data_policy'] == 'external' and provider['processing_chain_private']:
            raise ConfigError('external provider cannot declare private processing chain')
    routes_index: dict[tuple[str, str], dict[str, Any]] = {}
    for route in routes['routes']:
        key = (route['method'], route['path'])
        if key in routes_index:
            raise ConfigError('duplicate public route')
        if not route['path'].startswith(('/v1/', '/api/v1/')):
            raise ConfigError('public route outside allowed namespaces')
        if '/admin' in route['path'] or '/metrics' in route['path']:
            raise ConfigError('reserved public route')
        selectors = {'json': 'json.model', 'multipart': 'multipart.model', 'query': 'query.model'}
        if selectors.get(route['request']) != route['model_selector']:
            raise ConfigError('request encoding / model selector mismatch')
        routes_index[key] = route
    offering_ids: set[str] = set()
    for deployment in deployments.values():
        if deployment['provider'] not in providers or deployment['app'] not in apps:
            raise ConfigError('deployment references unknown provider/app')
        if deployment['capacity_group'] not in registry.get('capacity_groups', {}):
            raise ConfigError('undefined capacity group')
        if registry['fixture_only'] != ('observed_state' in deployment):
            raise ConfigError('observed_state is required only in fixtures')
        origin = urlsplit(deployment['base_url'])
        if (origin.scheme not in ('http', 'https') or not origin.hostname or origin.username
                or origin.password or origin.query or origin.fragment or origin.path not in ('', '/')):
            raise ConfigError('base_url must be an HTTP(S) origin without userinfo/path/query')
        try:
            _ = origin.port
        except ValueError as exc:
            raise ConfigError('invalid port') from exc
        auth = deployment['auth']
        if auth['mode'] == 'none' and auth['ref'] is not None:
            raise ConfigError('auth none requires null ref')
        if auth['mode'] == 'file' and (not auth['ref'] or not auth['ref'].startswith('file:/')
                                      or '..' in auth['ref'].split('/')):
            raise ConfigError('auth file requires file:/absolute/secret/path reference')
        app_operations = {(o['id'], o['profile']): o for o in apps[deployment['app']]['operations']}
        for offer in deployment['offerings']:
            if offer['id'] in offering_ids:
                raise ConfigError('offering IDs must be unique')
            for name, domain in offer.get('domains', {}).items():
                if name not in offer['parameters']:
                    raise ConfigError('domain for undeclared parameter')
                if isinstance(domain, dict) and domain['min'] > domain['max']:
                    raise ConfigError('empty parameter domain')
            offering_ids.add(offer['id'])
            if offer['model'] not in models:
                raise ConfigError('unknown offering model')
            model = models[offer['model']]
            if offer['operation'] not in model['operations']:
                raise ConfigError('model does not advertise operation')
            key = (offer['operation'], offer['profile'])
            if key not in app_operations:
                raise ConfigError('app does not implement offering profile')
            op = app_operations[key]
            matches = [r for r in routes['routes'] if (r['operation'], r['profile']) == key]
            if not matches:
                raise ConfigError('offering has no public profile route')
            if any((r['method'], r['request'], r['response']) !=
                   (op['method'], op['request'], op['response']) for r in matches):
                raise ConfigError('route/app transport mismatch')
            if offer['output_fingerprint'] != model['output_fingerprint']:
                raise ConfigError('model/offer fingerprint mismatch')
    return {'apps': len(apps), 'providers': len(providers), 'models': len(models),
            'deployments': len(deployments), 'offerings': len(offering_ids),
            'routes': len(routes_index)}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--allow-fixtures', action='store_true')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    print(json.dumps(validate(root, allow_fixture=args.allow_fixtures), indent=2))


if __name__ == '__main__':
    main()
