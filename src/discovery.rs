//! Operator-only inventory. Only an independently checked, exact revision
//! replacement can enter the automatic publication path.
mod audio;
mod connect;
mod credential;
mod relay;
pub use credential::replace_key;
mod package;
use crate::{
    http::{self, Fault, INVALID, UNAVAILABLE, UPSTREAM},
    server::{Change, Runtime, Server, Shared},
    sharing::now,
};
use axum::{
    Json,
    extract::{Request, State},
    http::HeaderMap,
};
pub use connect::connect;
use package::prepare;
pub(crate) use package::stage as stage_package;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};
use zato::registry::revision_family as family;
use zato::{
    auth::DiscoveryMode as Mode,
    pricing::{Pricing, Quote, Rates},
    registry::{Bundle, CHAT, Deployment, EMBED, Offer, RESPONSES, TokenHints},
};

const CONFLICT: Fault = Fault(412, "revision_conflict");
const INTERVAL: i64 = 300;

#[derive(Default, Clone)]
struct Scan {
    gateway: Option<String>,
    revision: Option<i64>,
    capabilities: HashMap<String, Vec<Value>>,
    aliases: HashMap<String, Vec<String>>,
    attempted: i64,
    checked: i64,
    ids: BTreeSet<String>,
    profiles: HashMap<String, Vec<String>>,
    tokens: HashMap<String, TokenHints>,
    prices: HashMap<String, Rates>,
    media: HashMap<String, Vec<String>>,
    audio_info: HashMap<String, audio::Info>,
    audio: HashMap<String, &'static str>,
    error: Option<&'static str>,
    missing: HashSet<String>,
    updated: Option<String>,
}
#[derive(Default)]
pub struct Cache {
    scans: Mutex<HashMap<String, Scan>>,
    lock: tokio::sync::Mutex<()>,
}
fn supported(o: &Offer) -> bool {
    o.approved && matches!(o.operation.as_str(), CHAT | RESPONSES | EMBED)
}
fn mode(s: &Server, id: &str) -> Mode {
    s.activation.discovery.get(id).copied().unwrap_or_default()
}
fn external(s: &Server, d: &Deployment) -> bool {
    s.bundle
        .registry
        .provider(&d.provider)
        .is_none_or(|p| p.data_policy != "private" || !p.processing_chain_private)
}
fn updates(d: &Deployment, ids: &BTreeSet<String>) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    for o in d.offerings.iter().filter(|o| supported(o)) {
        let old = &o.upstream_model;
        let Some(base) = family(old) else { continue };
        if d.disabled_models.contains(old)
            || ids.contains(old)
            || !seen.insert(old)
            || d.offerings.iter().any(|other| {
                supported(other)
                    && other.upstream_model != *old
                    && family(&other.upstream_model) == Some(base)
            })
        {
            continue;
        }
        let mut next = ids.iter().filter(|id| family(id) == Some(base));
        if let Some(new) = next.next()
            && next.next().is_none()
            && !d.offerings.iter().any(|o| &o.upstream_model == new)
        {
            pairs.push((old.clone(), new.clone()));
        }
    }
    pairs
}
fn diff(bundle: &Bundle, d: &Deployment, scan: &Scan) -> Vec<Value> {
    if scan.gateway.is_some() {
        return relay::rows(d, scan);
    }
    let pairs = updates(d, &scan.ids);
    let known: BTreeSet<_> = d
        .offerings
        .iter()
        .filter(|o| o.approved)
        .map(|o| &o.upstream_model)
        .collect();
    let mut rows = Vec::new();
    let vectors = d
        .offerings
        .iter()
        .any(|o| supported(o) && o.operation == EMBED);
    for old in &known {
        let next = pairs.iter().find(|(prev, _)| prev == *old).map(|p| &p.1);
        let status = if d.disabled_models.contains(*old) {
            "disabled"
        } else if scan.checked == 0 {
            "unknown"
        } else if next.is_some() {
            "changed"
        } else if scan.ids.contains(*old) {
            "active"
        } else {
            "missing"
        };
        let gated = d
            .offerings
            .iter()
            .any(|o| supported(o) && &o.upstream_model == *old);
        let chat = d
            .offerings
            .iter()
            .any(|o| supported(o) && o.operation == CHAT && &o.upstream_model == *old);
        rows.push(
            json!({"id":old,"status":status,"gated":gated,"next":next,"chat":chat,"vectors":vectors&&!chat,
                   "token_hints":scan.tokens.get(next.unwrap_or(old)), "media":scan.media.get(next.unwrap_or(old))}),
        );
    }
    let bases: HashSet<_> = scan.ids.iter().filter_map(|id| family(id)).collect();
    // One provider endpoint may be split across nodes with different keys.
    // Present existing routes without assuming credentials are interchangeable.
    let mut linked = HashMap::new();
    for peer in &bundle.registry.deployments {
        if peer.enabled
            && peer.id != d.id
            && peer.base_url.trim_end_matches('/') == d.base_url.trim_end_matches('/')
        {
            for o in peer.offerings.iter().filter(|o| peer.routes(o)) {
                linked
                    .entry((&o.upstream_model, &o.operation))
                    .or_insert((&peer.id, &o.model));
            }
        }
    }
    for id in &scan.ids {
        if known.contains(id)
            || pairs.iter().any(|(_, next)| next == id)
            || bases.contains(id.as_str())
        {
            continue;
        }
        let profiles = &scan.profiles[id];
        let existing = profiles.iter().find_map(|op| linked.get(&(id, op)));
        let status = if profiles.len() == 1 && existing.is_some() {
            "linked"
        } else {
            "new"
        };
        rows.push(json!({
            "id":id,"status":status,"profiles":profiles,"audio":scan.audio.get(id),"audio_info":scan.audio_info.get(id),"media":scan.media.get(id),"token_hints":scan.tokens.get(id),
            "linked":existing.map(|(node,model)|json!({"node":node,"model":model})),
            "vectors":vectors && profiles.iter().any(|p|p==EMBED),
            "chat":profiles.iter().any(|p|p==CHAT)&&d.offerings.iter().any(|o|supported(o)&&o.operation==CHAT)
        }));
    }
    rows
}
// Do not infer the output allowance from the context window or a probe.
fn advertised_tokens(row: &Value) -> TokenHints {
    let count = |names: &[&str]| {
        [
            row,
            &row["top_provider"],
            &row["capabilities"],
            &row["meta"],
        ]
        .into_iter()
        .find_map(|source| {
            names.iter().find_map(|&name| {
                std::num::NonZeroU32::new(u32::try_from(source[name].as_u64()?).ok()?)
            })
        })
    };
    TokenHints {
        context: count(&[
            "context_length",
            "context_window",
            "max_context_tokens",
            "max_context_length",
            "max_model_len",
            "n_ctx",
        ]),
        output: count(&["max_output_tokens", "max_completion_tokens"]),
    }
}

