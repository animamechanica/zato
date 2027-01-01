//! The router captures one immutable revision per request. Old streams keep
//! their permits through hot swaps, including permits for a shared GPU.
use crate::{
    admin,
    health::{Probe, Verdict},
    http::{self, Fault, INVALID, UNAVAILABLE},
    telemetry,
    transport::{Origins, Upstream},
};
use axum::serve::ListenerExt;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, Weak},
    time::Duration,
};
use tokio::net::TcpListener;
pub(crate) mod buffer;
mod groups;
mod overlap;
#[cfg(unix)]
pub(crate) mod upgrade;
use overlap::{Counts, Overlap, count, merge};
use zato::{
    auth::{Activation, Identity, Mutation, NodeSettings, Store},
    registry::{Bundle, TokenHints},
    selection::{self, Candidate, Observations, Request},
    usage::Recent,
};

pub type Shared = Arc<Server>;

#[derive(Clone)]
pub struct Runtime {
    pub(crate) current: Arc<RwLock<Shared>>,
    pub root: Arc<PathBuf>,
    pub(crate) writer: Arc<tokio::sync::Mutex<()>>,
    base_rules: Arc<crate::sharing::Sharing>,
}

impl axum::extract::FromRef<Runtime> for Shared {
    fn from_ref(r: &Runtime) -> Self {
        r.current.read().unwrap().clone()
    }
}

pub struct Prepared {
    rules: Arc<crate::sharing::Sharing>,
    pub bundle: Arc<Bundle>,
    upstreams: Arc<HashMap<String, Upstream>>,
}

// Activating a model switch must not make unrelated routes briefly unavailable.
// Compare the entire contract, including health paths and provider policies.
fn model_switch_only(before: &Bundle, after: &Bundle) -> bool {
    let mut expected = None;
    for (i, (old, new)) in before
        .registry
        .deployments
        .iter()
        .zip(&after.registry.deployments)
        .enumerate()
    {
        if old.disabled_models == new.disabled_models {
            continue;
        }
        let doc = expected.get_or_insert_with(|| before.document.clone());
        let row = &mut doc["registry.yaml"]["deployments"][i];
        if let Some(value) =
            after.document["registry.yaml"]["deployments"][i].get("disabled_models")
        {
            row["disabled_models"] = value.clone();
        } else if let Some(node) = row.as_object_mut() {
            node.remove("disabled_models");
        }
    }
    expected.as_ref() == Some(&after.document)
}

impl Prepared {
    pub fn transition(
        &self,
        old: &Shared,
        confirmation: Option<String>,
    ) -> Result<(Activation, zato::auth::Publication), Fault> {
        let rollback = old.activation.previous_digest.as_ref() == Some(&self.bundle.digest);
        let mut state = Activation {
            credentials: old.activation.credentials.clone(),
            previous_digest: if self.bundle.digest == old.bundle.digest {
                old.activation.previous_digest.clone()
            } else {
                Some(old.bundle.digest.clone())
            },
            ..Default::default()
        };
        let mut resets = Vec::new();
        let before = &old.bundle.registry;
        let after = &self.bundle.registry;
        for d in &before.deployments {
            let settings = old.activation.settings.get(&d.id);
            let drained = old.activation.drained.contains(&d.id);
            let replacement = after
                .deployment(&d.id)
                .filter(|new| self.upstreams.contains_key(&new.id));
            let same = replacement.is_some_and(|new| {
                new.provider == d.provider
                    && new.base_url == d.base_url
                    && new.app == d.app
                    && new.auth.mode == d.auth.mode
                    && new.auth.reference == d.auth.reference
                    && old.upstreams.get(&d.id).is_some_and(|old_up| {
                        old_up.peer == self.upstreams[&d.id].peer
                            && old_up.job_credential_tag(&old.store)
                                == self.upstreams[&d.id].job_credential_tag(&old.store)
                    })
            });
            if !same || settings.is_some_and(|v| !valid_settings(&self.bundle, &d.id, v)) {
                if drained || settings.is_some() || replacement.is_some() {
                    resets.push(d.id.clone());
                }
                continue;
            }
            if let Some(mode) = old.activation.discovery.get(&d.id) {
                use zato::auth::DiscoveryMode;
                let next_mode = if *mode == DiscoveryMode::Auto
                    && rollback
                    && replacement.is_some_and(|new| {
                        new.offerings.iter().any(|o| {
                            !d.offerings.iter().any(|prev| {
                                prev.id == o.id && prev.upstream_model == o.upstream_model
                            })
                        })
                    }) {
                    DiscoveryMode::Notify
                } else {
                    *mode
                };
                state.discovery.insert(d.id.clone(), next_mode);
            }
            if drained {
                state.drained.push(d.id.clone());
            }
            if let Some(value) = settings {
                state.settings.insert(d.id.clone(), value.clone());
            }
        }
        for (group, owner) in &old.activation.reserve_for {
            if after.capacity_groups.contains_key(group) {
                state.reserve_for.insert(group.clone(), owner.clone());
            }
        }
        let mut owners = std::collections::BTreeSet::new();
        for deployment in after.deployments.iter().filter(|d| d.enabled) {
            for offer in deployment
                .offerings
                .iter()
                .filter(|o| o.approved && o.features.iter().any(|f| f == "durable_jobs"))
            {
                let owner = crate::resources::binding_owner(
                    &self.bundle,
                    &self.upstreams,
                    &old.store,
                    &Candidate { deployment, offer },
                )?;
                owners.insert(owner);
            }
        }
        Ok((
            state,
            zato::auth::Publication {
                previous: old.bundle.clone(),
                resets,
                owners,
                confirmation,
            },
        ))
    }
}

pub struct Server {
    pub gateway_id: uuid::Uuid,
    pub bundle: Arc<Bundle>,
    pub sharing: Arc<crate::sharing::Sharing>,
    pub rules: Arc<crate::sharing::Sharing>,
    pub store: Store,
    pub revision: i64,
    pub recent: Recent,
    pub upstreams: Arc<HashMap<String, Upstream>>,
    pub activation: Activation,
    pub data_port: u16,
    pub discovery: Arc<crate::discovery::Cache>,
    live: Arc<Mutex<Live>>,
}

