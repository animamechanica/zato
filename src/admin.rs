//! Private router. No route in this module is mounted on the data listener.
use crate::{
    http::{Fault, INVALID, bearer, policy_error, read_json, reply, single},
    server::{Change, Runtime, Shared, digest_id},
};
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::HeaderMap,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
use zato::{
    auth::{EditKey, Grant, NodeSettings},
    selection::{self, Preview},
};

pub fn router(s: Runtime, data_addr: std::net::SocketAddr) -> Router {
    let routes = Router::new();
    #[cfg(unix)]
    let routes = routes.route(
        "/admin/v1/tailnet",
        get(crate::tailnet::status).post(crate::tailnet::change),
    );
    routes
        .route("/admin/v1/status", get(status))
        .route(
            "/admin/v1/deployments/{id}/key",
            post(crate::discovery::replace_key),
        )
        .route("/admin/v1/connect", post(crate::discovery::connect))
        .route("/admin/v1/discovery", post(crate::discovery::handle))
        .route("/admin/v1/config", get(config))
        .route("/admin/v1/config/validate", post(validate))
        .route("/admin/v1/config/activate", post(activate))
        .route("/admin/v1/deployments/{id}/drain", post(drain))
        .route(
            "/admin/v1/deployments/{id}/settings",
            get(node_details).post(edit_node),
        )
        .route("/admin/v1/console/inspect", post(inspect))
        .route("/admin/v1/console/packages", get(packages))
        .route("/admin/v1/console/session", post(remember))
        .route("/admin/v1/console/logout", post(forget))
        .route("/admin/v1/console", get(console))
        .route("/admin/v1/analytics", post(crate::analytics::report))
        .route("/admin/v1/requests/active", get(active_requests))
        .route("/admin/v1/requests/{id}/stop", post(stop_request))
        .route("/admin/v1/logging", post(logging))
        .route("/admin/v1/deployments", get(deployments))
        .route("/admin/v1/groups", post(edit_group))
        .route("/admin/v1/tenants/search", post(directory))
        .route("/admin/v1/tenants/access", post(tenant_access))
        .route("/admin/v1/keys", post(issue))
        .route("/admin/v1/keys/{id}/settings", post(edit_key))
        .route("/admin/v1/keys/{id}/revoke", post(revoke))
        .route("/admin/v1/route-preview", post(preview))
        .route("/admin/v1/rehearse", post(rehearse))
        .route("/admin/v1/check-model", post(check_model))
        .route_layer(middleware::from_fn(crate::http::encoding::api))
        .route_layer(middleware::from_fn_with_state(s.clone(), operator))
        .merge(crate::console::pages().layer(axum::Extension(data_addr)))
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .with_state(s)
}

async fn active_requests(State(s): State<Shared>) -> Json<Value> {
    let mut rows = s.recent.active();
    // Includes streams that are closing on a previous worker during an upgrade.
    let known: BTreeSet<_> = rows
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    for mut stream in s.streams() {
        if !known.contains(stream["id"].as_str().unwrap()) {
            stream["stage"] = json!("stream");
            rows.push(stream);
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r["ms"].as_u64()));
    Json(json!({"requests":rows}))
}

