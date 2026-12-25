"""Policy tests only. Synthetic models do not certify actual Ollama/vLLM APIs."""
import copy
import sys
import unittest
from dataclasses import replace
from pathlib import Path
import yaml
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'examples'))
from routing_reference import Request, Policy, RouteError, select, safe_to_retry


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.r = yaml.safe_load((ROOT / 'examples/registry.yaml').read_text())
        self.policy = Policy(
            frozenset(m['id'] for m in self.r['models']),
            frozenset(o for m in self.r['models'] for o in m['operations']),
            frozenset(p['id'] for p in self.r['providers']), allow_fallbacks=True)
        self.chat = Request('chat/default', 'llm.chat', 'openai.chat.v1',
                            parameters=frozenset({'messages'}))

    def choose(self, request=None, policy=None, **kw):
        return select(self.r, request or self.chat, policy or self.policy,
                      allow_fixture=True, **kw)

    def err(self, code, request=None, policy=None):
        with self.assertRaises(RouteError) as c:
            self.choose(request, policy)
        self.assertEqual(c.exception.code, code)

    def deployment(self, name):
        return next(d for d in self.r['deployments'] if d['id'] == name)

    def test_fixtures_rejected_without_explicit_flag(self):
        with self.assertRaisesRegex(RouteError, 'fixture_registry_forbidden'):
            select(self.r, self.chat, self.policy)

    def test_alias_resolves_to_exact_model(self):
        self.assertEqual(self.choose()[0].model, 'demo/chat-small@r1-q4')

    def test_exact_model_id_works(self):
        self.assertEqual(self.choose(replace(self.chat, model='demo/chat-small@r1-q4')),
                         self.choose())

    def test_legacy_token_domains_are_advisory(self):
        for node in self.r['deployments']:
            for offer in node['offerings']:
                if offer['operation'] == 'llm.chat':
                    offer['domains'] = {'max_tokens': {'min': 1, 'max': 4096}}
        for field in ('max_tokens', 'max_completion_tokens'):
            chat = replace(self.chat, parameters=self.chat.parameters | {field})
            for value in (0, 1, 4096, 4097, 10000000):
                self.assertEqual(self.choose(replace(chat, values={field: value})), self.choose())
        self.err('undeclared_parameter_value', replace(self.chat, values={'unknown': 1}))

    def test_enum_filters_before_provider_preference(self):
        offer = self.deployment('home-ollama-01')['offerings'][0]
        offer['domains']['tool_choice'] = ['auto']
        req = replace(self.chat, parameters=self.chat.parameters | {'tool_choice'},
                      values={'tool_choice': 'required'})
        self.assertEqual(self.choose(req)[0].provider, 'private-lab')

    def test_shared_group_counts_other_operations(self):
        self.r['capacity_groups']['home-shared'] = 1
        self.assertEqual(self.choose(inflight={'home-ollama-01.responses': 1})[0].provider,
                         'private-lab')

    def test_default_one_attempt(self):
        self.assertEqual(len(self.choose()), 1)

    def test_load_compares_fractions_after_order_and_pins(self):
        counts = {'home-ollama-01.chat': 1, 'private-vllm-01.chat': 1}
        self.deployment('home-ollama-01')['offerings'][0]['limits']['max_inflight'] = 2
        self.assertEqual(self.choose(inflight=counts)[0].provider, 'private-lab')
        for control in (dict(order=('home',)), dict(provider_pin='home'),
                        dict(deployment_pin='home-ollama-01')):
            self.assertEqual(self.choose(replace(self.chat, **control), inflight=counts)[0].provider, 'home')
        counts['private-vllm-01.chat'] = 3
        self.assertEqual(self.choose(inflight=counts)[0].provider, 'home')

    def test_busy_sibling_and_shared_node(self):
        counts = {'home-ollama-01.responses': 1}
        self.assertEqual(self.choose(inflight=counts)[0].provider, 'private-lab')
        self.deployment('private-vllm-01')['capacity_group'] = 'home-shared'
        self.assertEqual(self.choose(inflight=counts)[0].provider, 'private-lab')

    def test_explicit_fallback_plan_same_model(self):
        plan = self.choose(replace(self.chat, allow_fallbacks=True))
        self.assertEqual(len(plan), 2)
        self.assertEqual(len({c.model for c in plan}), 1)

    def test_provider_order(self):
        c = self.choose(replace(self.chat, order=('private-lab', 'home')))[0]
        self.assertEqual(c.deployment, 'private-vllm-01')

    def test_order_is_not_allowlist(self):
        self.deployment('private-vllm-01')['observed_state'] = 'unavailable'
        self.assertEqual(self.choose(replace(self.chat, order=('private-lab',)))[0].provider,
                         'home')

    def test_only_forbids_alternative(self):
        self.deployment('private-vllm-01')['observed_state'] = 'unavailable'
        self.err('no_eligible_offering', replace(self.chat, only=('private-lab',)))

    def test_ignore(self):
        self.assertEqual(self.choose(replace(self.chat, ignore=('home',)))[0].provider,
                         'private-lab')

    def test_provider_pin(self):
        self.assertEqual(self.choose(replace(self.chat, provider_pin='private-lab'))[0].provider,
                         'private-lab')

    def test_deployment_pin_disallows_switch(self):
        req = replace(self.chat, deployment_pin='home-ollama-01', allow_fallbacks=True)
        self.assertEqual(len(self.choose(req)), 1)
        self.deployment('home-ollama-01')['observed_state'] = 'unavailable'
        self.err('no_eligible_offering', req)

    def test_conflicting_headers_and_body(self):
        self.err('conflicting_provider_controls',
                 replace(self.chat, only=('home',), provider_pin='private-lab'))

    def test_conflicting_provider_deployment(self):
        self.err('conflicting_provider_controls',
                 replace(self.chat, provider_pin='home', deployment_pin='private-vllm-01'))

    def test_duplicate_provider_controls(self):
        self.err('duplicate_provider_control', replace(self.chat, order=('home', 'home')))

    def test_only_ignore_conflict(self):
        self.err('conflicting_provider_controls',
                 replace(self.chat, only=('home',), ignore=('home',)))

    def test_unknown_provider(self):
        self.err('invalid_provider_selection', replace(self.chat, only=('typo',)))

    def test_unknown_model(self):
        self.err('model_not_found', replace(self.chat, model='missing'))

    def test_unauthorized_model_indistinguishable_from_unknown(self):
        self.err('model_not_found', policy=replace(self.policy, models=frozenset()))

    def test_alias_does_not_bypass_exact_model_permissions(self):
        self.err('model_not_found', policy=replace(self.policy,
                                                  models=frozenset({'chat/default'})))

    def test_operation_scope(self):
        self.err('operation_forbidden', policy=replace(self.policy, operations=frozenset()))

    def test_key_provider_scope(self):
        self.assertEqual(self.choose(policy=replace(self.policy,
                                  providers=frozenset({'private-lab'})))[0].provider, 'private-lab')

    def test_client_cannot_enable_disallowed_fallbacks(self):
        self.err('fallback_policy_forbidden', replace(self.chat, allow_fallbacks=True),
                 replace(self.policy, allow_fallbacks=False))

    def test_parameter_dropping_rejected(self):
        self.err('parameter_dropping_forbidden', replace(self.chat, require_parameters=False))

    def test_unsupported_parameter_not_forwarded(self):
        self.err('no_eligible_offering', replace(self.chat,
                                  parameters=frozenset({'not_a_supported_parameter'})))

    def test_feature_filters_before_preference(self):
        c = self.choose(replace(self.chat, order=('home', 'private-lab'),
                                features=frozenset({'json_schema'})))[0]
        self.assertEqual(c.deployment, 'private-vllm-01')

    def test_profile_not_claimed_means_no_candidate(self):
        self.err('no_eligible_offering', replace(self.chat, profile='openai.responses.full.v1'))

    def test_unapproved_offer_excluded(self):
        self.deployment('home-ollama-01')['offerings'][0]['approved'] = False
        self.assertEqual(self.choose()[0].provider, 'private-lab')

    def test_disabled_cold_loading_draining_unknown_excluded(self):
        for state in ('cold', 'loading', 'draining', 'unknown', 'unavailable'):
            with self.subTest(state=state):
                self.deployment('home-ollama-01')['observed_state'] = state
                self.assertEqual(self.choose()[0].provider, 'private-lab')
        self.deployment('home-ollama-01')['observed_state'] = 'ready'
        self.deployment('home-ollama-01')['enabled'] = False
        self.assertEqual(self.choose()[0].provider, 'private-lab')

    def test_private_policy_rejects_external(self):
        req = Request('responses/external', 'llm.responses', 'openai.responses.stateless.v1')
        self.err('no_eligible_offering', req)
        self.assertEqual(self.choose(req, replace(self.policy, private_only=False))[0].provider,
                         'neuraldeep')

    def test_client_private_policy_only_tightens(self):
        req = Request('responses/external', 'llm.responses',
                      'openai.responses.stateless.v1', private_only=True)
        self.err('no_eligible_offering', req, replace(self.policy, private_only=False))

    def test_local_proxy_with_cloud_egress_is_not_private(self):
        self.r['providers'][0]['processing_chain_private'] = False
        self.assertEqual(self.choose()[0].provider, 'private-lab')

    def test_embeddings_wrong_expected_fingerprint_rejected(self):
        self.err('fingerprint_mismatch', Request('embed/text-r1', 'text.embed',
                   'openai.embeddings.v1', fingerprint='another-768-dimensional-space'))

    def test_corrupt_offering_fingerprint_never_selected(self):
        self.deployment('home-embed')['offerings'][0]['output_fingerprint'] = 'wrong'
        req = Request('embed/text-r1', 'text.embed', 'openai.embeddings.v1')
        self.assertEqual(self.choose(req)[0].deployment, 'private-embed')

    def test_capacity_snapshot_excludes_busy_offering(self):
        self.assertEqual(self.choose(inflight={'home-ollama-01.chat': 4})[0].provider,
                         'private-lab')

    def test_input_size_boundary(self):
        self.assertTrue(self.choose(replace(self.chat, input_bytes=8*1024*1024)))
        self.err('no_eligible_offering', replace(self.chat, input_bytes=8*1024*1024 + 1))

    def test_negative_input_size(self):
        self.err('invalid_input_size', replace(self.chat, input_bytes=-1))

    def test_two_stt_backends_same_model(self):
        req = Request('stt/default', 'audio.transcribe', 'openai.transcription.v1',
                      allow_fallbacks=True)
        self.assertEqual(len(self.choose(req)), 2)

    def test_no_silent_upgrade_to_different_stt_model(self):
        req = Request('stt/default', 'audio.transcribe', 'openai.transcription.v1',
                      features=frozenset({'diarization'}))
        self.err('no_eligible_offering', req)
        self.assertEqual(self.choose(replace(req, model='stt/quality'))[0].deployment,
                         'private-stt-quality')

    def test_new_modalities_use_same_selector(self):
        cases = [('tts/default', 'audio.speak', 'openai.speech.v1', 'home-stt-01'),
                 ('images/default', 'image.generate', 'openai.images.v1', 'private-images'),
                 ('images/default', 'image.edit', 'openai.images-edit.v1', 'private-images'),
                 ('music/default', 'music.generate', 'zato.music-job.v1', 'private-music'),
                 ('decisions/default', 'decision.evaluate', 'typesafe.evaluate.v1', 'home-decisions'),
                 ('embed/speaker-r1', 'audio.embed.speaker', 'zato.speaker-embeddings.v1', 'home-speaker')]
        for model, op, profile, expected in cases:
            with self.subTest(operation=op):
                self.assertEqual(self.choose(Request(model, op, profile))[0].deployment, expected)

    def test_json_generated_decision_scores_not_substituted(self):
        req = Request('decisions/default', 'decision.evaluate', 'typesafe.evaluate.v1',
                      features=frozenset({'llm_generated_probabilities'}))
        self.err('no_eligible_offering', req)

    def test_input_registry_not_mutated_by_selection(self):
        before = copy.deepcopy(self.r)
        self.choose()
        self.assertEqual(before, self.r)


