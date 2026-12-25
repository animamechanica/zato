//! Pure routing decisions for both operator previews and the data listener.
//! The ordered candidate list alone never authorizes a retry.
use crate::registry::{DECISION, Deployment, Domain, Model, Offer, Registry, SPEAKER};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gateway: bool,
    pub operations: Vec<String>,
    pub models: Vec<String>,
    pub providers: Vec<String>,
    pub private_only: bool,
    pub allow_fallbacks: bool,
    pub max_inflight: usize,
}

#[derive(Default, Deserialize, Serialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Controls {
    pub only: Vec<String>,
    pub ignore: Vec<String>,
    pub order: Vec<String>,
    pub allow_fallbacks: bool,
    pub require_parameters: Option<bool>,
}

#[derive(Default, Deserialize, Clone)]
pub struct Request {
    #[serde(skip)]
    pub background: bool,
    #[serde(skip)]
    pub audio_ms: Option<u64>,
    #[serde(skip)]
    pub affinity: Option<String>,
    #[serde(skip)]
    pub hops: Vec<uuid::Uuid>,
    pub model: String,
    pub operation: String,
    pub profile: String,
    pub parameters: BTreeSet<String>,
    pub values: BTreeMap<String, Value>,
    pub features: BTreeSet<String>,
    pub input_bytes: i64,
    pub input_chars: Option<usize>,
    pub fingerprint: Option<String>,
    pub provider_pin: Option<String>,
    pub deployment_pin: Option<String>,
    pub private_only: bool,
    #[serde(flatten)]
    pub controls: Controls,
}

impl Request {
    pub fn diarized(&self) -> bool {
        self.operation == "audio.transcribe"
            && (self.features.contains("diarization")
                || self
                    .values
                    .get("response_format")
                    .is_some_and(|v| v == "diarized_json"))
    }
}

#[derive(Default)]
pub struct Observations {
    pub missing: HashSet<String>,
    pub reserved: HashSet<String>,
    pub owner_busy: HashSet<String>,
    pub groups: HashMap<String, usize>,
    pub nodes: HashMap<String, usize>,
    pub node_limits: HashMap<String, usize>,
    pub states: HashMap<String, String>,
    pub inflight: HashMap<String, usize>,
    pub last_selected: HashMap<String, std::time::Instant>,
}

pub struct Candidate<'a> {
    pub deployment: &'a Deployment,
    pub offer: &'a Offer,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Rejection {
    pub offering: String,
    pub reason: &'static str,
}

pub struct Selection<'a> {
    pub candidates: Vec<Candidate<'a>>,
    pub rejected: Vec<Rejection>,
}

impl Selection<'_> {
    pub fn preview(&self) -> Value {
        json!({"selected":self.candidates.first().map(|c|&c.offer.id),"rejected":self.rejected})
    }
}

fn check_controls<'a>(
    r: &'a Registry,
    q: &'a Request,
    p: &Policy,
) -> Result<(&'a Model, Option<&'a String>), &'static str> {
    let (model, prefix) = r.resolve_model(&q.model).ok_or("model_not_found")?;
    if let (Some(a), Some(b)) = (prefix, &q.provider_pin)
        && a != b
    {
        return Err("conflicting_provider_controls");
    }
    let pin = prefix.or(q.provider_pin.as_ref());
    let c = &q.controls;
    if c.require_parameters == Some(false) {
        return Err("parameter_dropping_forbidden");
    }
    if q.values.keys().any(|k| !q.parameters.contains(k)) {
        return Err("undeclared_parameter_value");
    }
    if q.input_bytes < 0 {
        return Err("invalid_input_size");
    }
    for list in [&c.only, &c.ignore, &c.order] {
        if list.iter().collect::<HashSet<_>>().len() != list.len() {
            return Err("duplicate_provider_control");
        }
    }
    if c.only.iter().any(|id| c.ignore.contains(id))
        || pin
            .is_some_and(|id| (!c.only.is_empty() && !c.only.contains(id)) || c.ignore.contains(id))
    {
        return Err("conflicting_provider_controls");
    }
    if c.allow_fallbacks && !p.allow_fallbacks {
        return Err("fallback_policy_forbidden");
    }
    if !p.models.contains(&model.id) {
        return Err("model_not_found");
    }
    if !p.operations.contains(&q.operation) {
        return Err("operation_forbidden");
    }
    if !model.operations.contains(&q.operation) {
        return Err("operation_unsupported");
    }
    if q.fingerprint.is_some() && q.fingerprint != model.output_fingerprint {
        return Err("fingerprint_mismatch");
    }
    if let (Some(provider), Some(deployment)) = (pin, &q.deployment_pin)
        && r.deployment(deployment)
            .is_some_and(|d| d.provider != *provider)
    {
        return Err("conflicting_provider_controls");
    }
    if c.only
        .iter()
        .chain(&c.ignore)
        .chain(&c.order)
        .chain(pin)
        .any(|id| r.provider(id).is_none())
    {
        return Err("invalid_provider_selection");
    }
    Ok((model, pin))
}

