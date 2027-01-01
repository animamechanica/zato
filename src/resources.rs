//! A job is reserved before its only submission. Neither the client's next
//! preferred provider nor a reloaded alias is authoritative for existing jobs.
use crate::{
    dispatch::read_response,
    forwarded::TrustedProxies,
    http::{self, Fault, INVALID, UNAVAILABLE, UPSTREAM, bearer, content_type, single},
    media::{Music, artifact_type},
    server::{Permit, Shared},
    stream::{self, Kind},
};
use axum::{
    Extension, Json,
    body::to_bytes,
    extract::{ConnectInfo, Path, Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;
use zato::{
    auth::{
        Identity, NodeSettings,
        jobs::{Job, Owner, valid_upstream},
    },
    selection::{self, Candidate},
    usage::Trace,
};

const HIDDEN: Fault = Fault(404, "job_not_found");
const UNREACHABLE: Fault = Fault(503, "owner_unavailable");
const PENDING: Fault = Fault(409, "job_not_ready");
const UNKNOWN: Fault = Fault(503, "submission_indeterminate");

fn owner(s: &Shared, target: &Candidate<'_>) -> Result<Owner, Fault> {
    binding_owner(&s.bundle, &s.upstreams, &s.store, target)
}

pub(crate) fn binding_owner(
    bundle: &zato::registry::Bundle,
    upstreams: &std::collections::HashMap<String, crate::transport::Upstream>,
    store: &zato::auth::Store,
    target: &Candidate<'_>,
) -> Result<Owner, Fault> {
    let d = target.deployment;
    let o = target.offer;
    let r = &bundle.registry;
    let provider = r.provider(&d.provider).ok_or(UNREACHABLE)?;
    let model = r.model(&o.model).ok_or(UNREACHABLE)?;
    let binding = bundle.binding(d, o).ok_or(UNREACHABLE)?;
    let upstream = upstreams.get(&d.id).ok_or(UNREACHABLE)?;
    // Both a deployment name and a credential path can be reused. Bind the
    // actual loaded authorization to the endpoint without reopening the file.
    let mut hash = hmac_sha256::Hash::new();
    hash.update(
        json!([
            d.base_url,
            upstream.peer,
            d.app,
            d.auth.mode,
            d.auth.reference,
            o.id,
            o.upstream_model,
            model.revision,
            binding.path
        ])
        .to_string()
        .as_bytes(),
    );
    if let Some(tag) = upstream.job_credential_tag(store) {
        hash.update(tag);
    }
    Ok(Owner {
        deployment: d.id.clone(),
        provider: d.provider.clone(),
        operation: o.operation.clone(),
        profile: o.profile.clone(),
        model: o.model.clone(),
        signature: zato::hex(&hash.finalize()),
        private: provider.data_policy == "private" && provider.processing_chain_private,
    })
}

fn find_owner<'a>(s: &'a Shared, binding: &Owner) -> Result<Candidate<'a>, Fault> {
    let d = s
        .bundle
        .registry
        .deployment(&binding.deployment)
        .filter(|d| d.enabled)
        .ok_or(UNREACHABLE)?;
    for o in &d.offerings {
        if o.approved
            && o.operation == binding.operation
            && o.profile == binding.profile
            && o.model == binding.model
            && o.features.iter().any(|f| f == "durable_jobs")
        {
            let target = Candidate {
                deployment: d,
                offer: o,
            };
            if owner(s, &target)? == *binding {
                return Ok(target);
            }
        }
    }
    Err(UNREACHABLE)
}

fn view(job: &Job) -> Value {
    let path = format!("/api/v1/jobs/{}", job.id);
    let result = (job.status == "succeeded").then(|| format!("{path}/result"));
    json!({"id":job.id,"model":job.owner.model,"status":job.status,
        "status_url":path,"result_url":result})
}

fn created(job: &Job, uncertain: bool) -> Response {
    let mut response = if uncertain {
        UNKNOWN.into_response()
    } else {
        (StatusCode::ACCEPTED, Json(view(job))).into_response()
    };
    response.headers_mut().insert(
        "location",
        format!("/api/v1/jobs/{}", job.id).parse().unwrap(),
    );
    response
}

#[derive(Deserialize)]
struct Native {
    id: String,
    status: String,
    error: Option<Value>,
    result_expires_at: Option<u64>,
    result_expired: Option<bool>,
}

