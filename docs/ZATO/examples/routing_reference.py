"""Executable policy reference, NOT a gateway or an HTTP parser.

Inputs are already normalized by a future profile parser and key-policy resolver.
No network I/O, token validation, GPU scheduling, atomic admission, or live SDK
compatibility is implemented here. Tests deliberately use synthetic offerings.
Python 3.11+. Run tests from vault root: python -m unittest discover -s tests -v
"""
from __future__ import annotations
from dataclasses import dataclass, field
from fractions import Fraction
from typing import Any, Mapping


class RouteError(ValueError):
    """Internal error; reasons must not be disclosed unfiltered to API clients."""
    def __init__(self, code: str, reasons: tuple[str, ...] = ()) -> None:
        self.code, self.reasons = code, reasons
        super().__init__(code)


@dataclass(frozen=True)
class Request:
    model: str
    operation: str
    profile: str
    parameters: frozenset[str] = frozenset()
    features: frozenset[str] = frozenset()
    input_bytes: int = 0
    fingerprint: str | None = None
    only: tuple[str, ...] = ()
    ignore: tuple[str, ...] = ()
    order: tuple[str, ...] = ()
    provider_pin: str | None = None
    deployment_pin: str | None = None
    allow_fallbacks: bool = False
    require_parameters: bool = True
    private_only: bool = False
    values: Mapping[str, Any] = field(default_factory=dict)


@dataclass(frozen=True)
class Policy:
    # Already intersected server and API-key constraints; never client supplied.
    models: frozenset[str]
    operations: frozenset[str]
    providers: frozenset[str]
    private_only: bool = True
    allow_fallbacks: bool = False


@dataclass(frozen=True)
class Candidate:
    provider: str
    deployment: str
    offering: str
    model: str
    upstream_model: str
    capacity_group: str


TOKEN_FIELDS = {
    'llm.chat': {'max_tokens', 'max_completion_tokens'},
    'llm.responses': {'max_output_tokens'},
}


def supports_values(offer: Mapping[str, Any], request: Request) -> bool:
    for name, domain in offer.get('domains', {}).items():
        if name in TOKEN_FIELDS.get(request.operation, ()) or name not in request.parameters:
            continue
        value = request.values.get(name)
        if isinstance(domain, list):
            if value not in domain:
                return False
        elif type(value) is not int or not domain['min'] <= value <= domain['max']:
            return False
    return True