async fn stop_request(
    State(s): State<Shared>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Fault> {
    let id = Uuid::parse_str(&id).map_err(|_| INVALID)?;
    if !s.stop_request(id) {
        return Err(Fault(404, "request_not_active"));
    }
    Ok(Json(
        json!({"id":id.to_string(),"state":"stop_requested","cancel_confirmed":null}),
    ))
}

async fn remember(State(s): State<Shared>, h: HeaderMap) -> Result<Json<Value>, Fault> {
    if single(&h, "x-zato-console")? != Some("1") {
        return Err(INVALID);
    }
    Ok(Json(s.store.remember_operator(bearer(&h)?).await?))
}

async fn forget(State(s): State<Shared>, h: HeaderMap) -> Result<Json<Value>, Fault> {
    s.store.forget_operator(bearer(&h)?).await?;
    Ok(Json(json!({"ok":true})))
}

async fn console(State(s): State<Shared>, h: HeaderMap) -> Result<Json<Value>, Fault> {
    let mut keys = s.store.active_grants(bearer(&h)?).await?;
    let more = keys.len() > 100;
    keys.truncate(100);
    for key in &mut keys {
        key["limits"] = json!(s.sharing.tenants.get(key["tenant"].as_str().unwrap()));
    }
    let r = &s.bundle.registry;
    let models: Vec<_> = r
        .models
        .iter()
        .filter_map(|m| {
            let mut offers = Vec::new();
            let mut providers = BTreeSet::new();
            for (d,o) in r.offerings(&m.id,None).filter(|(d,o)|d.routes(o)) {
                    let provider = r.provider(&d.provider);
                    let external = provider.is_some_and(|p| p.data_policy == "external");
                    providers.insert(&d.provider);
                    let mut row = json!({
                        "id":o.id, "node":d.id, "provider":d.provider,
                        "external":external, "operation":o.operation, "profile":o.profile,
                        "requires_private":zato::registry::private_audio(&o.operation,&o.profile),
                        "processing_chain_private":provider.is_some_and(|p|p.processing_chain_private),
                        "dimensions":o.dimensions(), "parameters":o.parameters,
                        "domains":o.domains, "max_input_bytes":o.limits.max_input_bytes,
                        "max_output_bytes":o.limits.max_output_bytes,"max_audio_seconds":o.limits.max_audio_seconds,"max_input_chars":o.limits.max_input_chars,
                        "features":o.features, "limit":o.limits.max_inflight
                    });
                    s.discovery.describe_tokens(&mut row, d, o);
                    s.discovery.describe_pricing(&mut row, d, o);
                    offers.push(row);
            }
            let aliases: Vec<_> = r
                .aliases
                .iter()
                .filter(|(_, id)| **id == m.id)
                .map(|(alias, _)| alias)
                .collect();
            (!offers.is_empty()).then(|| {
                let mut pinned = BTreeMap::new();
                for provider in &providers {
                    for &name in aliases.iter().chain([&m.id].iter()) {
                        if let Some(id) = r.qualified_name(provider, name, providers.len() == 1)
                            && id != *name
                        {
                            pinned.insert(id, provider);
                        }
                    }
                }
                json!({
                    "pinned":pinned,
                    "id":m.id, "revision":m.revision, "aliases":aliases,
                    "output_fingerprint":m.output_fingerprint, "offers":offers
                })
            })
        })
        .collect();
    let Json(mut nodes) = deployments(State(s.clone())).await;
    for node in &mut nodes {
        let id = node["id"].as_str().unwrap();
        let probe = s.probe(id).unwrap_or_default();
        let discovery = s.discovery.summary(&s, id);
        if let Some(sample) = s.telemetry(id) {
            // Keep the original API for clients reading normalized Gufo fields.
            if sample["format"] == "gufo" {
                node["gufo"] = sample["values"].clone();
                node["gufo"]["age_secs"] = sample["age_secs"].clone();
            }
            node["telemetry"] = sample;
        }
        node["discovery"] = discovery;
        if matches!(node["state"].as_str(), Some("unavailable" | "unknown")) {
            node["unavailable_reason"] = json!(probe.unavailable_reason());
            node["cooldown_secs"] = json!(probe.cooldown_secs());
        }
        node["probe_age"] = json!(probe.age());
        node["check"] = json!(probe.check.map(|c| c.view()));
        node["last_error"] = json!(probe.last_error.map(|c| c.view()));
    }
    // Include providers with no nodes so their IDs cannot look unclaimed.
    let providers: Vec<_> = s.bundle.document["registry.yaml"]["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| json!({"id":p["id"],"owner":p["label"],"external":p["data_policy"]=="external"}))
        .collect();
    let groups: Vec<_> = r
        .capacity_groups
        .iter()
        .map(|(id, limit)| {
            json!({"id":id,"limit":limit,"reserve_for":s.sharing.reserve_for.get(id),
            "fixed_reserve":s.rules.reserve_for.contains_key(id)})
        })
        .collect();
    Ok(Json(
        json!({"config":revision(&s),"providers":providers,"groups":groups,"nodes":nodes,"models":models,"data_port":s.data_port,"guest_origin":crate::forwarded::guest_origin(),
         "streams":s.streams(),"keys":keys,"more_keys":more,"requests":s.recent.snapshot(),
         "logging":s.recent.history.as_ref().map(|h|h.status())}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Logging {
    local: bool,
    otel: bool,
    node_history: Option<bool>,
}

async fn logging(
    State(app): State<Runtime>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let revision = expected(&h)?;
    let (choice, _) = read_json::<Logging>(req, 512).await?;
    let unavailable = Fault(503, "analytics_unavailable");
    let guard = app.writer.clone().lock_owned().await;
    let s = app.current.read().unwrap().clone();
    if s.upgrading() {
        return Err(Fault(409, "upgrade_in_progress"));
    }
    let history = s.recent.history.clone().ok_or(unavailable)?;
    if choice.otel && history.status()["destination"].is_null() {
        return Err(INVALID);
    }
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        if !history
            .configure_history(revision, choice.local, choice.otel, choice.node_history)
            .map_err(|_| unavailable)?
        {
            return Err(Fault(412, "revision_conflict"));
        }
        Ok(Json(history.status()))
    })
    .await
    .map_err(|_| unavailable)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Digest {
    digest: String,
}

pub(crate) fn expected(h: &HeaderMap) -> Result<i64, Fault> {
    let raw = crate::http::single(h, "if-match")?.ok_or(Fault(428, "revision_required"))?;
    let id = raw
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .ok_or(INVALID)?;
    if id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID);
    }
    id.parse().map_err(|_| INVALID)
}

async fn validate(State(app): State<Runtime>, req: Request) -> Result<Json<Value>, Fault> {
    let (Digest { digest }, _) = read_json(req, 512).await?;
    if !digest_id(&digest) {
        return Err(INVALID);
    }
    let errors = match app.stage(digest.clone()).await {
        Ok(_) => vec![],
        Err(Fault(409, reason)) => vec![reason],
        Err(_) => vec!["package_missing_or_invalid"],
    };
    let valid = errors.is_empty();
    Ok(Json(json!({"digest":digest,"valid":valid,"errors":errors})))
}

// A directory name is only a suggestion. Both preview and activation still
// load the complete package, verify its digest and check the transport policy.
async fn packages(State(app): State<Runtime>) -> Result<Json<Value>, Fault> {
    tokio::task::spawn_blocking(move || {
        let base = zato::registry::Bundle::load(&app.root, false)
            .ok()
            .map(|b| b.digest);
        let dir = app.root.join("staged");
        let mut candidates = Vec::new();
        if !dir.is_symlink()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let id = entry.file_name().to_string_lossy().into_owned();
                if digest_id(&id) && entry.file_type().is_ok_and(|t| t.is_dir()) {
                    candidates.push(id);
                    if candidates.len() == 100 {
                        break;
                    }
                }
            }
        }
        candidates.sort_unstable();
        let previous = app
            .current
            .read()
            .unwrap()
            .activation
            .previous_digest
            .clone();
        Json(json!({"base":base,"staged":candidates,"previous":previous}))
    })
    .await
    .map_err(|_| crate::http::UNAVAILABLE)
}

async fn inspect(
    State(app): State<Runtime>,
    State(old): State<Shared>,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (Digest { digest }, _) = read_json(req, 512).await?;
    let candidate = app.stage(digest).await?;
    let (state, plan) = candidate.transition(&old, None)?;
    let impact = old
        .store
        .impact(plan, candidate.bundle.clone(), old.revision)
        .await?;
    // Compare the registries themselves. The live console omits models without
    // enabled offers and cannot reconstruct their previous aliases.
    let before = &old.bundle.registry;
    let after = &candidate.bundle.registry;
    let alias_changes: Vec<_> = before
        .aliases
        .keys()
        .chain(after.aliases.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|alias| {
            let previous = before.aliases.get(alias);
            let model = after.aliases.get(alias);
            (previous != model).then(|| json!({"alias":alias,"previous":previous,"model":model}))
        })
        .collect();
    let nodes: Vec<_> = after
        .deployments
        .iter()
        .filter(|d| d.enabled && d.offerings.iter().any(|o| o.approved))
        .map(|d| {
            let settings = state.settings.get(&d.id);
            let previous = before.deployments.iter().find(|p| p.enabled && p.id == d.id);
            let mut old_offers: BTreeMap<_, _> = previous
                .into_iter()
                .flat_map(|p| p.offerings.iter().filter(|o| p.routes(o)))
                .map(|o| (&o.id, o))
                .collect();
            let mut models = BTreeSet::new();
            let mut changed = BTreeSet::new();
            for offer in d.offerings.iter().filter(|o| d.routes(o)) {
                models.insert(&offer.model);
                let prev = old_offers.remove(&offer.id);
                if prev != Some(offer) {
                    changed.insert(&offer.model);
                    if let Some(prev) = prev {
                        changed.insert(&prev.model);
                    }
                }
            }
            changed.extend(old_offers.values().map(|o| &o.model));
            let removed: Vec<_> = changed.difference(&models).copied().collect();
            changed.retain(|model| models.contains(model));
            json!({"id":d.id,"provider":d.provider,
                "models":models,"changed_models":changed,"removed_models":removed,
                "name":settings.map_or("",|v| v.name.as_str()),
                "max_inflight":settings.map_or(after.capacity_groups[&d.capacity_group],|v|v.max_inflight),
                "timeout_secs":settings.map_or(NodeSettings::DEFAULT_TIMEOUT,|v|v.timeout_secs),
                "external":after.provider(&d.provider).is_some_and(|p|p.data_policy=="external")})
        })
        .collect();
    let model_changes: Vec<_> = after
        .models
        .iter()
        .filter_map(|m| {
            let previous = before.model(&m.id).map(|p| &p.revision);
            (previous != Some(&m.revision)).then(|| {
                let dimensions=after.deployments.iter()
                    .flat_map(|d|&d.offerings).filter(|o|o.model==m.id).find_map(|o|o.dimensions());
                json!({"id":m.id,"revision":m.revision,"previous":previous,"dimensions":dimensions,"operations":m.operations})
            })
        })
        .collect();
    Ok(Json(
        json!({"model_changes":model_changes,"nodes":nodes,"aliases":after.aliases,
            "alias_changes":alias_changes,"state":state,"impact":impact}),
    ))
}

async fn activate(
    State(app): State<Runtime>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let rev = expected(&h)?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Activate {
        digest: String,
        confirmation: Option<String>,
    }
    let (
        Activate {
            digest,
            confirmation,
        },
        _,
    ) = read_json(req, 512).await?;
    let s = app
        .publish(bearer(&h)?, rev, Change::Activate(digest, confirmation))
        .await?;
    Ok(Json(revision(&s)))
}

async fn drain(
    State(app): State<Runtime>,
    Path(id): Path<String>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let rev = expected(&h)?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Drain {
        reason: String,
    }
    let (Drain { reason }, _) = read_json(req, 4096).await?;
    let change = Change::Node {
        id,
        reason,
        draining: true,
        settings: None,
        group_limit: None,
        offer_limits: BTreeMap::new(),
        token_hints: BTreeMap::new(),
        reserve_for: None,
    };
    let s = app.publish(bearer(&h)?, rev, change).await?;
    Ok(Json(revision(&s)))
}

async fn node_details(
    State(s): State<Shared>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Fault> {
    let d = s
        .bundle
        .registry
        .deployments
        .iter()
        .find(|d| d.id == id)
        .ok_or(Fault(404, "deployment_not_found"))?;
    let offerings: Vec<_> = d
        .offerings
        .iter()
        .map(|o| {
            let mut row = json!({
                "id":o.id, "model":o.model, "upstream_model":o.upstream_model,
                "operation":o.operation, "profile":o.profile, "approved":o.approved
            });
            if d.disabled_models.contains(&o.upstream_model) {
                row["disabled"] = json!(true);
            }
            if matches!(
                o.operation.as_str(),
                zato::registry::CHAT | zato::registry::RESPONSES
            ) {
                row["token_hints"] = json!(o.token_hints);
                row["provider_tokens"] = json!(s.discovery.provider_tokens(d, o).0);
            }
            s.discovery.describe_pricing(&mut row, d, o);
            row
        })
        .collect();
    Ok(Json(json!({
        "id":d.id, "base_url":d.base_url, "auth_mode":if s.upstreams.get(&id).is_some_and(|up|up.has_key()){"file"}else{&d.auth.mode}, "app":d.app,
        "revision":s.revision, "offerings":offerings
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditNode {
    reserve_for: Option<String>,
    group_limit: Option<usize>,
    #[serde(default)]
    offer_limits: BTreeMap<String, usize>,
    #[serde(default)]
    token_hints: BTreeMap<String, zato::registry::TokenHints>,
    #[serde(default)]
    name: String,
    draining: bool,
    max_inflight: usize,
    timeout_secs: u64,
    reason: String,
}

async fn edit_group(
    State(app): State<Runtime>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let rev = expected(&h)?;
    let (edit, _) = read_json(req, 65536).await?;
    let s = app.publish(bearer(&h)?, rev, Change::Group(edit)).await?;
    Ok(Json(revision(&s)))
}

async fn edit_node(
    State(app): State<Runtime>,
    Path(id): Path<String>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let rev = expected(&h)?;
    #[derive(Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Edit {
        Prices {
            pricing: BTreeMap<String, zato::pricing::Pricing>,
            reason: String,
        },
        Node(EditNode),
    }
    let (edit, _) = read_json(req, 65536).await?;
    let change = match edit {
        Edit::Prices { pricing, reason } => Change::Prices {
            id,
            pricing,
            reason,
        },
        Edit::Node(EditNode {
            reserve_for,
            group_limit,
            offer_limits,
            token_hints,
            name,
            draining,
            max_inflight,
            timeout_secs,
            reason,
        }) => Change::Node {
            id,
            reason,
            draining,
            reserve_for,
            group_limit,
            offer_limits,
            token_hints,
            settings: Some(NodeSettings {
                name,
                max_inflight,
                timeout_secs,
            }),
        },
    };
    let s = app.publish(bearer(&h)?, rev, change).await?;
    Ok(Json(revision(&s)))
}

async fn operator(State(s): State<Shared>, req: Request, next: Next) -> Response {
    let checked = async {
        let token = bearer(req.headers())?;
        if token.starts_with("zs_") && single(req.headers(), "x-zato-console")? != Some("1") {
            return Err(Fault(401, "invalid_key"));
        }
        s.store.check_operator(token).await?;
        if req.uri().query().is_some() {
            return Err(INVALID);
        }
        Ok(next.run(req).await)
    }
    .await;
    reply(Uuid::new_v4(), checked)
}

async fn ready(State(s): State<Shared>) -> Result<&'static str, Fault> {
    s.store.ready().await?;
    Ok("ok")
}

fn revision(s: &Shared) -> Value {
    json!({"revision":s.revision,"digest":s.bundle.digest})
}
async fn status(State(s): State<Shared>) -> Json<Value> {
    Json(json!({"ready":true,"config":revision(&s)}))
}
async fn config(State(s): State<Shared>) -> impl IntoResponse {
    (
        [("etag", format!("\"{}\"", s.revision))],
        Json(revision(&s)),
    )
}
async fn deployments(State(s): State<Shared>) -> Json<Vec<Value>> {
    let obs = s.snapshot();
    Json(
        s.bundle
            .registry
            .deployments
            .iter()
            .map(|d| {
                let now=crate::sharing::now();
                let next=s.sharing.next(&d.id,now);
                let state = if next!=Some(now){"closed"}else{obs
                    .states
                    .get(&d.id)
                    .map(String::as_str)
                    .unwrap_or("unknown")};
                let inflight = obs.nodes.get(&d.id).copied().unwrap_or_default();
                let max_allowed = s.bundle.registry.capacity_groups[&d.capacity_group];
                let settings = s.activation.settings.get(&d.id);
                json!({"id":d.id,"provider":d.provider,"capacity_group":d.capacity_group,
              "kind":if s.upstreams.get(&d.id).is_some_and(|u|u.gateway.is_some()){"zato"}else{"openai"},
              "can_set_key":s.upstreams.get(&d.id).is_some_and(|u|u.can_set_key),
              "reserve_for":s.sharing.reserve_for.get(&d.capacity_group),
              "owner":s.bundle.document["registry.yaml"]["providers"].as_array().and_then(|p|p.iter().find(|r|r["id"]==d.provider)).map(|r|&r["label"]),
              "fixed_reserve":s.rules.reserve_for.contains_key(&d.capacity_group),
              "window":s.sharing.windows.get(&d.id),
              "app":d.app, "name":settings.map_or("", |n| n.name.as_str()),
              "draining":s.activation.drained.contains(&d.id), "inherits_limit":settings.is_none(),
              "max_allowed":max_allowed, "max_inflight":settings.map_or(max_allowed, |n| n.max_inflight),
              "timeout_secs":settings.map_or(NodeSettings::DEFAULT_TIMEOUT, |n| n.timeout_secs),
              "external":s.bundle.registry.provider(&d.provider).is_some_and(|p|p.data_policy=="external"),
              "state":state,"inflight":inflight,"next_open":next.filter(|n|*n!=now)})
            })
            .collect(),
    )
}

async fn directory(
    State(s): State<Shared>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Search {
        search: String,
        offset: u32,
    }
    let (q, _) = read_json::<Search>(req, 2048).await?;
    let mut result = s.store.directory(bearer(&h)?, q.search, q.offset).await?;
    for key in result["items"].as_array_mut().unwrap() {
        key["limits"] = json!(s.sharing.tenants.get(key["tenant"].as_str().unwrap()));
    }
    Ok(Json(result))
}

async fn tenant_access(
    State(s): State<Shared>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Access {
        tenant: String,
        enabled: bool,
        reason: String,
    }
    let (q, _) = read_json::<Access>(req, 4096).await?;
    Ok(Json(
        s.store
            .tenant_access(bearer(&h)?, q.tenant, q.enabled, q.reason)
            .await?,
    ))
}

async fn issue(
    State(s): State<Shared>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (grant, _) = read_json::<Grant>(req, 65536).await?;
    check_policy(&s, &grant.policy)?;
    let limits = s.sharing.tenants.get(&grant.tenant_id);
    let mut result = s.store.issue(bearer(&headers)?, grant).await?;
    if let Some(limits) = limits {
        result["limits"] = json!(limits);
    }
    Ok(Json(result))
}

fn check_policy(s: &Shared, policy: &selection::Policy) -> Result<(), Fault> {
    let registry = &s.bundle.registry;
    if policy
        .operations
        .iter()
        .any(|op| !s.bundle.routes.iter().any(|r| r.operation == *op))
        || policy.models.iter().any(|m| registry.model(m).is_none())
        || policy
            .providers
            .iter()
            .any(|id| registry.provider(id).is_none())
    {
        return Err(INVALID);
    }
    Ok(())
}

async fn edit_key(
    State(s): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let revision = expected(&headers)?;
    if revision != s.revision {
        return Err(Fault(412, "revision_conflict"));
    }
    let (change, _) = read_json::<EditKey>(req, 135168).await?;
    check_policy(&s, &change.settings.policy)?;
    Ok(Json(
        s.store
            .edit_key(bearer(&headers)?, id, revision, change)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    #[serde(default)]
    stop_streams: bool,
    reason: String,
}
async fn revoke(
    State(s): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (data, _) = read_json::<Revoke>(req, 4096).await?;
    let mut result = s
        .store
        .revoke(bearer(&headers)?, id.clone(), data.reason)
        .await?;
    if data.stop_streams {
        result["streams_signalled"] = json!(s.stop_streams(&id));
    }
    Ok(Json(result))
}
async fn preview(
    State(s): State<Shared>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (input, _) = read_json::<Preview>(req, 65536).await?;
    if input.key_id.is_empty()
        || input.model.is_empty()
        || input.profile.is_empty()
        || input.operation.is_empty()
        || input.features.iter().any(String::is_empty)
    {
        return Err(INVALID);
    }
    let identity = s
        .store
        .preview_as(bearer(&headers)?, input.key_id.clone())
        .await?;
    let r = &s.bundle.registry;
    let mut obs = s.snapshot();
    s.sharing
        .apply(&mut obs, &identity.tenant_id, crate::sharing::now());
    let offline = input.offline.clone();
    let busy = input.busy_group.clone();
    let mut q = input.requirements();
    apply_limit(&s, &identity, &mut q)?;
    let compute = |obs: &selection::Observations| {
        let plan = selection::rank(r, &q, &identity.policy, obs, false).map_err(policy_error)?;
        let mut v = plan.preview();
        v["revision"] = json!(s.revision);
        v["order"] = json!(
            plan.candidates
                .iter()
                .map(|c| &c.offer.id)
                .collect::<Vec<_>>()
        );
        Ok::<_, Fault>(v)
    };
    let mut result = compute(&obs)?;
    if offline.is_some() || busy.is_some() {
        if let Some(node) = offline {
            if !r.deployments.iter().any(|d| d.id == node) {
                return Err(INVALID);
            }
            obs.states.insert(node, "offline".into());
        }
        if let Some(group) = busy {
            let max = *r.capacity_groups.get(&group).ok_or(INVALID)?;
            obs.groups.insert(group, max);
        }
        result["simulation"] = compute(&obs)?;
    }
    Ok(Json(result))
}

fn apply_limit(
    s: &Shared,
    identity: &zato::auth::Identity,
    q: &mut selection::Request,
) -> Result<(), Fault> {
    let cap = s
        .sharing
        .tenants
        .get(&identity.tenant_id)
        .and_then(|t| t.output);
    crate::http::apply_output_policy(q, cap)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rehearsal {
    digest: String,
    cases: Vec<Preview>,
}

async fn rehearse(
    State(app): State<Runtime>,
    State(s): State<Shared>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (data, _) = read_json::<Rehearsal>(req, 131072).await?;
    if !(1..=64).contains(&data.cases.len()) || !digest_id(&data.digest) {
        return Err(INVALID);
    }
    let next = app.review(data.digest.clone()).await?;
    let space_conflict = match s.store.check_spaces(next.bundle.clone()).await {
        Ok(()) => false,
        Err(zato::auth::Error::SpaceConflict) => true,
        Err(e) => return Err(e.into()),
    };
    let mut rows = Vec::new();
    let mut identities = BTreeMap::new();
    for case in data.cases {
        if case.offline.is_some() || case.busy_group.is_some() {
            return Err(INVALID);
        }
        if !identities.contains_key(&case.key_id) {
            let id = s.store.preview_as(bearer(&h)?, case.key_id.clone()).await?;
            identities.insert(case.key_id.clone(), id);
        }
        let identity = &identities[&case.key_id];
        let mut q = case.requirements();
        apply_limit(&s, identity, &mut q)?;
        let evaluate = |r: &zato::registry::Registry| {
            let mut obs = selection::Observations::default();
            for d in &r.deployments {
                obs.states.insert(d.id.clone(), "ready".into());
            }
            let fp = r
                .resolve_model(&q.model)
                .and_then(|(m, _)| m.output_fingerprint.as_ref());
            match selection::rank(r, &q, &identity.policy, &obs, false) {
                Err(reason) => json!({"error":reason,"fingerprint":fp}),
                Ok(plan) => {
                    let target = plan.candidates.first();
                    let external_providers: BTreeSet<_> = plan
                        .candidates
                        .iter()
                        .filter_map(|c| {
                            let p = r.provider(&c.deployment.provider)?;
                            (p.data_policy != "private" || !p.processing_chain_private)
                                .then_some(&c.deployment.provider)
                        })
                        .collect();
                    json!({"selected":target.map(|c|&c.offer.id),"provider":target.map(|c|&c.deployment.provider),
                       "resolved":target.map(|c|&c.offer.model),"node":target.map(|c|&c.deployment.id),
                       "model_revision":target.and_then(|c|r.model(&c.offer.model)).map(|m|&m.revision),
                       "external":target.and_then(|c|r.provider(&c.deployment.provider)).map(|p|p.data_policy!="private" || !p.processing_chain_private),
                       "external_providers":external_providers,"fingerprint":fp,"rejected":plan.rejected})
                }
            }
        };
        let before = evaluate(&s.bundle.registry);
        let after = evaluate(&next.bundle.registry);
        let added: Vec<_> = after["external_providers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|id| {
                !before["external_providers"]
                    .as_array()
                    .is_some_and(|p| p.contains(id))
            })
            .collect();
        rows.push(json!({"new_external_providers":added,"model":q.model,"before":before,"after":after,"lost":!before["selected"].is_null() && after["selected"].is_null(),
            "became_external":before["external"]!=true && after["external"]==true,"space_changed":before["fingerprint"]!=after["fingerprint"]}));
    }
    Ok(Json(
        json!({"revision":s.revision,"digest":data.digest,"space_conflict":space_conflict,"cases":rows}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckModel {
    #[serde(default)]
    case: ChatProbe,
    node: String,
    model: String,
    stream: bool,
    external: bool,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatProbe {
    #[default]
    Basic,
    Tools,
    Reasoning,
    Unicode,
}

async fn check_model(
    State(s): State<Shared>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    use zato::{
        auth::Identity,
        registry::{CHAT, CHAT_PROFILE},
        selection::Policy,
        usage::Trace,
    };
    if expected(&headers)? != s.revision {
        return Err(Fault(412, "revision_conflict"));
    }
    let (check, _) = read_json::<CheckModel>(req, 2048).await?;
    let d = s.bundle.registry.deployment(&check.node).ok_or(INVALID)?;
    let policy = Policy {
        gateway: false,
        operations: vec![CHAT.into()],
        providers: vec![d.provider.clone()],
        models: vec![check.model.clone()],
        private_only: !check.external,
        allow_fallbacks: false,
        max_inflight: 1,
    };
    let identity = Identity {
        tenant_id: String::new(),
        key_id: String::new(),
        policy: policy.into(),
        expires_at: None,
    };
    let _global = s.global_permit()?;
    let mut q = selection::Request {
        operation: CHAT.into(),
        profile: CHAT_PROFILE.into(),
        model: check.model.clone(),
        deployment_pin: Some(d.id.clone()),
        ..Default::default()
    };
    // Exercise the same parser and constraints as real traffic. No user-supplied content.
    let mut body = json!({"model":check.model,"messages":[{"role":"user","content":"Reply with pong."}],"max_tokens":16});
    let variant = match check.case {
        ChatProbe::Basic => "",
        ChatProbe::Tools => {
            body["tools"] = json!([{"type":"function","function":{"name":"ping","parameters":{"type":"object","properties":{}}}}]);
            "tools"
        }
        ChatProbe::Reasoning => {
            body["reasoning_effort"] = json!("none");
            "reasoning_effort"
        }
        ChatProbe::Unicode => {
            body["messages"][0]["content"] = json!("🍵 茶 · Reply with pong.");
            "unicode"
        }
    };
    if check.stream {
        body["stream"] = json!(true);
    }
    let input = serde_json::to_vec(&body).map_err(|_| INVALID)?;
    let mut chat: crate::chat::Chat = serde_json::from_slice(&input).map_err(|_| INVALID)?;
    chat.validate(&mut q, None)?;
    q.input_bytes = input.len() as i64;
    let (candidate, permit) = s.reserve_check(&q, &identity)?;
    let o = candidate.offer;
    body["model"] = json!(o.upstream_model);
    let len = body.to_string().len();
    if len as u64 > o.limits.max_input_bytes || !permit.ready() {
        return Err(INVALID);
    }
    let binding = s.bundle.binding(d, o).ok_or(INVALID)?;
    let mut trace = Trace::begin(
        Uuid::new_v4(),
        s.revision,
        s.recent.clone(),
        "check.chat",
        CHAT_PROFILE,
        "/admin/v1/check-model",
    );
    trace.check_mode(check.stream, variant);
    trace.model_revision(s.bundle.registry.model(&o.model));
    trace.quote = s.discovery.quote(d, o);
    trace.attempt(&o.model, &o.model, &d.provider, &d.id, len);
    let request = s.upstreams[&d.id]
        .routed(&binding.path, s.gateway_id, &[], o)?
        .json(&body)
        .timeout(std::time::Duration::from_secs(30));
    use crate::health::Verdict;
    let mut verdict = Verdict::TransportError;
    let result = async {
        let res = trace.upstream(request.send()).await.map_err(|e| {
            if e.is_timeout() {
                crate::http::TIMEOUT.1
            } else {
                "transport"
            }
        })?;
        trace.headers(res.status().as_u16());
        if res.status() != 200 {
            let error = crate::http::provider::Rejection::from_response(&res, o.relay.is_some());
            verdict = Verdict::HttpStatus(error);
            return Err(error.fault.1);
        }
        verdict = Verdict::ContractError;
        if res.headers().contains_key("content-encoding")
            || !crate::http::content_type(
                res.headers(),
                if check.stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
        {
            return Err("content_type");
        }
        if check.stream {
            verdict = Verdict::StreamIncomplete;
        }
        let bytes = crate::dispatch::read_response(res, &mut trace, 131072)
            .await
            .map_err(|e| {
                if e.0 == 504 {
                    verdict = Verdict::TransportError;
                    e.1
                } else {
                    "incomplete"
                }
            })?;
        if check.stream {
            verdict = Verdict::StreamContractError;
            crate::stream::check_chat(&bytes, o.response_model(), &mut trace.usage)
        } else {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid_json")?;
            crate::chat::validate_chat_completion(&v, o.response_model())?;
            trace.usage.observe_chat(&v);
            Ok(())
        }
    }
    .await;
    permit.report(
        if result.is_ok() {
            Verdict::Valid
        } else {
            verdict
        },
        trace.elapsed(),
    );
    let outcome = result.err().unwrap_or("ok");
    let status = match verdict {
        Verdict::HttpStatus(error) => error.fault.0,
        _ if outcome == "ok" => 200,
        _ if outcome == crate::http::TIMEOUT.1 => 504,
        _ => 502,
    };
    trace.finish(status, outcome);
    Ok(Json(
        json!({"outcome":outcome,"id":trace.id.to_string(),"stream":check.stream,"node":d.id,"model":o.model}),
    ))
}
