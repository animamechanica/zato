//! Only a failed connection before transmission can advance to another app.
use crate::{
    http::{Chat, Fault, TIMEOUT, UNAVAILABLE, UPSTREAM, content_type},
    server::{Permit, Shared},
};
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;
use zato::{
    auth::Identity,
    selection::Request,
    usage::{Trace, Usage},
};

const TOTAL: Duration = Duration::from_secs(120);
const HEADERS: Duration = Duration::from_secs(30);

pub enum Reply {
    Json(Value),
    Stream(reqwest::Response, Permit),
}

fn transport(e: reqwest::Error) -> Fault {
    if e.is_timeout() { TIMEOUT } else { UPSTREAM }
}

pub async fn send(
    s: &Shared,
    q: &Request,
    chat: &mut Chat,
    identity: &Identity,
    token: &str,
    trace: &mut Trace,
) -> Result<Reply, Fault> {
    let mut previous = None;
    for attempt in 1..=2 {
        let (target, permit) = s.reserve(q, &identity.policy, previous)?;
        let d = target.deployment;
        let o = target.offer;
        let binding = s.bundle.binding(d, o).ok_or(UNAVAILABLE)?;
        chat.model.clone_from(&o.upstream_model);
        let request = s.upstreams[&d.id]
            .request(reqwest::Method::POST, &binding.path)
            .header("x-request-id", trace.id.to_string())
            .json(&chat);
        // Check the grant after upload, slot reservation and serialization.
        // A retry is a new dispatch even if the first connect never succeeded.
        if s.store.authenticate(token.to_owned()).await? != *identity {
            return Err(Fault(401, "invalid_key"));
        }
        if !s.ready(&d.id) {
            return Err(UNAVAILABLE);
        }
        let budget = TOTAL
            .checked_sub(trace.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or(TIMEOUT)?;
        trace.attempt(
            &q.model,
            &o.model,
            &d.provider,
            &d.id,
            q.input_bytes as usize,
        );
        let result = timeout(HEADERS.min(budget), request.timeout(budget).send()).await;
        s.response(
            &d.id,
            match &result {
                Ok(Ok(response)) => response.status().as_u16(),
                _ => 502,
            },
        );
        let result = result.map_err(|_| TIMEOUT)?;
        let upstream = match result {
            Ok(res) => res,
            Err(e)
                if attempt == 1
                    && q.controls.allow_fallbacks
                    && q.deployment_pin.is_none()
                    && e.is_connect()
                    && !e.is_timeout() =>
            {
                trace.retry();
                previous = Some(d.id.as_str());
                continue;
            }
            Err(e) => return Err(transport(e)),
        };
        trace.headers(upstream.status().as_u16());
        if upstream.status() != 200 || upstream.headers().contains_key("content-encoding") {
            return Err(UPSTREAM);
        }
        if chat.stream == Some(true) {
            if !content_type(upstream.headers(), "text/event-stream") {
                return Err(UPSTREAM);
            }
            return Ok(Reply::Stream(upstream, permit));
        }
        if !content_type(upstream.headers(), "application/json") {
            return Err(UPSTREAM);
        }
        return read_response(upstream, trace).await.map(Reply::Json);
    }
    Err(UPSTREAM)
}

async fn read_response(mut upstream: reqwest::Response, trace: &mut Trace) -> Result<Value, Fault> {
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await.map_err(transport)? {
        trace.record(chunk.len());
        if trace.bytes > 1024 * 1024 {
            return Err(UPSTREAM);
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?;
    if body["object"] != "chat.completion"
        || !body["choices"][0]["message"].is_object()
        || body.get("error").is_some()
    {
        return Err(UPSTREAM);
    }
    trace.usage = Usage::from_chat(&body["usage"]);
    Ok(body)
}