def select(registry: Mapping[str, Any], request: Request, policy: Policy, *,
           allow_fixture: bool = False,
           inflight: Mapping[str, int] | None = None) -> tuple[Candidate, ...]:
    """Return a stable initial candidate, optionally a prefiltered retry plan.

    This function is NOT an atomic capacity reservation. The dispatcher must
    acquire a permit and recheck admission before egress. Retry permission also
    requires safe_to_retry(); mere membership in this tuple is insufficient.
    """
    if registry.get('fixture_only', False) and not allow_fixture:
        raise RouteError('fixture_registry_forbidden')
    if not request.require_parameters:
        raise RouteError('parameter_dropping_forbidden')
    if not request.values.keys() <= request.parameters:
        raise RouteError('undeclared_parameter_value')
    if request.input_bytes < 0:
        raise RouteError('invalid_input_size')
    for values in (request.only, request.ignore, request.order):
        if len(set(values)) != len(values):
            raise RouteError('duplicate_provider_control')
    if set(request.only) & set(request.ignore):
        raise RouteError('conflicting_provider_controls')
    if request.provider_pin is not None:
        if ((request.only and request.provider_pin not in request.only)
                or request.provider_pin in request.ignore):
            raise RouteError('conflicting_provider_controls')
    if request.allow_fallbacks and not policy.allow_fallbacks:
        raise RouteError('fallback_policy_forbidden')

    models = {m['id']: m for m in registry['models']}
    model_id = registry['aliases'].get(request.model, request.model)
    if model_id not in models or model_id not in policy.models:
        raise RouteError('model_not_found')  # Do not distinguish unauthorized IDs.
    if request.operation not in policy.operations:
        raise RouteError('operation_forbidden')
    model = models[model_id]
    if request.operation not in model['operations']:
        raise RouteError('operation_unsupported')
    expected_fingerprint = model['output_fingerprint']
    if request.fingerprint is not None and request.fingerprint != expected_fingerprint:
        raise RouteError('fingerprint_mismatch')

    providers = {p['id']: p for p in registry['providers']}
    deployments = {d['id']: d for d in registry['deployments']}
    if request.deployment_pin in deployments and request.provider_pin:
        if deployments[request.deployment_pin]['provider'] != request.provider_pin:
            raise RouteError('conflicting_provider_controls')
    requested_providers = (set(request.only) | set(request.ignore)
                           | set(request.order)
                           | ({request.provider_pin} if request.provider_pin else set()))
    if not requested_providers <= providers.keys():
        raise RouteError('invalid_provider_selection')

    counts = inflight or {}
    groups, nodes = {}, {}
    for d in registry['deployments']:
        group = d['capacity_group']
        nodes[d['id']] = sum(counts.get(o['id'], 0) for o in d['offerings'])
        groups[group] = groups.get(group, 0) + nodes[d['id']]
    load = {}
    candidates: list[Candidate] = []
    rejected: list[str] = []
    private_only = policy.private_only or request.private_only
    for deployment in registry['deployments']:
        pid = deployment['provider']
        provider = providers[pid]
        for offer in deployment['offerings']:
            if offer['model'] != model_id or offer['operation'] != request.operation:
                continue
            reason: str | None = None
            if pid not in policy.providers:
                reason = 'provider_policy'
            elif request.only and pid not in request.only:
                reason = 'provider_only'
            elif pid in request.ignore:
                reason = 'provider_ignore'
            elif request.provider_pin and pid != request.provider_pin:
                reason = 'provider_pin'
            elif request.deployment_pin and deployment['id'] != request.deployment_pin:
                reason = 'deployment_pin'
            elif private_only and (provider['data_policy'] != 'private'
                                   or not provider['processing_chain_private']):
                reason = 'privacy_chain'
            elif (not deployment['enabled'] or not offer['approved']
                  or offer['upstream_model'] in deployment.get('disabled_models', ())):
                reason = 'not_approved_or_enabled'
            elif deployment.get('observed_state') != 'ready':
                reason = 'not_ready'
            elif offer['profile'] != request.profile:
                reason = 'profile'
            elif not request.parameters <= set(offer['parameters']) | TOKEN_FIELDS.get(request.operation, set()):
                reason = 'parameters'
            elif not supports_values(offer, request):
                reason = 'parameter_value'
            elif not request.features <= set(offer['features']):
                reason = 'features'
            elif offer['output_fingerprint'] != expected_fingerprint:
                reason = 'fingerprint'
            elif request.input_bytes > offer['limits']['max_input_bytes']:
                reason = 'input_size'
            elif groups[deployment['capacity_group']] >= registry['capacity_groups'][deployment['capacity_group']]:
                reason = 'group_capacity'
            elif counts.get(offer['id'], 0) >= offer['limits']['max_inflight']:
                reason = 'capacity'
            if reason:
                rejected.append(f"{offer['id']}:{reason}")
                continue
            group = deployment['capacity_group']
            capacity = registry['capacity_groups'][group]
            node = max(Fraction(nodes[deployment['id']], capacity),
                       Fraction(counts.get(offer['id'], 0),
                                min(capacity, offer['limits']['max_inflight'])))
            load[offer['id']] = (max(node, Fraction(groups[group], capacity)), node)
            candidates.append(Candidate(pid, deployment['id'], offer['id'], model_id,
                                        offer['upstream_model'], deployment['capacity_group']))
    if not candidates:
        raise RouteError('no_eligible_offering', tuple(rejected))
    preference = {pid: index for index, pid in enumerate(request.order)}
    # A cold snapshot has no live selection history or conversation affinity.
    candidates.sort(key=lambda c: (preference.get(c.provider, len(preference)), load[c.offering],
                                   c.provider, c.deployment, c.offering))
    # A deployment pin can still have more than one approved equivalent offering;
    # choose one and prohibit switching. No retry plan across pinned deployments.
    return tuple(candidates if request.allow_fallbacks and not request.deployment_pin
                 else candidates[:1])


def safe_to_retry(*, allow_fallbacks: bool, attempts_used: int, max_attempts: int,
                  request_not_sent: bool = False,
                  rejected_before_acceptance: bool = False,
                  dedupe_domain_verified: bool = False,
                  downstream_committed: bool = False,
                  deadline_remaining: bool = True) -> bool:
    """Abstract transport gate, not an HTTP status→retry table.

    request_not_sent and rejected_before_acceptance must be PROVEN by the
    transport/profile; receiving a 500, 429, or timeout alone proves neither.
    dedupe_domain_verified means the target shares the same durable operation
    deduplication domain and key. Same Idempotency-Key text is insufficient.
    """
    if attempts_used < 1 or max_attempts < 1:
        raise ValueError('attempts must be positive')
    return bool(allow_fallbacks and attempts_used < max_attempts
                and not downstream_committed and deadline_remaining
                and (request_not_sent or rejected_before_acceptance or dedupe_domain_verified))