fn domain_support(o: &Offer, q: &Request) -> bool {
    o.domains.iter().all(|(name, domain)| {
        if !q.parameters.contains(name) {
            // The transcription endpoint defaults to JSON. Some recognizers
            // accept only explicitly requested speaker-labelled transcripts.
            if q.operation == "audio.transcribe"
                && name == "response_format"
                && let Domain::Enum(options) = domain
            {
                return options.iter().any(|v| v == "json");
            }
            return true;
        }
        let Some(value) = q.values.get(name) else {
            return false;
        };
        match domain {
            Domain::Range { min, max } => {
                value.as_i64().is_some_and(|v| (*min..=*max).contains(&v))
            }
            Domain::Enum(options) => options.iter().any(|v| value == v),
        }
    })
}

pub fn select<'a>(
    r: &'a Registry,
    q: &Request,
    p: &Policy,
    obs: &Observations,
    allow_fixture: bool,
) -> Result<Selection<'a>, &'static str> {
    let mut plan = rank(r, q, p, obs, allow_fixture)?;
    truncate(&mut plan, q);
    Ok(plan)
}

fn truncate(plan: &mut Selection<'_>, q: &Request) {
    if !q.controls.allow_fallbacks || q.deployment_pin.is_some() {
        plan.candidates.truncate(1);
    }
}

/// On success the live dispatcher only needs the exact profile. On failure
/// retain all original rejection reasons, including other closed profiles.
pub fn dispatch<'a>(
    r: &'a Registry,
    q: &Request,
    p: &Policy,
    obs: &Observations,
) -> Result<Selection<'a>, &'static str> {
    let mut plan = rank_inner(r, q, p, obs, false, true)?;
    if plan.candidates.is_empty() {
        return select(r, q, p, obs, false);
    }
    truncate(&mut plan, q);
    Ok(plan)
}

/// All compatible offerings for diagnostics. Never authorizes retry.
pub fn rank<'a>(
    r: &'a Registry,
    q: &Request,
    p: &Policy,
    obs: &Observations,
    allow_fixture: bool,
) -> Result<Selection<'a>, &'static str> {
    rank_inner(r, q, p, obs, allow_fixture, false)
}