#[derive(Default)]
struct Live {
    counts: Counts,
    moving: std::collections::BTreeSet<String>,
    pair: Option<Overlap>,
    background: bool,
    retired: bool,
    revision: i64,
    streams: HashMap<uuid::Uuid, (String, tokio::sync::watch::Sender<bool>)>,
    probes: HashMap<String, Probe>,
    telemetry: HashMap<String, Arc<telemetry::Sample>>,
}

enum Scope {
    Global,
    Buffer(buffer::Pool, usize),
    Key(String, String),
    Offer(String, String, String, bool),
}
pub struct Permit {
    server: Shared,
    scope: Scope,
    sse: bool,
    trial: bool,
}

impl Permit {
    pub fn ready(&self) -> bool {
        let Scope::Offer(_, node, ..) = &self.scope else {
            return false;
        };
        self.server.ready_for(node, self.trial)
    }

    pub fn report(&self, verdict: Verdict, elapsed: Duration) {
        let Scope::Offer(offer, node, ..) = &self.scope else {
            return;
        };
        let mut live = self.server.live.lock().unwrap();
        if live.revision == self.server.revision
            && let Some(p) = live.probes.get_mut(node)
        {
            p.inference(offer, self.sse, self.trial, verdict, elapsed);
        }
    }
}

fn release(counts: &mut HashMap<String, usize>, id: &str) {
    let n = counts.get_mut(id).unwrap();
    *n -= 1;
    if *n == 0 {
        counts.remove(id);
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        let mut live = self.server.live.lock().unwrap();
        self.scope.release(&mut live);
        let _ = live.publish();
    }
}

impl Scope {
    fn release(&self, live: &mut Live) {
        match self {
            Scope::Global => live.counts.global -= 1,
            Scope::Buffer(pool, bytes) => live.counts.buffers[*pool as usize] -= bytes,
            Scope::Key(id, t) => {
                release(&mut live.counts.keys, id);
                release(&mut live.counts.tenants, t);
            }
            Scope::Offer(id, node, group, owner) => {
                if *owner {
                    release(&mut live.counts.owners, group);
                }
                release(&mut live.counts.offers, id);
                release(&mut live.counts.nodes, node);
                release(&mut live.counts.groups, group);
            }
        }
    }
}

impl Server {
    pub fn global_permit(self: &Shared) -> Result<Permit, Fault> {
        let mut live = self.live.lock().unwrap();
        let peer = live.acquire()?;
        if live.counts.global + peer.as_ref().map_or(0, |(_, c)| c.global) >= 64 {
            return Err(UNAVAILABLE);
        }
        live.counts.global += 1;
        self.permit(&mut live, Scope::Global)
    }

    fn permit(self: &Shared, live: &mut Live, scope: Scope) -> Result<Permit, Fault> {
        if let Err(err) = live.publish() {
            scope.release(live);
            return Err(err);
        }
        Ok(Permit {
            server: self.clone(),
            scope,
            sse: false,
            trial: false,
        })
    }

    fn observations(
        &self,
        live: &Live,
        peer: Option<&Counts>,
        request: Option<&Request>,
    ) -> Observations {
        // Only clone health state for the requested model on the data path.
        // Capacity counts must include other models and draining workers.
        let mut result = Observations {
            owner_busy: live.counts.owners.keys().cloned().collect(),
            inflight: live.counts.offers.clone(),
            nodes: live.counts.nodes.clone(),
            groups: live.counts.groups.clone(),
            ..Default::default()
        };
        let mut observe = |id: &String, probe: &Probe| {
            result.states.insert(id.clone(), probe.state().to_owned());
            if let Some(at) = probe.last_selected {
                result.last_selected.insert(id.clone(), at);
            }
            if let Some(settings) = self.activation.settings.get(id) {
                result.node_limits.insert(id.clone(), settings.max_inflight);
            }
        };
        if let Some(q) = request {
            let r = &self.bundle.registry;
            if let Some((model, _)) = r.resolve_model(&q.model) {
                let mut last = None;
                for (d, o) in r.offerings(&model.id, None) {
                    if o.operation == q.operation && last != Some(&d.id) {
                        if let Some(probe) = live.probes.get(&d.id) {
                            observe(&d.id, probe);
                        }
                        last = Some(&d.id);
                    }
                }
            }
        } else {
            for (id, probe) in &live.probes {
                observe(id, probe);
            }
        }
        result.missing = self.discovery.missing_for(request.map(|_| &result.states));
        for id in self.activation.drained.iter().chain(&live.moving) {
            if request.is_none() || result.states.contains_key(id) {
                result.states.insert(id.clone(), "draining".into());
            }
        }
        if let Some(peer) = peer {
            merge(&mut result.inflight, &peer.offers);
            merge(&mut result.nodes, &peer.nodes);
            merge(&mut result.groups, &peer.groups);
            result.owner_busy.extend(peer.owners.keys().cloned());
        }
        result
    }

    pub fn realtime(&self, group: &str, filters: &BTreeMap<String, String>) -> serde_json::Value {
        let live = self.live.lock().unwrap();
        let other = live
            .pair
            .as_ref()
            .and_then(|p| p.read().ok())
            .unwrap_or_default();
        let mut groups = BTreeMap::new();
        let mut total = 0;
        for labels in live.counts.realtime.values().chain(other.realtime.values()) {
            if filters.iter().all(|(k, v)| labels.get(k) == Some(v)) {
                total += 1;
                if let Some(name) = labels.get(group) {
                    *groups.entry(name).or_insert(0) += 1;
                }
            }
        }
        json!({"total":total,"groups":groups})
    }
    pub fn streams(&self) -> Vec<serde_json::Value> {
        let live = self.live.lock().unwrap();
        let mut rows: Vec<_> = live
            .streams
            .iter()
            .map(|(id, (key, _))| json!({"id":id.to_string(),"key_id":key}))
            .collect();
        if let Some(peer) = live.pair.as_ref().and_then(|p| p.read().ok()) {
            rows.extend(
                peer.streams
                    .into_iter()
                    .map(|(id, key)| json!({"id":id,"key_id":key})),
            );
        }
        rows
    }
    pub fn stop_request(&self, id: uuid::Uuid) -> bool {
        if self.recent.stop(id) {
            return true;
        }
        let live = self.live.lock().unwrap();
        if let Some((_, tx)) = live.streams.get(&id) {
            return tx.send(true).is_ok();
        }
        live.pair.as_ref().is_some_and(|p| p.stop_one(id))
    }
    pub fn stop_streams(&self, key: &str) -> usize {
        let live = self.live.lock().unwrap();
        live.streams
            .values()
            .filter(|(k, tx)| k == key && tx.send(true).is_ok())
            .count()
            + live.pair.as_ref().map_or(0, |p| p.stop(key))
    }
    pub fn snapshot(&self) -> Observations {
        let live = self.live.lock().unwrap();
        let peer = live.pair.as_ref().and_then(|p| p.read().ok());
        self.observations(&live, peer.as_ref(), None)
    }