class ReplayGateTests(unittest.TestCase):
    def check(self, **kw):
        base = dict(allow_fallbacks=True, attempts_used=1, max_attempts=2)
        base.update(kw)
        return safe_to_retry(**base)

    def test_proven_not_sent(self):
        self.assertTrue(self.check(request_not_sent=True))

    def test_ambiguous_acceptance_no_retry(self):
        self.assertFalse(self.check())

    def test_proven_rejection_before_acceptance(self):
        self.assertTrue(self.check(rejected_before_acceptance=True))

    def test_verified_shared_dedupe_domain(self):
        self.assertTrue(self.check(dedupe_domain_verified=True))

    def test_never_retry_committed_output(self):
        self.assertFalse(self.check(dedupe_domain_verified=True, downstream_committed=True))

    def test_respects_attempt_cap(self):
        self.assertFalse(self.check(request_not_sent=True, attempts_used=2))

    def test_respects_deadline(self):
        self.assertFalse(self.check(request_not_sent=True, deadline_remaining=False))

    def test_respects_fallback_disabled(self):
        self.assertFalse(self.check(request_not_sent=True, allow_fallbacks=False))

    def test_invalid_attempt_counter(self):
        with self.assertRaises(ValueError):
            self.check(attempts_used=0)


if __name__ == '__main__':
    unittest.main()