fn rank_inner<'a>(
    r: &'a Registry,
    q: &Request,
    p: &Policy,
    obs: &Observations,
    allow_fixture: bool,
    exact: bool,
) -> Result<Selection<'a>, &'static str> {
    if r.fixture_only && !allow_fixture {
        return Err("fixture_registry_forbidden");
    }
    let (model, pin) = check_controls(r, q, p)?;
    let id = &model.id;
    let fingerprint = &model.output_fingerprint;
    let c = &q.controls;
    let count = |o: &Offer| obs.inflight.get(&o.id).copied().unwrap_or_default();
    // Both preview and dispatch must enforce these even for an unrestricted key.
    let required = if q.operation == SPEAKER {
        Some("float")
    } else if q.operation == DECISION && q.profile == "zato.decisions.v1" {
        Some("native_scores")
    } else if q.operation == "image.generate" {
        Some("base64")
    } else if q.operation == "music.generate" {
        Some("durable_jobs")
    } else if q.diarized() {
        Some("diarization")
    } else {
        None
    };
    // Snapshots may only provide per-offer counts. Derive missing totals
    // from active reservations, including unrelated models on the same GPU.
    let mut groups = HashMap::new();
    let mut nodes = HashMap::new();
    for (offer, used) in &obs.inflight {
        if let Some((d, _)) = r.offer(offer) {
            if !obs.groups.contains_key(&d.capacity_group) {
                *groups.entry(&d.capacity_group).or_insert(0usize) += used;
            }
            if !obs.nodes.contains_key(&d.id) {
                *nodes.entry(&d.id).or_insert(0usize) += used;
            }
        }
    }
    let group_usage = |d: &Deployment| {
        let group = &d.capacity_group;
        let used = obs
            .groups
            .get(group)
            .or_else(|| groups.get(group))
            .copied()
            .unwrap_or_default();
        let mut limit = r.capacity_groups.get(group).copied().unwrap_or_default();
        if limit > 1 && obs.reserved.contains(group) && !obs.owner_busy.contains(group) {
            limit -= 1;
        }
        (used, limit)
    };
    let mut candidates = Vec::new();
    let mut rejected = Vec::new();
    let route = exact.then_some((q.operation.as_str(), q.profile.as_str()));
    for (d, o) in r.offerings(id, route) {
        if o.operation != q.operation {
            continue;
        }
        let pid = &d.provider;
        let provider = r.provider(pid).ok_or("invalid_provider_selection")?;
        let (shared, capacity) = group_usage(d);
        let group_full = shared >= capacity;
        let node_full = obs
            .node_limits
            .get(&d.id)
            .is_some_and(|limit| obs.nodes.get(&d.id).copied().unwrap_or_default() >= *limit);
        let state = if r.fixture_only {
            d.observed_state.as_deref()
        } else {
            obs.states.get(&d.id).map(String::as_str)
        };
        let reason = if !p.providers.contains(pid) {
            "provider_policy"
        } else if !c.only.is_empty() && !c.only.contains(pid) {
            "provider_only"
        } else if c.ignore.contains(pid) {
            "provider_ignore"
        } else if pin.is_some_and(|v| v != pid) {
            "provider_pin"
        } else if q.deployment_pin.as_ref().is_some_and(|v| *v != d.id) {
            "deployment_pin"
        } else if (p.private_only
            || q.private_only
            || crate::registry::private_audio(&q.operation, &q.profile)
            || q.diarized())
            && (provider.data_policy != "private" || !provider.processing_chain_private)
        {
            "privacy_chain"
        } else if !d.enabled || !o.approved {
            "not_approved_or_enabled"
        } else if obs.missing.contains(&o.id) {
            "model_missing"
        } else if state == Some("closed") {
            "outside_hours"
        } else if state != Some("ready") {
            "not_ready"
        } else if o.profile != q.profile {
            "profile"
        } else if q.parameters.iter().any(|k| !o.parameters.contains(k)) {
            "parameters"
        } else if !domain_support(o, q) {
            "parameter_value"
        } else if q.features.iter().any(|k| !o.features.contains(k))
            || required.is_some_and(|feature| !o.features.iter().any(|s| s == feature))
        {
            "features"
        } else if o.output_fingerprint != *fingerprint {
            "fingerprint"
        } else if q
            .audio_ms
            .zip(o.limits.max_audio_seconds)
            .is_some_and(|(ms, cap)| ms > u64::from(cap) * 1000)
            || q.input_bytes as u64 > o.limits.max_input_bytes
            || q.input_chars
                .zip(o.limits.max_input_chars)
                .is_some_and(|(n, max)| n > max)
        {
            "input_size"
        } else if group_full {
            "group_capacity"
        } else if node_full {
            "node_capacity"
        } else if count(o) >= o.limits.max_inflight {
            "capacity"
        } else {
            candidates.push(Candidate {
                deployment: d,
                offer: o,
            });
            continue;
        };
        rejected.push(Rejection {
            offering: o.id.clone(),
            reason,
        });
    }
    let ranks: HashMap<_, _> = c.order.iter().enumerate().map(|(i, id)| (id, i)).collect();
    // Eligible limits are bounded by the group (at most 65535 slots).
    // 32 fractional bits distinguish all such ratios, including exact ties.
    let load = |used: usize, slots: usize| ((used as u64) << 32) / slots as u64;
    candidates.sort_by_cached_key(|item| {
        let d = item.deployment;
        let balance = q.affinity.is_none().then(|| {
            let (shared, capacity) = group_usage(d);
            let used = obs
                .nodes
                .get(&d.id)
                .or_else(|| nodes.get(&d.id))
                .copied()
                .unwrap_or_default();
            let slots = obs
                .node_limits
                .get(&d.id)
                .copied()
                .unwrap_or(capacity)
                .min(capacity);
            let node = load(used, slots).max(load(
                count(item.offer),
                item.offer.limits.max_inflight.min(slots),
            ));
            // A common GPU bottleneck must not mask a less busy sibling.
            (
                node.max(load(shared, capacity)),
                node,
                obs.last_selected.get(&d.id),
            )
        });
        (
            ranks.get(&d.provider).copied().unwrap_or(c.order.len()),
            balance,
            &d.provider,
            q.affinity
                .as_ref()
                .map(|seed| hmac_sha256::Hash::hash(format!("{seed}:{}", d.id).as_bytes())),
            &d.id,
            &item.offer.id,
        )
    });
    Ok(Selection {
        candidates,
        rejected,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    pub offline: Option<String>,
    pub busy_group: Option<String>,
    pub key_id: String,
    pub model: String,
    pub operation: String,
    pub profile: String,
    pub parameters: BTreeMap<String, Value>,
    pub features: BTreeSet<String>,
    pub input_bytes: i64,
    pub input_chars: Option<usize>,
    pub fingerprint: Option<String>,
}

impl Preview {
    pub fn requirements(self) -> Request {
        Request {
            model: self.model,
            operation: self.operation,
            profile: self.profile,
            parameters: self.parameters.keys().cloned().collect(),
            values: self.parameters,
            features: self.features,
            input_bytes: self.input_bytes,
            input_chars: self.input_chars,
            fingerprint: self.fingerprint,
            ..Default::default()
        }
    }
}

impl Policy {
    pub fn valid(&self) -> bool {
        static CONTRACT: std::sync::LazyLock<jsonschema::Validator> =
            std::sync::LazyLock::new(|| {
                crate::registry::schema(include_str!("../docs/ZATO/schemas/key-policy.schema.json"))
            });
        CONTRACT.is_valid(&json!(self))
    }
}