    pub fn probe(&self, id: &str) -> Option<Probe> {
        let live = self.live.lock().unwrap();
        if live.revision != self.revision {
            return None;
        }
        live.probes.get(id).cloned()
    }

    // A replacement connection or node credential starts a distinct history.
    // The operator-visible deployment ID alone is not a stable identity.
    pub fn telemetry_scope(&self, id: &str) -> String {
        let scope = &self.upstreams[id].credential_scope;
        match self.activation.credentials.get(scope) {
            Some(version) => format!("{scope}.{version}"),
            None => scope.clone(),
        }
    }

    pub fn telemetry(&self, id: &str) -> Option<serde_json::Value> {
        let live = self.live.lock().unwrap();
        if self.revision != live.revision {
            return None;
        }
        let sample = live.telemetry.get(id)?.clone();
        drop(live);
        sample.view()
    }

    pub fn ready(&self, id: &str) -> bool {
        self.ready_for(id, false)
    }

    fn ready_for(&self, id: &str, trial: bool) -> bool {
        let live = self.live.lock().unwrap();
        let now = crate::sharing::now();
        self.sharing.next(id, now) == Some(now)
            && self.revision == live.revision
            && !self.activation.drained.iter().any(|d| d == id)
            && live
                .probes
                .get(id)
                .is_some_and(|p| p.transport_state() == "ready" && (trial || !p.blocked()))
    }

    pub fn response(&self, id: &str, status: u16) {
        let mut live = self.live.lock().unwrap();
        if self.revision == live.revision
            && let Some(p) = live.probes.get_mut(id)
        {
            p.response(status);
        }
    }

    pub fn admit(self: &Shared, identity: &Identity) -> Result<Permit, Fault> {
        let mut live = self.live.lock().unwrap();
        let peer = live.acquire()?;
        let tenant = &identity.tenant_id;
        let key = &identity.key_id;
        if let Some(max) = self.sharing.tenants.get(tenant).and_then(|t| t.parallel)
            && count(&live.counts.tenants, tenant)
                + peer.as_ref().map_or(0, |(_, c)| count(&c.tenants, tenant))
                >= max
        {
            return Err(Fault(429, "tenant_limit"));
        }
        if count(&live.counts.keys, key) + peer.as_ref().map_or(0, |(_, c)| count(&c.keys, key))
            >= identity.policy.max_inflight
        {
            return Err(Fault(429, "key_limit"));
        }
        *live.counts.keys.entry(key.clone()).or_default() += 1;
        *live.counts.tenants.entry(tenant.clone()).or_default() += 1;
        self.permit(&mut live, Scope::Key(key.clone(), tenant.clone()))
    }