impl Cache {
    fn rates(&self, d: &Deployment, o: &Offer) -> Option<Rates> {
        let scans = self.scans.lock().unwrap();
        match scans.get(&d.id).filter(|s| s.checked != 0) {
            Some(s) => s.prices.get(&o.upstream_model)?.for_operation(&o.operation),
            None => o.provider_pricing,
        }
    }

    pub fn quote(&self, d: &Deployment, o: &Offer) -> Option<Box<Quote>> {
        let manual = o.pricing;
        let provider = if manual.rate.is_none() {
            self.rates(d, o)
        } else {
            None
        };
        (manual != Pricing::default() || provider.is_some())
            .then(|| Box::new(Quote { manual, provider }))
    }

    pub fn describe_pricing(&self, row: &mut Value, d: &Deployment, o: &Offer) {
        if o.pricing != Pricing::default() {
            row["pricing"] = json!(o.pricing);
        }
        if let Some(rate) = self.rates(d, o) {
            row["provider_pricing"] = json!(rate);
        }
    }

    // Token hints are only for the catalog and console.
    pub fn provider_tokens(
        &self,
        d: &Deployment,
        o: &Offer,
    ) -> (TokenHints, Option<std::num::NonZeroU32>) {
        let scans = self.scans.lock().unwrap();
        let scan = scans.get(&d.id).filter(|s| s.checked != 0);
        if let Some(relay) = &o.relay {
            if let Some(row) = scan
                .and_then(|s| s.capabilities.get(&o.upstream_model))
                .and_then(|rows| rows.iter().find(|row| relay::same(o, row)))
            {
                return (relay::hints(row), relay::output_limit(row));
            }
            return (o.provider_tokens, relay.output_limit);
        }
        let hints = scan
            .and_then(|s| s.tokens.get(&o.upstream_model))
            .copied()
            .unwrap_or(o.provider_tokens);
        (hints, None)
    }

