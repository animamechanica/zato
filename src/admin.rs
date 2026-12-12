//! Private router. No route in this module is mounted on the data listener.
use crate::{
    http::{Fault, INVALID, bearer, policy_error, read_json, reply},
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
use uuid::Uuid;
use zato::{
    auth::Grant,
    registry::CHAT,
    selection::{self, Preview},
};

pub fn router(s: Runtime) -> Router {
    Router::new()
        .route("/admin/v1/status", get(status))
        .route("/admin/v1/config", get(config))
        .route("/admin/v1/config/validate", post(validate))
        .route("/admin/v1/config/activate", post(activate))
        .route("/admin/v1/deployments/{id}/drain", post(drain))
        .route("/admin/v1/console/inspect", post(inspect))
        .route("/admin/v1/console/packages", get(packages))
        .route("/admin/v1/console", get(console))
        .route("/admin/v1/deployments", get(deployments))
        .route("/admin/v1/keys", post(issue))
        .route("/admin/v1/keys/{id}/revoke", post(revoke))
        .route("/admin/v1/route-preview", post(preview))
        .route_layer(middleware::from_fn_with_state(s.clone(), operator))
        .route(
            "/forms.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../extensions/console/forms.js"),
                )
            }),
        )
        .route(
            "/",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../extensions/console/index.html"),
                )
            }),
        )
        .route(
            "/console.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../extensions/console/console.js"),
                )
            }),
        )
        .route(
            "/console.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_str!("../extensions/console/console.css"),
                )
            }),
        )
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .with_state(s)
}

fn asset(mime: &'static str, text: &'static str) -> impl IntoResponse {
    (
        [
            ("content-type", mime),
            ("cache-control", "no-store"),
            ("x-frame-options", "DENY"),
            ("x-content-type-options", "nosniff"),
            (
                "content-security-policy",
                "default-src 'self'; connect-src 'self' http://127.0.0.1:*; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'",
            ),
        ],
        text,
    )
}

async fn console(State(s): State<Shared>, h: HeaderMap) -> Result<Json<Value>, Fault> {
    let mut keys = s.store.active_grants(bearer(&h)?).await?;
    let more = keys.len() > 100;
    keys.truncate(100);
    let r = &s.bundle.registry;
    let models: Vec<_> = r
        .models
        .iter()
        .filter_map(|m| {
            let mut offers = Vec::new();
            for d in r.deployments.iter().filter(|d| d.enabled) {
                for o in d.offerings.iter().filter(|o| o.approved && o.model == m.id) {
                    let tokens = match o.domains.get("max_tokens") {
                        Some(zato::registry::Domain::Range { min, max }) => Some([min, max]),
                        _ => None,
                    };
                    offers.push(
                        json!({"id":o.id,"node":d.id,"provider":d.provider,"tokens":tokens,
                    "features":o.features,"limit":o.limits.max_inflight}),
                    );
                }
            }
            let aliases: Vec<_> = r
                .aliases
                .iter()
                .filter(|(_, id)| **id == m.id)
                .map(|(alias, _)| alias)
                .collect();
            (!offers.is_empty())
                .then(|| json!({"id":m.id,"revision":m.revision,"aliases":aliases,"offers":offers}))
        })
        .collect();
    let Json(mut nodes) = deployments(State(s.clone())).await;
    for node in &mut nodes {
        let id = node["id"].as_str().unwrap();
        let age = s.probe_age(id);
        node["probe_age"] = json!(age);
    }
    Ok(Json(
        json!({"config":revision(&s),"nodes":nodes,"models":models,"data_port":s.data_port,
         "keys":keys,"more_keys":more,"requests":s.recent.snapshot()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Digest {
    digest: String,
}

fn expected(h: &HeaderMap) -> Result<i64, Fault> {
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
    let valid = app.stage(digest.clone()).await.is_ok();
    let errors = if valid {
        vec![]
    } else {
        vec!["package_missing_or_invalid"]
    };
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
        Json(json!({"base":base,"staged":candidates}))
    })
    .await
    .map_err(|_| crate::http::UNAVAILABLE)
}

async fn inspect(State(app): State<Runtime>, req: Request) -> Result<Json<Value>, Fault> {
    let (Digest { digest }, _) = read_json(req, 512).await?;
    let candidate = app.stage(digest).await?;
    let nodes: Vec<_> = candidate
        .bundle
        .registry
        .deployments
        .iter()
        .filter(|d| d.enabled && d.offerings.iter().any(|o| o.approved))
        .map(|d| json!({"id":d.id,"provider":d.provider}))
        .collect();
    Ok(Json(
        json!({"nodes":nodes,"aliases":candidate.bundle.registry.aliases}),
    ))
}

async fn activate(
    State(app): State<Runtime>,
    h: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let rev = expected(&h)?;
    let (Digest { digest }, _) = read_json(req, 512).await?;
    let s = app
        .publish(bearer(&h)?, rev, Change::Activate(digest))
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
    let (Revoke { reason }, _) = read_json(req, 4096).await?;
    let s = app
        .publish(bearer(&h)?, rev, Change::Drain(id, reason))
        .await?;
    Ok(Json(revision(&s)))
}

async fn operator(State(s): State<Shared>, req: Request, next: Next) -> Response {
    let checked = async {
        s.store.check_operator(bearer(req.headers())?).await?;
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
                let state = obs
                    .states
                    .get(&d.id)
                    .map(String::as_str)
                    .unwrap_or("unknown");
                let inflight: usize = d
                    .offerings
                    .iter()
                    .filter_map(|o| obs.inflight.get(&o.id))
                    .sum();
                json!({"id":d.id,"provider":d.provider,"capacity_group":d.capacity_group,
              "state":state,"inflight":inflight})
            })
            .collect(),
    )
}

async fn issue(
    State(s): State<Shared>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (grant, _) = read_json::<Grant>(req, 65536).await?;
    let registry = &s.bundle.registry;
    if grant.policy.operations.iter().any(|op| op != CHAT)
        || grant
            .policy
            .models
            .iter()
            .any(|m| registry.model(m).is_none())
        || grant
            .policy
            .providers
            .iter()
            .any(|id| registry.provider(id).is_none())
    {
        return Err(INVALID);
    }
    Ok(Json(s.store.issue(bearer(&headers)?, grant).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    reason: String,
}
async fn revoke(
    State(s): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Result<Json<Value>, Fault> {
    let (data, _) = read_json::<Revoke>(req, 4096).await?;
    Ok(Json(
        s.store.revoke(bearer(&headers)?, id, data.reason).await?,
    ))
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
    let plan = selection::select(
        &s.bundle.registry,
        &input.requirements(),
        &identity.policy,
        &s.snapshot(),
        false,
    )
    .map_err(policy_error)?;
    Ok(Json(plan.preview()))
}