    pub fn reserve<'a>(
        self: &'a Shared,
        q: &Request,
        identity: &Identity,
        skip: Option<&str>,
        trace: &mut zato::usage::Trace,
    ) -> Result<(Candidate<'a>, Permit), Fault> {
        let start = std::time::Instant::now();
        let selected = self.reserve_inner(q, identity, skip, false, Some(&mut trace.diagnostics));
        if selected.is_err()
            && skip.is_none()
            && !trace.diagnostics.rejected.is_empty()
            && let Some((model, _)) = self.bundle.registry.resolve_model(&q.model)
        {
            trace.requested(&q.model, &model.id, q.input_bytes as usize);
        }
        trace.diagnostics.add("routing", start.elapsed());
        selected
    }

    pub fn reserve_check<'a>(
        self: &'a Shared,
        q: &Request,
        identity: &Identity,
    ) -> Result<(Candidate<'a>, Permit), Fault> {
        self.reserve_inner(q, identity, None, true, None)
    }

    fn reserve_inner<'a>(
        self: &'a Shared,
        q: &Request,
        identity: &Identity,
        skip: Option<&str>,
        explicit: bool,
        diagnostics: Option<&mut zato::usage::Diagnostics>,
    ) -> Result<(Candidate<'a>, Permit), Fault> {
        let mut live = self.live.lock().unwrap();
        if self.revision != live.revision {
            if let Some(diag) = diagnostics {
                diag.failure = Some("config_changed");
            }
            return Err(UNAVAILABLE);
        }
        let peer = live.acquire()?;
        let mut obs = self.observations(&live, peer.as_ref().map(|(_, c)| c), Some(q));
        let sse = q.features.contains("sse");
        // A quarantined node gets one trial of the affected contract only.
        // Admission and claim run under the same lock, including peer counts.
        for (node, state) in &mut obs.states {
            if state != "unavailable" || count(&obs.nodes, node) != 0 {
                continue;
            }
            let Some(probe) = live.probes.get(node).filter(|p| p.blocked()) else {
                continue;
            };
            let Some(d) = self.bundle.registry.deployment(node) else {
                continue;
            };
            for o in &d.offerings {
                if probe.trial(&o.id, sse, explicit) {
                    *state = "ready".into();
                } else {
                    obs.missing.insert(o.id.clone());
                }
            }
        }
        self.sharing
            .apply(&mut obs, &identity.tenant_id, crate::sharing::now());
        let plan = selection::dispatch(&self.bundle.registry, q, &identity.policy, &obs)
            .map_err(http::policy_error)?;
        let Some(target) = plan
            .candidates
            .into_iter()
            .find(|c| Some(c.deployment.id.as_str()) != skip)
        else {
            if let Some(diag) = diagnostics {
                if skip.is_some() {
                    diag.failure = Some("connect_failed");
                }
                for r in &plan.rejected {
                    let Some((node, _)) = self.bundle.registry.offer(&r.offering) else {
                        continue;
                    };
                    let reason = match r.reason {
                        "not_ready"
                            if obs.states.get(&node.id).is_some_and(|s| s == "draining") =>
                        {
                            "draining"
                        }
                        "not_ready" => live
                            .probes
                            .get(&node.id)
                            .map_or("not_ready", Probe::unavailable_reason),
                        other => other,
                    };
                    let item = (reason, node.id.clone());
                    if !diag.rejected.contains(&item) {
                        diag.rejected.push(item);
                    }
                    if diag.rejected.len() == 8 {
                        break;
                    }
                }
            }
            if skip.is_some() {
                return Err(http::UPSTREAM);
            }
            if plan.rejected.iter().any(|r| r.reason == "input_size") {
                return Err(http::TOO_LARGE);
            }
            if q.features.contains("sse") {
                let mut plain = q.clone();
                plain.features.remove("sse");
                for key in ["stream", "stream_options"] {
                    plain.parameters.remove(key);
                    plain.values.remove(key);
                }
                if selection::dispatch(&self.bundle.registry, &plain, &identity.policy, &obs)
                    .is_ok_and(|plan| !plan.candidates.is_empty())
                {
                    return Err(Fault(400, "stream_unsupported"));
                }
            }
            if q.operation == zato::registry::CHAT
                && q.features.iter().any(|f| crate::chat::media::is_media(f))
                && plan
                    .rejected
                    .iter()
                    .any(|r| matches!(r.reason, "features" | "parameters"))
            {
                return Err(Fault(400, "media_unsupported"));
            }
            if plan
                .rejected
                .iter()
                .any(|r| matches!(r.reason, "parameters" | "parameter_value" | "features"))
            {
                return Err(INVALID);
            }
            if plan.rejected.iter().any(|r| r.reason == "outside_hours") {
                return Err(Fault(503, "outside_hours"));
            }
            return Err(UNAVAILABLE);
        };
        let mut permit = self.claim(&mut live, &target, Some(&identity.tenant_id))?;
        permit.sse = sse;
        if let Some(probe) = live.probes.get_mut(&target.deployment.id) {
            permit.trial = probe.blocked();
            if !explicit && q.affinity.is_none() && q.deployment_pin.is_none() {
                probe.last_selected = Some(std::time::Instant::now());
            }
        }
        Ok((target, permit))
    }

    // Drain blocks new work. Existing resources can still be collected or
    // cancelled at their exact owner, with the same admission limits.
    pub fn owner_permit(self: &Shared, target: &Candidate<'_>) -> Result<Permit, Fault> {
        let mut live = self.live.lock().unwrap();
        let d = target.deployment;
        let o = target.offer;
        let peer = live.acquire()?;
        let peer = peer.as_ref().map(|(_, c)| c);
        let node_full = self.activation.settings.get(&d.id).is_some_and(|settings| {
            count(&live.counts.nodes, &d.id) + peer.map_or(0, |c| count(&c.nodes, &d.id))
                >= settings.max_inflight
        });
        if self.revision != live.revision
            || node_full
            || live.probes.get(&d.id).is_none_or(|p| p.state() != "ready")
            || count(&live.counts.offers, &o.id) + peer.map_or(0, |c| count(&c.offers, &o.id))
                >= o.limits.max_inflight
            || count(&live.counts.groups, &d.capacity_group)
                + peer.map_or(0, |c| count(&c.groups, &d.capacity_group))
                >= self.bundle.registry.capacity_groups[&d.capacity_group]
        {
            return Err(Fault(503, "owner_unavailable"));
        }
        self.claim(&mut live, target, None)
    }

    fn claim(
        self: &Shared,
        live: &mut Live,
        target: &Candidate<'_>,
        tenant: Option<&String>,
    ) -> Result<Permit, Fault> {
        if live.moving.contains(&target.deployment.id) {
            return Err(UNAVAILABLE);
        }
        let id = target.offer.id.clone();
        let node = target.deployment.id.clone();
        let group = target.deployment.capacity_group.clone();
        *live.counts.offers.entry(id.clone()).or_default() += 1;
        *live.counts.nodes.entry(node.clone()).or_default() += 1;
        *live.counts.groups.entry(group.clone()).or_default() += 1;
        let owner = tenant.is_some_and(|t| self.sharing.reserve_for.get(&group) == Some(t));
        if owner {
            *live.counts.owners.entry(group.clone()).or_default() += 1;
        }
        self.permit(live, Scope::Offer(id, node, group, owner))
    }

    pub fn upgrading(&self) -> bool {
        self.live.lock().unwrap().pair.is_some()
    }

    pub fn background(&self) -> bool {
        self.live.lock().unwrap().background
    }

    fn monitor(self: &Shared) {
        for (index, d) in self.bundle.registry.deployments.iter().enumerate() {
            if self.upstreams.contains_key(&d.id) {
                let offset = phase(&d.id);
                tokio::spawn(monitor(Arc::downgrade(self), index, offset));
                let provider = self.bundle.registry.provider(&d.provider);
                if telemetry::enabled(&self.upstreams[&d.id], provider) {
                    tokio::spawn(monitor_telemetry(Arc::downgrade(self), index, offset));
                }
            }
        }
    }
}

// Keep health checks independent of telemetry, including during publication.
// Delay by node ID rather than giving every node the same wake-up time.
static HEALTH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
static TELEMETRY_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn phase(node: &str) -> u64 {
    let digest = hmac_sha256::Hash::hash(node.as_bytes());
    u16::from_be_bytes([digest[0], digest[1]]) as u64 % 1000
}

async fn drain_probe(mut response: reqwest::Response) {
    // Don't wait on a long stream just to save a handshake. Health reports
    // the status and header latency, independent of optional connection reuse.
    let mut left = 64 * 1024;
    if response.content_length().is_some_and(|n| n > left as u64) {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_millis(100), async {
        while let Ok(Some(chunk)) = response.chunk().await {
            if chunk.len() > left {
                break;
            }
            left -= chunk.len();
        }
    })
    .await;
}

// Never delay readiness or change admission when telemetry is unavailable.
async fn monitor_telemetry(server: Weak<Server>, index: usize, offset: u64) {
    tokio::time::sleep(Duration::from_millis(offset)).await;
    let mut collector = telemetry::Collector::default();
    loop {
        let slot = TELEMETRY_SLOTS.acquire().await.unwrap();
        let Some(s) = server.upgrade() else { return };

        if s.live.lock().unwrap().revision != s.revision {
            return;
        }
        if !s.background() {
            if s.live.lock().unwrap().retired {
                return;
            }
            drop(s);
            drop(slot);
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        }
        let id = &s.bundle.registry.deployments[index].id;
        let at = crate::sharing::now();
        if s.sharing.next(id, at) == Some(at)
            && let Some(sample) = collector.collect(&s.upstreams[id]).await
        {
            let mut live = s.live.lock().unwrap();
            if live.revision != s.revision || !live.background {
                return;
            }
            let sample = Arc::new(sample);
            live.telemetry.insert(id.clone(), sample.clone());
            drop(live);
            if let Some(history) = &s.recent.history {
                sample.record(history, s.telemetry_scope(id));
            }
        }
        drop(s);
        drop(slot);
        tokio::time::sleep(Duration::from_millis(4750 + offset / 2)).await;
    }
}

