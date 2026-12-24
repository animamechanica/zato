use crate::{
    Gateway,
    forwarded::{TrustedProxies, XFF},
    http::{TIMEOUT, UPSTREAM, provider},
    pilot::{Chat, Reject, Target},
};
use axum::{
    Extension, Json,
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

type Error = (StatusCode, &'static str);
const INVALID: Error = (StatusCode::BAD_REQUEST, "invalid_request");

fn finish(id: Uuid, result: Result<Response, Error>) -> Response {
    let mut res = match result {
        Ok(response) => response,
        Err((status, code)) => {
            (status, Json(json!({"error":{"code":code,"message":code}}))).into_response()
        }
    };
    res.headers_mut()
        .insert("x-request-id", id.to_string().parse().unwrap());
    res
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Error> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(INVALID);
    }
    first.map(|v| v.to_str().map_err(|_| INVALID)).transpose()
}

fn auth(g: &Gateway, headers: &HeaderMap) -> Result<(), Error> {
    let token = single(headers, "authorization")?.and_then(|v| v.strip_prefix("Bearer "));
    if !token.is_some_and(|t| bool::from(t.as_bytes().ct_eq(g.key.as_bytes()))) {
        return Err((StatusCode::UNAUTHORIZED, "invalid_key"));
    }
    Ok(())
}

pub async fn models(State(g): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    finish(
        Uuid::new_v4(),
        auth(&g, &headers).map(|_| {
            let s = &g.snapshot;
            let mut data = Vec::new();
            if s.visible() {
                for id in [&s.alias, &s.model] {
                    data.push(json!({"id":id,"object":"model","created":0,"owned_by":"zato"}));
                }
            }
            Json(json!({"object":"list","data":data})).into_response()
        }),
    )
}

pub async fn chat(
    State(g): State<Arc<Gateway>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(proxies): Extension<TrustedProxies>,
    req: Request,
) -> Response {
    let id = Uuid::new_v4();
    let ip = proxies.client(peer, req.headers());
    finish(id, dispatch(&g, req, id, ip).await)
}

async fn dispatch(
    g: &Gateway,
    req: Request,
    id: Uuid,
    ip: Option<IpAddr>,
) -> Result<Response, Error> {
    let (parts, body) = req.into_parts();
    let h = &parts.headers;
    auth(g, h)?;
    let ip = ip.ok_or(INVALID)?;
    if parts.uri.query().is_some()
        || single(h, "content-type")?.is_none_or(|s| {
            !s.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
        || h.keys().any(|k| {
            k.as_str().starts_with("x-zato-")
                && !matches!(k.as_str(), "x-zato-provider" | "x-zato-deployment")
        })
    {
        return Err(INVALID);
    }
    let _slot = g
        .slots
        .try_acquire()
        .map_err(|_| (StatusCode::TOO_MANY_REQUESTS, "key_limit"))?;
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(10), to_bytes(body, 65536))
        .await
        .map_err(|_| INVALID)?
        .map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"))?;
    let mut chat: Chat = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    let target = g
        .snapshot
        .select(
            &chat,
            single(h, "x-zato-provider")?,
            single(h, "x-zato-deployment")?,
        )
        .map_err(|why| match why {
            Reject::Hidden => (StatusCode::NOT_FOUND, "model_not_found"),
            Reject::Invalid => INVALID,
            Reject::Forbidden => (StatusCode::FORBIDDEN, "operation_forbidden"),
            Reject::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "no_eligible_offering"),
        })?;
    chat.model.clone_from(&target.upstream_model);
    let result = forward(&g.client, target, &chat, ip).await;
    let count = |key: &str| result.as_ref().ok()?.get("usage")?.get(key)?.as_u64();
    let input = count("prompt_tokens");
    let output = count("completion_tokens");
    if zato::usage::stderr_enabled() {
        eprintln!(
            "{}",
            json!({
                "event":"attempt_finished","request_id":id.to_string(),"attempt_id":1,
                "provider":target.provider,"deployment":target.deployment,"model":g.snapshot.model,
                "http_status":result.as_ref().err().map_or(200,|e|e.status().as_u16()),
                "usage":{"prompt_tokens":input,"completion_tokens":output},
                "usage_complete":input.is_some() && output.is_some()
            })
        );
    }
    Ok(match result {
        Ok(value) => Json(value).into_response(),
        Err(mut response) => {
            provider::no_replay(&mut response);
            response
        }
    })
}

fn transport(e: reqwest::Error) -> Response {
    if e.is_timeout() { TIMEOUT } else { UPSTREAM }.into_response()
}

async fn forward(
    client: &reqwest::Client,
    target: &Target,
    chat: &Chat,
    ip: IpAddr,
) -> Result<Value, Response> {
    // The pilot pins a literal socket. Never forward the original headers or URI.
    let url = format!("http://{}/v1/chat/completions", target.address);
    let mut res = client
        .post(url)
        .header(XFF, ip.to_string())
        .json(chat)
        .send()
        .await
        .map_err(transport)?;
    if res.status() != StatusCode::OK {
        return Err(provider::Rejection::from_response(&res, false).into_response());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(transport)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(UPSTREAM.into_response());
        }
        bytes.extend_from_slice(&chunk);
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| UPSTREAM.into_response())?;
    crate::chat::validate_chat_completion(&v, &target.upstream_model)
        .map_err(|_| UPSTREAM.into_response())?;
    Ok(v)
}