    pub fn describe_tokens(&self, row: &mut Value, d: &Deployment, o: &Offer) {
        if matches!(o.operation.as_str(), CHAT | RESPONSES) {
            let (detected, peer) = self.provider_tokens(d, o);
            row["token_hints"] = json!(TokenHints {
                context: o.token_hints.context.or(detected.context),
                output: o.token_hints.output.or(detected.output),
            });
            if let Some(limit) = peer {
                row["peer_output_limit"] = json!(limit);
            }
        }
    }

    pub fn carry(&self, bundle: &Bundle, state: &zato::auth::Activation) -> Self {
        let mut cache = Self::default();
        for d in &bundle.registry.deployments {
            if state.discovery.contains_key(&d.id) {
                let mut scan = self.get(&d.id);
                if scan.checked != 0 {
                    scan.missing = scan.missing_offers(d);
                    scan.updated = None;
                    cache.scans.get_mut().unwrap().insert(d.id.clone(), scan);
                }
            }
        }
        cache
    }
    fn due(&self, id: &str) -> bool {
        self.scans
            .lock()
            .unwrap()
            .get(id)
            .is_none_or(|scan| now() - scan.attempted >= INTERVAL)
    }

    pub fn without(&self, id: &str) -> Self {
        let mut next = Self::default();
        let scans = self.scans.lock().unwrap();
        next.scans.get_mut().unwrap().extend(
            scans
                .iter()
                .filter(|(k, _)| k.as_str() != id)
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        next
    }
    pub fn missing_for(
        &self,
        nodes: Option<&std::collections::HashMap<String, String>>,
    ) -> HashSet<String> {
        let scans = self.scans.lock().unwrap();
        if let Some(nodes) = nodes {
            nodes
                .keys()
                .filter_map(|id| scans.get(id))
                .flat_map(|x| x.missing.iter().cloned())
                .collect()
        } else {
            scans
                .values()
                .flat_map(|x| x.missing.iter().cloned())
                .collect()
        }
    }
    fn get(&self, id: &str) -> Scan {
        self.scans
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_default()
    }
    pub fn summary(&self, s: &Server, id: &str) -> Value {
        let Some(d) = s
            .bundle
            .registry
            .deployments
            .iter()
            .find(|d| d.id == id && d.offerings.iter().any(|o| o.approved))
        else {
            return Value::Null;
        };
        let scan = self.get(id);
        let changes = diff(&s.bundle, d, &scan)
            .iter()
            .filter(|r| {
                !matches!(
                    r["status"].as_str(),
                    Some("active" | "unknown" | "linked" | "disabled")
                )
            })
            .count();
        let peer = s.upstreams.get(id).is_some_and(|up| up.gateway.is_some());
        json!({"mode":mode(s,id),"monitor_only":!peer && !d.offerings.iter().any(supported),"checked":scan.checked,"error":scan.error,"changes":changes,"updated":scan.updated})
    }
}

async fn read(
    request: reqwest::RequestBuilder,
    mime: &str,
    seconds: u64,
) -> Result<Vec<u8>, Fault> {
    let mut res = request
        .timeout(Duration::from_secs(seconds))
        .send()
        .await
        .map_err(|_| UPSTREAM)?;
    if res.status().as_u16() == 508 {
        return Err(crate::peer::LOOP);
    }
    if matches!(res.status().as_u16(), 401 | 403) {
        return Err(Fault(502, "provider_denied"));
    }
    if res.status() != 200 || !http::content_type(res.headers(), mime) {
        return Err(UPSTREAM);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| UPSTREAM)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(UPSTREAM);
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}
impl Scan {
    fn price_offer(&self, offer: &mut Value) {
        if let Some(rate) = self
            .prices
            .get(offer["upstream_model"].as_str().unwrap_or_default())
            .and_then(|rate| rate.for_operation(offer["operation"].as_str()?))
        {
            offer["provider_pricing"] = json!(rate);
        } else if let Some(o) = offer.as_object_mut() {
            o.remove("provider_pricing");
        }
    }
}

async fn inventory(upstream: &crate::transport::Upstream) -> Result<Scan, Fault> {
    if let Some(id) = &upstream.gateway {
        return relay::inventory(upstream, id).await;
    }
    let bytes = read(
        upstream.request(reqwest::Method::GET, "/v1/models"),
        "application/json",
        5,
    )
    .await?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
    let data = body["data"].as_array().ok_or(UPSTREAM)?;
    if data.len() > 2048
        || body["has_more"] == true
        || !body["error"].is_null()
        || !body["next"].is_null()
    {
        return Err(UPSTREAM);
    }
    let mut catalog = Scan::default();
    for row in data {
        let id = row["id"].as_str().ok_or(UPSTREAM)?;
        if id.is_empty()
            || id.len() > 256
            || id.chars().any(char::is_control)
            || !catalog.ids.insert(id.to_owned())
        {
            return Err(UPSTREAM);
        }
        catalog
            .profiles
            .insert(id.to_owned(), connect::profiles(row, upstream.external));
        catalog.tokens.insert(id.to_owned(), advertised_tokens(row));
        if let Some(rate) = Rates::advertised(row) {
            catalog.prices.insert(id.to_owned(), rate);
        }
        catalog
            .media
            .insert(id.to_owned(), crate::chat::media::advertised(row));
        if catalog.profiles[id].iter().any(|op| audio::supported(op)) {
            catalog
                .audio_info
                .insert(id.to_owned(), audio::Info::parse(row));
        }
        if let Some(caps) = row["capabilities"].as_array()
            && let Some(kind) = ["diarization", "vad"]
                .into_iter()
                .find(|k| caps.iter().any(|c| c == *k))
        {
            catalog.audio.insert(id.to_owned(), kind);
        }
    }
    Ok(catalog)
}
fn missing(d: &Deployment, ids: &BTreeSet<String>) -> HashSet<String> {
    d.offerings
        .iter()
        .filter(|o| supported(o) && !ids.contains(&o.upstream_model))
        .map(|o| o.id.clone())
        .collect()
}
async fn events(s: &Shared, d: &Deployment, ids: Option<BTreeSet<String>>) -> Option<Vec<Value>> {
    let history = s.recent.history.clone()?;
    let node = d.id.clone();
    tokio::task::spawn_blocking(move || history.catalog(&node, ids.as_ref()))
        .await
        .ok()?
        .ok()
}
async fn scan(s: &Shared, d: &Deployment) -> Result<Scan, Fault> {
    let at = now();
    if s.sharing.next(&d.id, at) != Some(at) || s.activation.drained.contains(&d.id) {
        return Err(UNAVAILABLE);
    }
    let mut result = s.discovery.get(&d.id);
    result.attempted = at;
    match inventory(&s.upstreams[&d.id]).await {
        Ok(catalog) => {
            result = catalog;
            result.attempted = at;
            result.checked = now();
            result.error = None;
            result.missing = result.missing_offers(d);
            events(s, d, Some(result.ids.clone())).await;
        }
        Err(_) => result.error = Some("catalog"),
    }
    s.discovery
        .scans
        .lock()
        .unwrap()
        .insert(d.id.clone(), result.clone());
    Ok(result)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    View,
    Scan,
    Model {
        id: String,
        enabled: bool,
    },
    Chat {
        offer: String,
        max_input_bytes: Option<usize>,
        max_tokens: Option<u32>,
        media: Option<Vec<String>>,
        #[serde(default)]
        external: bool,
    },
    Mode {
        mode: Mode,
    },
    Prepare {
        id: String,
        #[serde(default)]
        external: bool,
        #[serde(default)]
        vectors: bool,
    },
}
#[derive(Deserialize)]
struct Command {
    node: String,
    #[serde(flatten)]
    action: Action,
}
pub async fn handle(
    State(app): State<Runtime>,
    State(s): State<Shared>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    if crate::admin::expected(&h)? != s.revision {
        return Err(CONFLICT);
    }
    let (cmd, _) = http::read_json::<Command>(req, 2048).await?;
    let d = s
        .bundle
        .registry
        .deployments
        .iter()
        .find(|d| {
            d.id == cmd.node
                && s.upstreams.contains_key(&d.id)
                && d.offerings.iter().any(|o| o.approved)
        })
        .ok_or(INVALID)?;
    let _guard = if matches!(cmd.action, Action::View) {
        None
    } else {
        Some(s.discovery.lock.try_lock().map_err(|_| UNAVAILABLE)?)
    };
    if app.current.read().unwrap().revision != s.revision {
        return Err(CONFLICT);
    }
    match cmd.action {
        Action::Model { id, enabled } => {
            let digest = package::set_model(&app, &s, d, id, enabled).await?;
            return Ok(Json(json!({"digest":digest})));
        }
        Action::Chat {
            offer,
            max_input_bytes,
            max_tokens,
            media,
            external: consent,
        } => {
            if s.upstreams[&d.id].gateway.is_some() || external(&s, d) && !consent {
                return Err(INVALID);
            }
            let o = d
                .offerings
                .iter()
                .find(|o| {
                    o.id == offer
                        && d.routes(o)
                        && o.operation == CHAT
                        && o.profile == zato::registry::CHAT_PROFILE
                        && o.relay.is_none()
                })
                .ok_or(INVALID)?;
            let digest = package::extend_chat(
                &app,
                &s,
                d,
                o,
                max_input_bytes,
                max_tokens,
                media.as_deref(),
            )
            .await?;
            return Ok(Json(json!({"digest":digest})));
        }
        Action::Mode { mode } => {
            if mode == Mode::Auto
                && (s.upstreams[&d.id].gateway.is_some()
                    || external(&s, d)
                    || !d
                        .offerings
                        .iter()
                        .any(|o| supported(o) && o.operation == CHAT))
            {
                return Err(INVALID);
            }
            let next = app
                .publish(
                    http::bearer(&h)?,
                    s.revision,
                    Change::Discovery(d.id.clone(), mode),
                )
                .await?;
            next.discovery
                .scans
                .lock()
                .unwrap()
                .entry(d.id.clone())
                .or_default()
                .attempted = 0;
            return Ok(Json(json!({"revision":next.revision})));
        }
        Action::Prepare {
            id,
            external: consent,
            vectors,
        } => {
            if d.disabled_models.contains(&id)
                || s.upstreams[&d.id].gateway.is_some()
                || external(&s, d) && !consent
            {
                return Err(INVALID);
            }
            let inv = scan(&s, d).await?;
            if inv.error.is_some() || !inv.ids.contains(&id) {
                return Err(UPSTREAM);
            }
            let prev = updates(d, &inv.ids)
                .into_iter()
                .find(|(_, next)| next == &id)
                .map(|p| p.0);
            let digest = prepare(
                &app,
                &s,
                d,
                &id,
                if vectors { None } else { prev.as_deref() },
                vectors,
                &inv,
            )
            .await?;
            return Ok(Json(json!({"digest":digest})));
        }
        Action::Scan => {
            let scanned = scan(&s, d).await?;
            if mode(&s, &d.id) == Mode::Auto
                && scanned.error.is_none()
                && !updates(d, &scanned.ids).is_empty()
            {
                s.discovery
                    .scans
                    .lock()
                    .unwrap()
                    .entry(d.id.clone())
                    .or_default()
                    .attempted = 0;
            }
        }
        Action::View => {}
    }
    let current = s.discovery.get(&d.id);
    Ok(Json(
        json!({"rows":diff(&s.bundle,d,&current),"summary":s.discovery.summary(&s,&d.id),"history":events(&s,d,None).await}),
    ))
}
pub async fn poll(app: Runtime) {
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let s = app.current.read().unwrap().clone();
        for d in &s.bundle.registry.deployments {
            if !s.background() || s.upgrading() {
                break;
            }
            let mode = mode(&s, &d.id);
            if mode == Mode::Manual
                || !s.upstreams.contains_key(&d.id)
                || !d.offerings.iter().any(|o| o.approved)
                || !s.ready(&d.id)
            {
                continue;
            }
            let Ok(_guard) = s.discovery.lock.try_lock() else {
                continue;
            };
            if !s.discovery.due(&d.id) {
                continue;
            }
            let Ok(inv) = scan(&s, d).await else { continue };
            if inv.error.is_some()
                || mode != Mode::Auto
                || s.upstreams[&d.id].gateway.is_some()
                || external(&s, d)
            {
                continue;
            }
            for (prev, next) in updates(d, &inv.ids) {
                let Some(offer) = d
                    .offerings
                    .iter()
                    .find(|o| supported(o) && o.operation == CHAT && o.upstream_model == prev)
                else {
                    continue;
                };
                // A revision changing what can leave the gateway needs review.
                let existing: BTreeSet<_> = offer
                    .features
                    .iter()
                    .filter(|f| crate::chat::media::is_media(f))
                    .collect();
                if existing != inv.media[&next].iter().collect() {
                    continue;
                }
                let result = async {
                    let digest = prepare(&app, &s, d, &next, Some(&prev), false, &inv).await?;
                    app.clone()
                        .publish(String::new(), s.revision, Change::Sync(digest))
                        .await
                }
                .await;
                match result {
                    Ok(active) => {
                        active
                            .discovery
                            .scans
                            .lock()
                            .unwrap()
                            .entry(d.id.clone())
                            .or_default()
                            .updated = Some(next);
                        break;
                    }
                    Err(_) => {
                        s.discovery
                            .scans
                            .lock()
                            .unwrap()
                            .entry(d.id.clone())
                            .or_default()
                            .error = Some("check")
                    }
                }
            }
        }
    }
}