async fn monitor(server: Weak<Server>, index: usize, offset: u64) {
    // Keep cold-start readiness fast. Subsequent checks spread over a second.
    tokio::time::sleep(Duration::from_millis(offset / 5)).await;
    loop {
        let slot = HEALTH_SLOTS.acquire().await.unwrap();
        let Some(s) = server.upgrade() else { return };
        {
            let live = s.live.lock().unwrap();
            if live.retired || live.revision != s.revision {
                return;
            }
        }
        let d = &s.bundle.registry.deployments[index];
        let at = crate::sharing::now();
        if s.sharing.next(&d.id, at) != Some(at) {
            drop(s);
            drop(slot);
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        let path = &s.bundle.apps[&d.app].management.health_path;
        let external = s
            .bundle
            .registry
            .provider(&d.provider)
            .is_some_and(|p| p.data_policy == "external");
        let up = &s.upstreams[&d.id];
        let start = std::time::Instant::now();
        let budget = Duration::from_secs(if external { 5 } else { 2 });
        let method = if up.gateway.is_some() && path == "/v1/models" {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        };
        let mut response = up
            .request(method.clone(), path)
            .timeout(budget)
            .send()
            .await;
        // A reverse proxy in front of an older peer may allow only GET.
        if method == reqwest::Method::HEAD
            && response
                .as_ref()
                .is_ok_and(|r| matches!(r.status().as_u16(), 405 | 501))
            && let Some(left) = budget.checked_sub(start.elapsed())
            && !left.is_zero()
        {
            response = up
                .request(reqwest::Method::GET, path)
                .timeout(left)
                .send()
                .await;
        }
        let result = response.map_err(|e| {
            if e.is_timeout() {
                "timeout"
            } else if e.is_connect() {
                "connect"
            } else {
                "transport"
            }
        });
        {
            let mut live = s.live.lock().unwrap();
            if live.revision != s.revision {
                return;
            }
            live.probes.entry(d.id.clone()).or_default().record(
                start.elapsed(),
                result.as_ref().map(|r| r.status().as_u16()).map_err(|e| *e),
            );
        }
        drop(s);
        if let Ok(response) = result {
            drain_probe(response).await;
        }
        drop(slot);
        tokio::time::sleep(Duration::from_millis(9500 + offset)).await;
    }
}

fn prepare(
    root: &Path,
    store: &Store,
    base: &crate::sharing::Sharing,
    expected: Option<&str>,
) -> Result<Prepared, String> {
    let staged = root.join("staged");
    let path = match expected {
        Some(id) if staged.join(id).is_dir() => {
            let dir = staged.join(id);
            if staged.is_symlink() || dir.is_symlink() {
                return Err("invalid stage".into());
            }
            dir
        }
        _ => root.to_owned(),
    };
    let bundle = Bundle::load(&path, false)?;
    if expected.is_some_and(|id| id != bundle.digest) {
        return Err("package digest mismatch".into());
    }
    bundle.check_reports(&path)?;
    if (bundle.routes.is_empty() && !bundle.registry.deployments.is_empty())
        || bundle.routes.iter().any(|r| !http::supported(r))
    {
        return Err("unsupported route".into());
    }
    let mut rules = base.clone();
    let mut origins = Origins::load()?;
    origins.managed(store, &bundle, &mut rules)?;
    let mut upstreams = origins.compile(&bundle)?;
    if let Some((_, _, state)) = store.committed_state().map_err(|e| e.to_string())? {
        for up in upstreams.values_mut() {
            up.restore_key(store, &state)?;
        }
    }
    Ok(Prepared {
        rules: Arc::new(rules),
        bundle: Arc::new(bundle),
        upstreams: Arc::new(upstreams),
    })
}

pub fn digest_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

impl Runtime {
    // Capacity belongs to the package. Only change numeric admission limits:
    // the bindings, their evidence, live probes and already-held slots survive.
    async fn capacity_bundle(
        &self,
        old: &Shared,
        id: &str,
        group: &str,
        limit: usize,
        mut offers: BTreeMap<String, usize>,
        mut hints: BTreeMap<String, TokenHints>,
    ) -> Result<Arc<Bundle>, Fault> {
        if limit == old.bundle.registry.capacity_groups[group]
            && offers.is_empty()
            && hints.is_empty()
        {
            return Ok(old.bundle.clone());
        }
        let mut doc = old.bundle.document.clone();
        let registry = &mut doc["registry.yaml"];
        registry["capacity_groups"][group] = json!(limit);
        let node = registry["deployments"]
            .as_array_mut()
            .ok_or(INVALID)?
            .iter_mut()
            .find(|d| d["id"] == id)
            .ok_or(INVALID)?;
        for offer in node["offerings"].as_array_mut().ok_or(INVALID)? {
            let offer_id = offer["id"].as_str().ok_or(INVALID)?;
            let requested = hints.remove(offer_id);
            if let Some(value) = offers.remove(offer_id) {
                if offer["approved"] != true || !(1..=65535).contains(&value) {
                    return Err(INVALID);
                }
                offer["limits"]["max_inflight"] = json!(value);
            }
            if let Some(value) = requested {
                if offer["approved"] != true
                    || !matches!(
                        offer["operation"].as_str(),
                        Some(zato::registry::CHAT | zato::registry::RESPONSES)
                    )
                {
                    return Err(INVALID);
                }
                if value == TokenHints::default() {
                    offer.as_object_mut().ok_or(INVALID)?.remove("token_hints");
                } else {
                    offer["token_hints"] = json!(value);
                }
            }
        }
        if !offers.is_empty() || !hints.is_empty() {
            return Err(INVALID);
        }
        self.stage_capacity(old, doc).await
    }

    async fn stage_capacity(
        &self,
        old: &Shared,
        doc: serde_json::Value,
    ) -> Result<Arc<Bundle>, Fault> {
        if doc == old.bundle.document {
            return Ok(old.bundle.clone());
        }
        let root = self.root.clone();
        let before = old.bundle.digest.clone();
        let digest = tokio::task::spawn_blocking(move || {
            crate::discovery::stage_package(&root, &before, doc, &Default::default())
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| Fault(400, "invalid_bundle"))?;
        Ok(self.stage(digest).await?.bundle)
    }

    pub async fn review(&self, digest: String) -> Result<Prepared, Fault> {
        if !digest_id(&digest) {
            return Err(INVALID);
        }
        let root = self.root.clone();
        let store = self.current.read().unwrap().store.clone();
        let base = self.base_rules.clone();
        let prepared =
            tokio::task::spawn_blocking(move || prepare(&root, &store, &base, Some(&digest)))
                .await
                .map_err(|_| UNAVAILABLE)?
                .map_err(|_| Fault(400, "invalid_bundle"))?;
        Ok(prepared)
    }
    pub async fn stage(&self, digest: String) -> Result<Prepared, Fault> {
        let prepared = self.review(digest).await?;
        let store = self.current.read().unwrap().store.clone();
        store.check_spaces(prepared.bundle.clone()).await?;
        Ok(prepared)
    }

    pub async fn publish(
        self,
        operator: String,
        expected: i64,
        change: Change,
    ) -> Result<Shared, Fault> {
        // Publishing must continue after a client disconnects during commit.
        tokio::spawn(async move {
            let _guard = self.writer.lock().await;
            let old = self.current.read().unwrap().clone();
            if old.upgrading() {
                return Err(Fault(409, "upgrade_in_progress"));
            }
            if old.revision != expected {
                return Err(Fault(412, "revision_conflict"));
            }
            let mut secret = None;
            let mut rotated = None;
            let _moving;
            let (next, activation, mutation) = match change {
                Change::Credential(id, up, file) => {
                    let mut state = old.activation.clone();
                    let name = file
                        .file_name()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.strip_prefix("key-"))
                        .ok_or(INVALID)?;
                    state
                        .credentials
                        .insert(up.credential_scope.clone(), name.into());
                    let mut upstreams = (*old.upstreams).clone();
                    upstreams.insert(id.clone(), *up);
                    secret = Some(file);
                    rotated = Some(id.clone());
                    (
                        Prepared {
                            rules: old.rules.clone(),
                            bundle: old.bundle.clone(),
                            upstreams: Arc::new(upstreams),
                        },
                        state,
                        Mutation::Credential(id),
                    )
                }
                Change::Discovery(id, mode) => {
                    if !old.upstreams.contains_key(&id) {
                        return Err(INVALID);
                    }
                    let mut state = old.activation.clone();
                    state.discovery.insert(id.clone(), mode);
                    (
                        Prepared {
                            rules: old.rules.clone(),
                            bundle: old.bundle.clone(),
                            upstreams: old.upstreams.clone(),
                        },
                        state,
                        Mutation::Discovery(id),
                    )
                }
                Change::Sync(id) => {
                    let next = self.stage(id).await?;
                    let (state, plan) = next.transition(&old, None)?;
                    let mut state = state;
                    state.discovery.clone_from(&old.activation.discovery);
                    (next, state, Mutation::Sync(plan))
                }
                Change::Activate(id, confirmation) => {
                    let next = self.stage(id).await?;
                    let (state, plan) = next.transition(&old, confirmation)?;
                    (next, state, Mutation::Publish(plan))
                }
                Change::Group(edit) => {
                    let (next, state, mutation, moving) = edit.prepare(&self, &old).await?;
                    _moving = moving;
                    (next, state, mutation)
                }
                Change::Prices {
                    id,
                    mut pricing,
                    reason,
                } => {
                    if pricing.is_empty() || reason.trim().is_empty() || reason.len() > 512 {
                        return Err(INVALID);
                    }
                    let mut doc = old.bundle.document.clone();
                    let node = doc["registry.yaml"]["deployments"]
                        .as_array_mut()
                        .ok_or(INVALID)?
                        .iter_mut()
                        .find(|d| d["id"] == id)
                        .ok_or(INVALID)?;
                    for o in node["offerings"].as_array_mut().ok_or(INVALID)? {
                        if let Some(price) = pricing.remove(o["id"].as_str().ok_or(INVALID)?) {
                            if o["approved"] != true {
                                return Err(INVALID);
                            }
                            if price == Default::default() {
                                o.as_object_mut().ok_or(INVALID)?.remove("pricing");
                            } else {
                                o["pricing"] = json!(price);
                            }
                        }
                    }
                    if !pricing.is_empty() {
                        return Err(INVALID);
                    }
                    let bundle = self.stage_capacity(&old, doc).await?;
                    let mut state = old.activation.clone();
                    if bundle.digest != old.bundle.digest {
                        state.previous_digest = Some(old.bundle.digest.clone());
                    }
                    let next = Prepared {
                        rules: old.rules.clone(),
                        bundle,
                        upstreams: old.upstreams.clone(),
                    };
                    (next, state, Mutation::Settings(id, reason))
                }
                Change::Node {
                    id,
                    reason,
                    draining,
                    settings,
                    group_limit,
                    offer_limits,
                    token_hints,
                    reserve_for,
                } => {
                    if !old.upstreams.contains_key(&id)
                        || reason.trim().is_empty()
                        || reason.len() > 512
                    {
                        return Err(INVALID);
                    }
                    let mut activation = old.activation.clone();
                    let r = &old.bundle.registry;
                    let group = &r
                        .deployments
                        .iter()
                        .find(|d| d.id == id)
                        .ok_or(INVALID)?
                        .capacity_group;
                    let limit = group_limit.unwrap_or(r.capacity_groups[group]);
                    if !(1..=65535).contains(&limit)
                        || r.deployments.iter().any(|d| {
                            d.id != id
                                && d.capacity_group == *group
                                && activation
                                    .settings
                                    .get(&d.id)
                                    .is_some_and(|s| s.max_inflight > limit)
                        })
                    {
                        return Err(INVALID);
                    }
                    if !draining {
                        activation.drained.retain(|d| d != &id);
                    } else if !activation.drained.contains(&id) {
                        activation.drained.push(id.clone());
                    }
                    groups::reservation(&old, &mut activation, group, limit, reserve_for)?;
                    let bundle = match &settings {
                        Some(value) if !value.valid(limit) => return Err(INVALID),
                        Some(_) => {
                            self.capacity_bundle(&old, &id, group, limit, offer_limits, token_hints)
                                .await?
                        }
                        None => old.bundle.clone(),
                    };
                    if bundle.digest != old.bundle.digest {
                        activation.previous_digest = Some(old.bundle.digest.clone());
                    }
                    let mutation = match settings {
                        Some(mut settings) => {
                            settings.name = settings.name.trim().to_owned();
                            activation.settings.insert(id.clone(), settings);
                            Mutation::Settings(id, reason)
                        }
                        None => Mutation::Drain(id, reason),
                    };
                    let prepared = Prepared {
                        rules: old.rules.clone(),
                        bundle,
                        upstreams: old.upstreams.clone(),
                    };
                    (prepared, activation, mutation)
                }
            };
            // transition also checks the resolved peer and the effective credentials.
            let model_switch = matches!(&mutation, Mutation::Publish(plan)
                if plan.resets.is_empty() && model_switch_only(&old.bundle, &next.bundle));
            let keep_inventory = model_switch || matches!(&mutation, Mutation::Settings(..));
            let revision = old
                .store
                .activate_state(
                    operator,
                    expected,
                    next.bundle.clone(),
                    activation.clone(),
                    mutation,
                )
                .await?;
            if let Some(file) = secret {
                file.keep().map_err(|_| UNAVAILABLE)?;
            }
            let s = Arc::new(Server {
                gateway_id: old.gateway_id,
                bundle: next.bundle.clone(),
                upstreams: next.upstreams,
                revision,
                sharing: effective(&next.rules, &activation),
                rules: next.rules,
                store: old.store.clone(),
                live: old.live.clone(),
                recent: old.recent.clone(),
                discovery: if let Some(id) = &rotated {
                    Arc::new(old.discovery.without(id))
                } else if keep_inventory || Arc::ptr_eq(&next.bundle, &old.bundle) {
                    old.discovery.clone()
                } else {
                    Arc::new(old.discovery.carry(&next.bundle, &activation))
                },
                activation,
                data_port: old.data_port,
            });
            {
                let mut holder = self.current.write().unwrap();
                let mut live = s.live.lock().unwrap();
                live.revision = revision;
                if let Some(id) = &rotated {
                    live.probes.remove(id);
                    live.telemetry.remove(id);
                } else if !model_switch && !Arc::ptr_eq(&s.upstreams, &old.upstreams) {
                    live.probes.clear();
                    live.telemetry.clear();
                }
                *holder = s.clone();
            }
            s.monitor();
            Ok(s)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }
}

fn effective(rules: &crate::sharing::Sharing, state: &Activation) -> Arc<crate::sharing::Sharing> {
    let mut merged = rules.clone();
    for (group, owner) in &state.reserve_for {
        merged
            .reserve_for
            .entry(group.clone())
            .or_insert_with(|| owner.clone());
    }
    Arc::new(merged)
}
pub enum Change {
    Prices {
        id: String,
        pricing: BTreeMap<String, zato::pricing::Pricing>,
        reason: String,
    },
    Group(groups::Edit),
    Credential(String, Box<Upstream>, tempfile::TempPath),
    Sync(String),
    Discovery(String, zato::auth::DiscoveryMode),
    Activate(String, Option<String>),
    Node {
        id: String,
        reason: String,
        draining: bool,
        settings: Option<NodeSettings>,
        group_limit: Option<usize>,
        offer_limits: BTreeMap<String, usize>,
        token_hints: BTreeMap<String, TokenHints>,
        reserve_for: Option<String>,
    },
}

fn valid_settings(bundle: &Bundle, id: &str, settings: &NodeSettings) -> bool {
    let r = &bundle.registry;
    r.deployment(id)
        .is_some_and(|d| settings.valid(r.capacity_groups[&d.capacity_group]))
}

async fn listener(ip: Ipv4Addr, port: u16) -> std::io::Result<TcpListener> {
    if ip == Ipv4Addr::LOCALHOST {
        return TcpListener::bind((ip, port)).await;
    }
    #[cfg(target_os = "linux")]
    if crate::transport::tailnet(ip.into()) {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.set_reuseaddr(true)?;
        socket.bind_device(Some(b"tailscale0"))?;
        socket.bind((ip, port).into())?;
        return socket.listen(1024);
    }
    Err(std::io::Error::other(
        "expected loopback or Linux tailscale0 IPv4",
    ))
}

fn announce(data: &TcpListener, admin: &TcpListener, revision: i64) -> std::io::Result<()> {
    println!(
        "{}",
        json!({"data":format!("http://{}",data.local_addr()?),
        "admin":format!("http://{}",admin.local_addr()?),"revision":revision})
    );
    Ok(())
}

pub type Shutdown = (std::fs::File, Option<zato::history::History>);

pub async fn serve(
    root: &Path,
    store: Store,
    data_port: u16,
    admin_port: u16,
    shutdown: &mut Option<Shutdown>,
) -> Result<(), Box<dyn std::error::Error>> {
    let ip = match std::env::var("ZATO_TAILNET_IP") {
        Ok(value) => value.parse::<Ipv4Addr>()?,
        Err(std::env::VarError::NotPresent) => Ipv4Addr::LOCALHOST,
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    let (serve_lock, data, admin, mut worker, handoff) = match std::env::args().nth(1).as_deref() {
        Some("supervise") => return upgrade::supervise(store, ip, data_port, admin_port).await,
        Some("__worker") => {
            let w = upgrade::inherit(&store).await?;
            (w.lock, w.data, w.admin, Some(w.channel), w.handoff)
        }
        _ => (
            store.lock_server()?,
            listener(ip, data_port).await?,
            listener(ip, admin_port).await?,
            None,
            None,
        ),
    };
    #[cfg(unix)]
    let replacing = handoff.is_some();
    #[cfg(unix)]
    if worker.is_none() {
        crate::tailnet::manage(store.path())?;
    }
    #[cfg(unix)]
    let tailnet = crate::tailnet::prepare(store.path())?;
    #[cfg(not(unix))]
    let (serve_lock, data, admin, replacing) = (
        store.lock_server()?,
        listener(ip, data_port).await?,
        listener(ip, admin_port).await?,
        false,
    );
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let proxies = crate::forwarded::TrustedProxies::load()?;
    let committed = store.committed_state()?;
    if committed
        .as_ref()
        .is_some_and(|(digest, ..)| !digest_id(digest))
    {
        return Err("invalid active digest".into());
    }
    let base_rules = Arc::new(crate::sharing::Sharing::load()?);
    let prepared = prepare(
        root,
        &store,
        &base_rules,
        committed.as_ref().map(|(digest, ..)| digest.as_str()),
    )?;

    let data_addr = data.local_addr()?;
    let revision = if replacing {
        committed.as_ref().ok_or("missing active revision")?.1
    } else {
        store.startup(&prepared.bundle)?
    };
    let activation = match committed {
        Some((_, rev, state)) => {
            if rev != revision
                || state.settings.iter().any(|(id, settings)| {
                    !prepared.upstreams.contains_key(id)
                        || !valid_settings(&prepared.bundle, id, settings)
                })
            {
                return Err("invalid or stale activation".into());
            }
            state
        }
        None => Activation::default(),
    };
    let server = Arc::new(Server {
        gateway_id: if replacing {
            store.check_spaces(prepared.bundle.clone()).await?;
            store.existing_gateway_id()?
        } else {
            store.gateway_id()?
        },
        sharing: effective(&prepared.rules, &activation),
        rules: prepared.rules,
        revision,
        recent: Recent::with_history(zato::history::History::start(
            store.history_path(),
            zato::otel::Exporter::from_env()?,
            !replacing,
        )),
        store,
        bundle: prepared.bundle,
        upstreams: prepared.upstreams,
        activation,
        discovery: Arc::default(),
        data_port: data.local_addr()?.port(),
        live: Arc::new(Mutex::new(Live {
            revision,
            background: !replacing,
            ..Default::default()
        })),
    });
    *shutdown = Some((serve_lock, server.recent.history.clone()));
    let live = server.live.clone();
    server.monitor();
    let runtime = Runtime {
        base_rules,
        current: Arc::new(RwLock::new(server.clone())),
        root: Arc::new(root.into()),
        writer: Arc::new(tokio::sync::Mutex::new(())),
    };
    let origin = format!("http://{}", admin.local_addr()?);
    let (stop, mut data_stop) = tokio::sync::watch::channel(());
    let mut admin_stop = data_stop.clone();
    #[cfg(unix)]
    let network_stop = data_stop.clone();
    let public = crate::forwarded::direct(
        http::router(runtime.clone(), origin).layer(axum::Extension(proxies)),
        "ZATO_DATA_IPS",
    )?;
    let control =
        crate::forwarded::direct(admin::router(runtime.clone(), data_addr), "ZATO_ADMIN_IPS")?;
    #[cfg(unix)]
    if let Some(ch) = &mut worker {
        ch.ready(&server, handoff.as_ref()).await?;
    } else {
        announce(&data, &admin, revision)?;
    }
    #[cfg(not(unix))]
    announce(&data, &admin, revision)?;
    tokio::spawn(crate::discovery::poll(runtime.clone()));
    let serving = async move {
        #[cfg(unix)]
        let network = crate::tailnet::serve(tailnet, public.clone(), control.clone(), network_stop);
        #[cfg(not(unix))]
        let network = std::future::ready(Ok::<_, std::io::Error>(()));
        tokio::try_join!(
            network,
            axum::serve(
                // SSE headers and first event can be separate short writes.
                data.tap_io(|tcp| {
                    let _ = tcp.set_nodelay(true);
                }),
                public.into_make_service_with_connect_info::<std::net::SocketAddr>()
            )
            .with_graceful_shutdown(async move {
                let _ = data_stop.changed().await;
            }),
            axum::serve(
                admin,
                control.into_make_service_with_connect_info::<std::net::SocketAddr>()
            )
            .with_graceful_shutdown(async move {
                let _ = admin_stop.changed().await;
            })
        )
    };
    tokio::pin!(serving);
    let signal = async {
        #[cfg(unix)]
        tokio::select! { _=term.recv()=>{}, _=tokio::signal::ctrl_c()=>{} }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
    };
    let control = async {
        #[cfg(unix)]
        if let Some(mut channel) = worker {
            return channel.control(runtime).await;
        }
        std::future::pending::<Result<(), Box<dyn std::error::Error>>>().await
    };
    tokio::pin!(signal);
    let draining = tokio::select! {
        biased;
        result=&mut serving=>{result?;return Ok(());}
        _=&mut signal=>false,
        result=control=>result.is_ok(),
    };
    let _ = stop.send(());
    if draining {
        let finish = async {
            (&mut serving).await?;
            loop {
                {
                    let state = live.lock().unwrap();
                    if state.counts.global == 0 && state.streams.is_empty() {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, std::io::Error>(())
        };
        tokio::select! {
            result=finish=>{ result?; }
            _=signal=>{}
        }
        return Ok(());
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    if let Ok(result) = tokio::time::timeout_at(deadline, serving).await {
        result?;
        // Upgraded WebSockets outlive the HTTP connection.
        while !live.lock().unwrap().streams.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    Ok(())
}

pub struct StreamStop(Shared, uuid::Uuid, pub tokio::sync::watch::Receiver<bool>);
impl Permit {
    pub fn watch_stream(
        &self,
        id: uuid::Uuid,
        tx: tokio::sync::watch::Sender<bool>,
        realtime: Option<BTreeMap<String, String>>,
    ) -> StreamStop {
        let Scope::Key(key, _) = &self.scope else {
            unreachable!()
        };
        let rx = tx.subscribe();
        let mut live = self.server.live.lock().unwrap();
        if let Some(labels) = realtime {
            live.counts.realtime.insert(id.to_string(), labels);
        }
        live.streams.insert(id, (key.clone(), tx));
        if live.pair.is_some() {
            live.counts.streams.insert(id.to_string(), key.clone());
            let _ = live.publish();
        }
        StreamStop(self.server.clone(), id, rx)
    }
}
impl Drop for StreamStop {
    fn drop(&mut self) {
        let mut live = self.0.live.lock().unwrap();
        live.streams.remove(&self.1);
        live.counts.realtime.remove(&self.1.to_string());
        if live.pair.is_some() {
            live.counts.streams.remove(&self.1.to_string());
            let _ = live.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reject_wildcard_lan_and_public_listeners() {
        for ip in ["0.0.0.0", "192.168.1.1", "100.128.0.1", "8.8.8.8"] {
            let err = listener(ip.parse().unwrap(), 0).await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::Other);
        }
    }
}