async fn update(
    s: &Shared,
    job: &Job,
    response: reqwest::Response,
    trace: &mut Trace,
) -> Result<(Job, Value), Fault> {
    if !content_type(response.headers(), "application/json")
        || response.headers().contains_key("content-encoding")
    {
        return Err(UPSTREAM);
    }
    let bytes = read_response(response, trace, 64 * 1024).await?;
    let native: Native = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
    if (native.error.is_some() && native.status != "failed")
        || !valid_upstream(&native.id)
        || job.upstream.as_ref().is_some_and(|id| id != &native.id)
    {
        return Err(UPSTREAM);
    }
    let (saved, completed) = s
        .store
        .job_transition(job.id.clone(), native.id, native.status)
        .await
        .map_err(|e| match e {
            zato::auth::Error::Unavailable => http::Fault::from(e),
            _ => UPSTREAM,
        })?;
    if completed {
        trace.generations(1);
    }
    let mut body = view(&saved);
    if saved.status == "succeeded" {
        if let Some(at) = native.result_expires_at {
            body["result_expires_at"] = json!(at);
        }
        if native.result_expired == Some(true) {
            body["result_expired"] = json!(true);
            body["result_url"] = Value::Null;
        }
    }
    Ok((saved, body))
}

pub async fn submit(
    s: &Shared,
    req: Request,
    mut q: selection::Request,
    identity: &Identity,
    token: &str,
    ip: IpAddr,
    trace: &mut Trace,
) -> Result<Response, Fault> {
    let key = single(req.headers(), "idempotency-key")?
        .filter(|k| {
            !k.is_empty()
                && k.len() <= 128
                && k.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
        })
        .ok_or(INVALID)?
        .to_string();
    let route = req.uri().path().to_owned();
    let mut music = Music::parse(req, &mut q).await?;
    let request = s.store.job_request(
        &route,
        &key,
        &json!([
            music,
            q.controls,
            q.provider_pin,
            q.deployment_pin,
            q.private_only
        ]),
    );
    if let Some(job) = s.store.job_replay(token.to_owned(), request).await? {
        return Ok(created(&job, false));
    }
    let (target, _permit) = s.reserve(&q, identity, None, trace)?;
    let d = target.deployment;
    let o = target.offer;
    let binding = s.bundle.binding(d, o).ok_or(UNAVAILABLE)?;
    music.model.clone_from(&o.upstream_model);
    let secs = s
        .activation
        .settings
        .get(&d.id)
        .map_or(NodeSettings::DEFAULT_TIMEOUT, |n| n.timeout_secs);
    let call = s.upstreams[&d.id]
        .inference(reqwest::Method::POST, &binding.path, trace.id, ip)
        .json(&music)
        .timeout(Duration::from_secs(secs));
    // Serialize the entire body before our final grant and revision check.
    // The SQLite commit accepts this job even if a drain starts afterwards.
    if !s.ready(&d.id) {
        return Err(UNAVAILABLE);
    }
    let (job, new) = s
        .store
        .job_begin_limited(
            token.to_owned(),
            s.revision,
            request,
            owner(s, &target)?,
            s.sharing
                .tenants
                .get(&identity.tenant_id)
                .and_then(|l| l.music_per_day),
        )
        .await?;
    if !new {
        return Ok(created(&job, false));
    }
    // From here on a cancellation, timeout or lost acknowledgement must not
    // release the idempotency key. Only the original app can resolve it.
    trace.model_revision(s.bundle.registry.model(&o.model));
    trace.quote = s.discovery.quote(d, o);
    trace.attempt(
        &q.model,
        &o.model,
        &d.provider,
        &d.id,
        q.input_bytes as usize,
    );
    let result = trace
        .upstream(call.header("idempotency-key", &job.id).send())
        .await;
    s.response(&d.id, result.as_ref().map_or(502, |r| r.status().as_u16()));
    if let Ok(response) = result {
        trace.headers(response.status().as_u16());
        if response.status() == 202
            && let Ok((saved, _)) = update(s, &job, response, trace).await
        {
            return Ok(created(&saved, false));
        }
    }
    Ok(created(&job, true))
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Status,
    Cancel,
    Result,
}
enum Follow {
    Status(Value),
    Result(reqwest::Response, Permit, &'static str),
}

async fn follow(
    s: &Shared,
    job: Job,
    action: Action,
    ip: IpAddr,
    trace: &mut Trace,
) -> Result<Follow, Fault> {
    if action == Action::Result && job.status != "succeeded" {
        return Err(PENDING);
    }
    if action != Action::Status && job.upstream.is_none() {
        return Err(PENDING);
    }
    let target = find_owner(s, &job.owner)?;
    let d = target.deployment;
    let offer = s.owner_permit(&target)?;
    let mut path = match &job.upstream {
        Some(id) if valid_upstream(id) => format!("/api/v1/jobs/{id}"),
        Some(_) => return Err(UNREACHABLE),
        None => format!("/api/v1/jobs/by-key/{}", job.id),
    };
    let method = match action {
        Action::Status => Method::GET,
        Action::Cancel => {
            if matches!(job.status.as_str(), "cancelled" | "succeeded" | "failed") {
                return Ok(Follow::Status(view(&job)));
            }
            path.push_str("/cancel");
            Method::POST
        }
        Action::Result => {
            path.push_str("/result");
            Method::GET
        }
    };
    trace.model_revision(s.bundle.registry.model(&job.owner.model));
    trace.attempt(&job.owner.model, &job.owner.model, &d.provider, &d.id, 0);
    let request = s.upstreams[&d.id]
        .inference(method, &path, trace.id, ip)
        // The adapter must check this binding atomically before acting on a
        // native ID, even after a reset of its own job store.
        .header("x-zato-job-id", &job.id)
        .timeout(Duration::from_secs(if action == Action::Result {
            600
        } else {
            30
        }));
    let result = trace
        .upstream(timeout(Duration::from_secs(30), request.send()))
        .await;
    let response = result.ok().and_then(Result::ok);
    s.response(
        &d.id,
        response.as_ref().map_or(502, |r| r.status().as_u16()),
    );
    let response = response.ok_or(UNREACHABLE)?;
    let status = response.status().as_u16();
    trace.headers(status);
    if status == 410 && action == Action::Result {
        return Err(Fault(410, "result_expired"));
    }
    if status == 404 && job.upstream.is_none() {
        return Ok(Follow::Status(view(&job)));
    }
    if status >= 500 || matches!(status, 401 | 403 | 404 | 429) {
        return Err(UNREACHABLE);
    }
    if status != 200 && !(status == 202 && action == Action::Cancel) {
        return Err(UPSTREAM);
    }
    if action == Action::Result {
        let mime = artifact_type(&job.owner.operation, response.headers()).ok_or(UPSTREAM)?;
        if response.headers().contains_key("content-encoding")
            || response
                .content_length()
                .is_some_and(|n| n == 0 || n > stream::MAX_ARTIFACT as u64)
        {
            return Err(UPSTREAM);
        }
        Ok(Follow::Result(response, offer, mime))
    } else {
        Ok(Follow::Status(update(s, &job, response, trace).await?.1))
    }
}

pub async fn resource(
    State(s): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(proxies): Extension<TrustedProxies>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let request_id = Uuid::new_v4();
    if req.method() == Method::HEAD {
        return http::reply(request_id, Err(Fault(405, "method_not_allowed")));
    }
    let (action, operation, path) = if req.uri().path().ends_with("/result") {
        (Action::Result, "job.result", "/api/v1/jobs/{id}/result")
    } else if req.method() == Method::POST {
        (Action::Cancel, "job.cancel", "/api/v1/jobs/{id}/cancel")
    } else {
        (Action::Status, "job.status", "/api/v1/jobs/{id}")
    };
    let mut trace = Trace::begin(
        request_id,
        s.revision,
        s.recent.clone(),
        operation,
        "zato.jobs.v1",
        path,
    );
    let result = async {
        let global = s.global_permit()?;
        let token = bearer(req.headers())?;
        let identity = s.store.authenticate(token.clone()).await?;
        trace.identify(
            &identity.tenant_id,
            &identity.key_id,
            crate::application::label(req.headers()),
        );
        let key = s.admit(&identity)?;
        if !id
            .strip_prefix("job_")
            .is_some_and(|raw| raw.len() == 32 && raw.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(HIDDEN);
        }
        let ip = proxies
            .client(peer, req.headers())
            .ok_or(Fault(400, "invalid_forwarded_for"))?;
        let private = match single(req.headers(), "x-zato-policy")? {
            None => false,
            Some("private-only") => true,
            _ => return Err(INVALID),
        };
        if req.uri().query().is_some()
            || req.headers().contains_key("content-encoding")
            || req.headers().keys().any(|k| {
                k.as_str().starts_with("x-zato-")
                    && !matches!(k.as_str(), "x-zato-policy" | "x-zato-app")
            })
        {
            return Err(INVALID);
        }
        let json = content_type(req.headers(), "application/json");
        let body = trace
            .client_wait()
            .measure(timeout(
                Duration::from_secs(5),
                to_bytes(req.into_body(), 128),
            ))
            .await
            .map_err(|_| INVALID)?
            .map_err(|_| INVALID)?;
        let empty_cancel = action == Action::Cancel
            && json
            && serde_json::from_slice::<Value>(&body).ok() == Some(json!({}));
        if !body.is_empty() && !empty_cancel {
            return Err(INVALID);
        }
        let job = s.store.job(token, id).await?;
        if private && !job.owner.private {
            return Err(HIDDEN);
        }
        let reply = follow(&s, job, action, ip, &mut trace).await?;
        Ok((reply, global, key))
    }
    .await;
    match result {
        Ok((Follow::Result(response, offer, mime), global, key)) => http::reply(
            request_id,
            Ok(stream::relay(
                response,
                trace,
                (global, key, offer),
                Kind::Artifact(mime),
                None,
            )),
        ),
        Ok((Follow::Status(body), _, _)) => http::buffered(trace, Json(body), "ok"),
        Err(e) => http::buffered(trace, e, e.1),
    }
}
