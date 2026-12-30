//! Public wire contracts and key-scoped model discovery.
pub(crate) mod encoding;
mod input;
pub(crate) mod provider;
use crate::{dispatch, forwarded::TrustedProxies, server::Shared};
use axum::{
    Extension, Json, Router,
    body::{Body, Bytes, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::{StreamExt, stream::unfold};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;
use zato::{
    auth,
    registry::{Binding, CHAT, CHAT_PROFILE, DECISION, EMBED, RESPONSES, SPEAKER, embedding},
    selection,
    usage::Trace,
};

pub fn supported(b: &Binding) -> bool {
    matches!(
        (
            b.method.as_str(),
            b.path.as_str(),
            b.operation.as_str(),
            b.profile.as_str(),
            b.request.as_str(),
            b.response.as_str()
        ),
        (
            "POST",
            "/v1/chat/completions",
            CHAT,
            CHAT_PROFILE,
            "json",
            "json-or-sse"
        ) | (
            "POST",
            "/v1/embeddings",
            EMBED,
            "openai.embeddings.v1",
            "json",
            "json"
        ) | (
            "POST",
            "/v1/responses",
            RESPONSES,
            "openai.responses.stateless.v1",
            "json",
            "json-or-sse"
        ) | (
            "POST",
            "/v1/audio/diarize",
            crate::audio::DIARIZE,
            "zato.diarization.v1",
            "multipart",
            "json"
        ) | (
            "POST",
            "/v1/audio/vad",
            crate::audio::VAD,
            "zato.vad.v1",
            "multipart",
            "json"
        ) | (
            "POST",
            "/v1/audio/embeddings",
            SPEAKER,
            crate::audio::ANALYSIS,
            "json",
            "json"
        ) | (
            "POST",
            "/v1/audio/transcriptions",
            "audio.transcribe",
            "openai.transcription.v1" | crate::audio::TIMINGS,
            "multipart",
            "json"
        ) | (
            "POST",
            "/v1/audio/embeddings" | "/api/v1/audio/embeddings",
            SPEAKER,
            "zato.speaker-embeddings.v1",
            "multipart",
            "json"
        ) | (
            "POST",
            "/v1/audio/speech",
            "audio.speak",
            "openai.speech.v1",
            "json",
            "binary"
        ) | (
            "POST",
            "/v1/decisions",
            DECISION,
            "neuraldeep.decisions.v1",
            "json",
            "json"
        ) | (
            "POST",
            "/v1/systemone",
            DECISION,
            "typesafe.evaluate.v1",
            "json",
            "json"
        ) | (
            "POST",
            "/v1/images/generations",
            "image.generate",
            "openai.images.v1",
            "json",
            "json"
        ) | (
            "POST",
            "/api/v1/music/generations",
            "music.generate",
            "zato.music-job.v1",
            "json",
            "native-job"
        ) | (
            "POST",
            "/api/v1/decisions",
            DECISION,
            "zato.decisions.v1",
            "json",
            "json"
        ) | (
            "GET",
            "/v1/realtime",
            "audio.realtime",
            "openai.realtime-transcription.v1",
            "query",
            "websocket"
        )
    )
}

pub fn router(s: crate::server::Runtime, origin: String) -> Router {
    Router::new()
        .route("/v1/models", get(models))
        .route("/api/v1/catalog", get(models))
        .route("/api/v1/receipts/{id}", get(receipt))
        .route("/api/v1/music/generations", post(inference))
        .route("/v1/images/generations", post(inference))
        .route("/api/v1/jobs/{id}", get(crate::resources::resource))
        .route("/api/v1/jobs/{id}/cancel", post(crate::resources::resource))
        .route("/api/v1/jobs/{id}/result", get(crate::resources::resource))
        .route("/v1/realtime", get(inference))
        .route("/v1/chat/completions", post(inference))
        .route("/v1/embeddings", post(inference))
        .route("/api/v1/decisions", post(inference))
        .route("/v1/decisions", post(inference))
        .route("/v1/systemone", post(inference))
        .route("/v1/responses", post(inference))
        .route("/v1/audio/transcriptions", post(inference))
        .route("/v1/audio/embeddings", post(inference))
        .route("/v1/audio/diarize", post(inference))
        .route("/v1/audio/vad", post(inference))
        .route("/api/v1/audio/embeddings", post(inference))
        .route("/v1/audio/speech", post(inference))
        .layer(axum::middleware::from_fn(encoding::api))
        .layer(axum::middleware::from_fn_with_state(origin, console_origin))
        .with_state(s)
}

// Only the sibling console may read data responses in a browser.
// Inference still requires a separate data bearer. Cookies are never used.
async fn console_origin(
    State(origin): State<String>,
    req: Request,
    next: axum::middleware::Next,
) -> Response {
    if !matches!(single(req.headers(),"origin"),Ok(Some(value)) if value==origin) {
        return next.run(req).await;
    }
    let mut res = if req.method() == axum::http::Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let h = res.headers_mut();
    h.insert("access-control-allow-origin", origin.parse().unwrap());
    h.append("vary", "Origin".parse().unwrap());
    h.insert("access-control-allow-methods", "GET, POST".parse().unwrap());
    h.insert(
        "access-control-allow-headers",
        "Authorization, Content-Type, Content-Encoding, Idempotency-Key, X-Zato-App, X-Title, X-Zato-Task, X-Zato-Conversation, X-Zato-Deployment, X-Zato-Policy, X-Zato-Output-Fingerprint"
            .parse()
            .unwrap(),
    );
    h.insert(
        "access-control-expose-headers",
        "X-Request-ID, X-Zato-Output-Fingerprint, Content-Encoding, Location, Retry-After, X-Should-Retry"
            .parse()
            .unwrap(),
    );
    res
}
#[derive(Clone, Copy, Debug)]
pub struct Fault(pub u16, pub &'static str);
pub const INVALID: Fault = Fault(400, "invalid_request");
pub const TOO_LARGE: Fault = Fault(413, "payload_too_large");
pub const UNAVAILABLE: Fault = Fault(503, "no_eligible_offering");
pub const UPSTREAM: Fault = Fault(502, "upstream_error");
pub const TIMEOUT: Fault = Fault(504, "upstream_timeout");

impl IntoResponse for Fault {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap(),
            Json(json!({"error":{"code":self.1,"message":match self.1 {
                "receipt_unavailable"=>"Квитанция недоступна с этим ключом или вытеснена.",
                "operator_stopped"=>"The operator closed this request. Upstream cancellation is unconfirmed.",
                "invalid_request"=>"Check the request format and the parameters listed in /api/v1/catalog.",
                "no_eligible_offering"=>"No route is currently available. Check the model, schedule and supported features in /api/v1/catalog.",
                "invalid_key"=>"Проверьте ключ и срок его действия.",
                "realtime_model_required"=>"Несколько моделей Realtime. Укажите model в адресе или настройте realtime/default.",
                "realtime_model_forbidden"=>"У ключа нет доступа к модели Realtime.",
                "invalid_realtime_intent"=>"Для распознавания речи используйте intent=transcription.",
                "inference_busy"=>"Очередь обработки аудио заполнена. Повторите позже.",
                "preempted"=>"Фоновая обработка уступила место интерактивному запросу. Повторите позже.",
                "tenant_limit"=>"Заняты все места клиента. Завершите запрос или подождите.",
                "key_limit"=>"Заняты все места ключа. Завершите запрос или подождите.",
                "result_expired"=>"Срок хранения результата истёк. Повтор с тем же ключом не запустит генерацию.",
                "music_daily_limit"=>"Исчерпаны запуски музыки до 00:00 UTC.",
                "context_length_exceeded"=>"The provider rejected the request because it exceeds the model context window.",
                "invalid_max_tokens"=>"The provider rejected the requested output token count.",
                "output_limit"=>"Use one positive output token count within the client output_limit in /api/v1/catalog.",
                "buffer_capacity"=>"Занята память для крупных запросов. Повторите позже.",
                "provider_rate_limited"=>"Провайдер ограничил частоту запросов. Подождите перед новым запросом.",
                "provider_unavailable"=>"Провайдер временно недоступен.",
                "provider_configuration_error"=>"Провайдер отклонил доступ узла. Попросите оператора проверить ключ и права узла.",
                "upstream_contract_error"=>"Провайдер отклонил запрос. Проверьте параметры модели и размер данных.",
                "upstream_timeout"=>"Истекло время ожидания провайдера. Запрос мог быть выполнен.",
                "outside_hours"=>"Вне часов доступа. Проверьте расписание в /api/v1/catalog.",
                "operation_forbidden"=>"Операция недоступна с этим ключом.",
                "model_not_found"=>"Выберите модель из /api/v1/catalog.",
                "model_name_taken"=>"Имя модели уже используется в ZATO.",
                "invalid_model_name"=>"Проверьте формат имени модели в ZATO.",
                "routing_loop"=>"Повтор шлюза или превышен лимит в четыре ZATO.",
                "gateway_path_required"=>"Ключ предназначен для подключения другого ZATO.",
                "stream_unsupported"=>"Для этого маршрута отключите stream.",
                "media_unsupported"=>"Нет маршрута для этих вложений или формата ответа. Проверьте features в /api/v1/catalog.",
                _=>self.1
            }}})),
        )
            .into_response()
    }
}
impl From<auth::Error> for Fault {
    fn from(e: auth::Error) -> Self {
        match e {
            auth::Error::Denied => Fault(401, "invalid_key"),
            auth::Error::JobHidden => Fault(404, "job_not_found"),
            auth::Error::JobLimit => Fault(429, "music_daily_limit"),
            auth::Error::JobConflict => Fault(409, "idempotency_conflict"),
            auth::Error::UnknownKey => Fault(404, "key_not_found"),
            auth::Error::Unavailable => Fault(503, "control_unavailable"),
            auth::Error::SpaceConflict => Fault(409, "embedding_space_conflict"),
            auth::Error::Conflict => Fault(412, "revision_conflict"),
            _ => INVALID,
        }
    }
}

pub fn policy_error(e: &str) -> Fault {
    match e {
        "fingerprint_mismatch" => Fault(400, "fingerprint_mismatch"),
        "model_not_found" => Fault(404, "model_not_found"),
        "operation_forbidden" | "fallback_policy_forbidden" => Fault(403, "operation_forbidden"),
        _ => INVALID,
    }
}

pub fn reply(id: Uuid, result: Result<Response, Fault>) -> Response {
    let mut res = result.unwrap_or_else(IntoResponse::into_response);
    res.headers_mut()
        .insert("x-request-id", id.to_string().parse().unwrap());
    res.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    res
}

// Finish a buffered response only after serialization and header assembly.
// Streaming responses keep the trace until EOF or disconnect.
pub fn buffered(mut trace: Trace, value: impl IntoResponse, outcome: &str) -> Response {
    let response = reply(trace.id, Ok(value.into_response()));
    trace.finish(response.status().as_u16(), outcome);
    response
}

pub fn single<'a>(h: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Fault> {
    let mut values = h.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(INVALID);
    }
    first.map(|v| v.to_str().map_err(|_| INVALID)).transpose()
}

pub fn bearer(h: &HeaderMap) -> Result<String, Fault> {
    single(h, "authorization")?
        .and_then(|v| v.split_once(' '))
        .filter(|(kind, v)| kind.eq_ignore_ascii_case("bearer") && !v.is_empty() && v.len() <= 128)
        .map(|(_, v)| v.to_owned())
        .ok_or(Fault(401, "invalid_key"))
}

pub fn content_type(h: &HeaderMap, kind: &str) -> bool {
    matches!(single(h,"content-type"),Ok(Some(v))
        if v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(kind))
}

// Time only reading input from the client. JSON parsing, multipart validation,
// scratch-file writes and authorization remain part of the gateway latency.
fn track_upload(trace: &Trace, req: Request) -> Request {
    req.map(|body| {
        let state = (body.into_data_stream(), trace.client_wait());
        Body::from_stream(unfold(state, |(mut input, wait)| async move {
            let chunk = wait.measure(input.next()).await?;
            Some((chunk, (input, wait)))
        }))
    })
}

pub async fn read_json<T: DeserializeOwned>(req: Request, max: usize) -> Result<(T, usize), Fault> {
    let bytes = json_bytes(req, max).await?;
    Ok((
        serde_json::from_slice(&bytes).map_err(|_| INVALID)?,
        bytes.len(),
    ))
}

async fn json_bytes(req: Request, max: usize) -> Result<Bytes, Fault> {
    if req.uri().query().is_some()
        || !content_type(req.headers(), "application/json")
        || req.headers().contains_key("content-encoding")
    {
        return Err(INVALID);
    }
    timeout(Duration::from_secs(10), to_bytes(req.into_body(), max))
        .await
        .map_err(|_| INVALID)?
        .map_err(|_| TOO_LARGE)
}

async fn receipt(
    State(s): State<Shared>,
    axum::extract::Path(id): axum::extract::Path<String>,
    h: HeaderMap,
) -> Response {
    let result=async{
        let user=s.store.authenticate(bearer(&h)?).await?;
        let row=s.recent.snapshot().into_iter().find(|r| r["key_id"]==user.key_id && r["id"]==id).ok_or(Fault(404,"receipt_unavailable"))?;
        Ok(Json(json!({"id":row["id"],"at":row["at"],"model":row["model"],"outcome":row["outcome"],"revision":row["revision"]})).into_response())
    }.await;
    reply(Uuid::new_v4(), result)
}

async fn models(
    State(s): State<Shared>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    h: HeaderMap,
) -> Response {
    let result = async {
        let identity=s.store.authenticate(bearer(&h)?).await?;
        // A ZATO peer checks its data credential without building a catalog.
        if method==axum::http::Method::HEAD && uri.path()=="/v1/models" {
            return Ok(StatusCode::OK.into_response());
        }
        let p=&identity.policy;
        let detailed=uri.path()=="/api/v1/catalog";
        let mut offers=Vec::new();
        let at=crate::sharing::now();
        let limits=s.sharing.tenants.get(&identity.tenant_id);
        let obs=detailed.then(||s.snapshot());
        let r = &s.bundle.registry;
        let mut visible = BTreeMap::new();
        let mut chat_features = BTreeMap::<_, BTreeSet<&str>>::new();
        let models = p.models.iter().collect::<std::collections::HashSet<_>>();
        let providers = p.providers.iter().collect::<std::collections::HashSet<_>>();
        // Catalog membership is independent of transient load and health.

        for d in &r.deployments {
            if d.enabled && providers.contains(&d.provider) {
                let provider=r.provider(&d.provider).ok_or(UNAVAILABLE)?;
                let private=provider.data_policy=="private" && provider.processing_chain_private;
                // Private labels may include contact details or an internal URL.
                let owner=provider.public_owner.as_ref().unwrap_or(&provider.id);
                let probe=detailed.then(||s.probe(&d.id)).flatten().unwrap_or_default();
                for o in &d.offerings {
                    if d.routes(o)
                        && (private || !(p.private_only || zato::registry::private_audio(&o.operation,&o.profile)))
                        && models.contains(&o.model)
                        && p.operations.contains(&o.operation)
                    {
                        if let Some(obs)=&obs {
                            let next=s.sharing.next(&d.id,at);
                            let streaming=o.operation=="audio.realtime" ||
                                (matches!(o.operation.as_str(),zato::registry::CHAT|zato::registry::RESPONSES)
                                 && o.parameters.iter().any(|k|k=="stream") && o.features.iter().any(|k|k=="sse"));
                            let mut row=json!({"model":o.model,"operation":o.operation,"profile":o.profile,
                              "owner":owner,"streaming":streaming,"observation":probe.freshness(),
                              "provider":d.provider,"private":private,"parameters":o.parameters,"domains":o.domains,
                              "features":o.features,"max_input_bytes":o.limits.max_input_bytes,
                              "max_output_bytes":o.limits.max_output_bytes,"max_audio_seconds":o.limits.max_audio_seconds,"max_input_chars":o.limits.max_input_chars,
                              "ready":probe.state()=="ready" && !obs.missing.contains(&o.id) && obs.states.get(&d.id).is_some_and(|v|v=="ready") && next==Some(at),
                              "probe_age":probe.age(),"next_open":next,
                              "until":s.sharing.windows.get(&d.id).and_then(|w|w.until)});
                            s.discovery.describe_tokens(&mut row, d, o);
                            if p.gateway {
                                let route=s.bundle.route(o).ok_or(UNAVAILABLE)?;
                                row["relay"]=json!({"deployment":d.id,"response_model":o.response_model()});
                                row["revision"]=json!(r.model(&o.model).ok_or(UNAVAILABLE)?.revision);
                                row["output_fingerprint"]=json!(o.output_fingerprint);
                                row["max_inflight"]=json!(o.limits.max_inflight.min(r.capacity_groups[&d.capacity_group]).min(
                                    s.activation.settings.get(&d.id).map_or(usize::MAX,|n|n.max_inflight)));
                                row["route"]=json!({"path":route.path,"method":route.method,"request":route.request,"response":route.response});
                            }
                            offers.push(row);
                        }
                        if !detailed && o.operation==CHAT {
                            chat_features.entry(&o.model).or_default().extend(o.features.iter().map(String::as_str));
                        }
                        visible
                            .entry(&o.model)
                            .or_insert_with(BTreeSet::new)
                            .insert(&d.provider);
                    }
                }
            }
        }
        if detailed {
            let aliases:BTreeMap<_,_>=r.aliases.iter().filter(|(_,m)|visible.contains_key(m)).collect();
            let mut catalog=json!({"revision":s.revision,"expires_at":identity.expires_at,"aliases":aliases,
                "offers":offers,"key_parallel":p.max_inflight,"private_only":p.private_only,"fallback":p.allow_fallbacks,
                "tenant_parallel":limits.and_then(|l|l.parallel),"output_limit":limits.and_then(|l|l.output),
                "music_per_day":limits.and_then(|l|l.music_per_day)});
            if p.gateway {
                catalog["gateway"]=json!({"id":s.gateway_id.to_string(),"protocol":1});
            }
            return Ok(Json(catalog).into_response())
        }
        let aliases = r
            .aliases
            .iter()
            .filter(|(_, m)| visible.contains_key(m))
            .map(|(a, _)| a);
        let data: Vec<_> = aliases
            .chain(visible.keys().copied())
            .map(|id| {
                let mut row = json!({"id":id,"object":"model","created":0,"owned_by":"zato"});
                let canonical = r.aliases.get(id).unwrap_or(id);
                if let Some(features)=chat_features.get(canonical) {
                    row["architecture"]=crate::chat::media::architecture(features);
                }
                let names: Vec<_> = visible[canonical]
                    .iter()
                    .filter_map(|provider| {
                        r.qualified_name(provider, id, visible[canonical].len() == 1)
                    })
                    .collect();
                row["provider_models"] = json!(names);
                let model = r.model(canonical);
                if let Some(m)=model { row["revision"]=json!(m.revision); }
                if let Some(m) = model.filter(|m| {
                    m.operations
                        .iter()
                        .any(|op| (embedding(op) || op == DECISION) && p.operations.contains(op))
                }) {
                    row["output_fingerprint"] = json!(m.output_fingerprint);
                }
                row
            })
            .collect();
        Ok(Json(json!({"object":"list","data":data})).into_response())
    }
    .await;
    reply(Uuid::new_v4(), result)
}

pub fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    role: String,
    content: String,
}

pub fn context_counts(messages: &[Message]) -> (usize, usize) {
    let mut system = 0;
    let mut other = 0;
    for m in messages {
        let n = m.content.chars().count();
        if matches!(m.role.as_str(), "system" | "developer") {
            system += n
        } else {
            other += n
        }
    }
    (system, other)
}

impl Message {
    pub fn valid_role(&self) -> bool {
        matches!(
            self.role.as_str(),
            "user" | "system" | "assistant" | "developer"
        )
    }
}

pub fn requirements(h: &HeaderMap, route: &Binding) -> Result<selection::Request, Fault> {
    if h.keys().any(|k| match k.as_str() {
        crate::peer::PATH
        | crate::peer::TARGET
        | "x-zato-app"
        | "x-zato-task"
        | "x-zato-conversation"
        | "x-zato-provider"
        | "x-zato-deployment"
        | "x-zato-policy" => false,
        "x-zato-output-fingerprint" => !embedding(&route.operation) && route.operation != DECISION,
        "x-zato-model" => route.request != "multipart",
        name => name.starts_with("x-zato-"),
    }) {
        return Err(INVALID);
    }
    let pin = |name| -> Result<Option<String>, Fault> {
        let value = single(h, name)?;
        if value.is_some_and(|v| {
            v.is_empty()
                || v.len() > 80
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        }) {
            return Err(INVALID);
        }
        Ok(value.map(str::to_owned))
    };

    Ok(selection::Request {
        operation: route.operation.clone(),
        profile: route.profile.clone(),
        fingerprint: single(h, "x-zato-output-fingerprint")?.map(str::to_owned),
        provider_pin: pin("x-zato-provider")?,
        deployment_pin: pin("x-zato-deployment")?,
        private_only: match single(h, "x-zato-policy")? {
            None => false,
            Some("private-only") => true,
            _ => return Err(INVALID),
        },
        ..Default::default()
    })
}

pub fn token_value(value: &serde_json::Value) -> bool {
    value.is_null() || value.is_i64() || value.is_u64()
}

/// Only an explicit tenant budget can supply a missing value. Otherwise
/// leave the requested spelling, value and engine defaults untouched.
pub fn apply_output_policy(
    q: &mut selection::Request,
    cap: Option<u32>,
) -> Result<Option<u32>, Fault> {
    let Some(max) = cap else { return Ok(None) };
    let fields: &[&str] = match q.operation.as_str() {
        CHAT => &["max_tokens", "max_completion_tokens"],
        RESPONSES => &["max_output_tokens"],
        _ => return Ok(None),
    };
    let mut provided = false;
    for &field in fields {
        if let Some(value) = q.values.get(field) {
            if provided
                || value
                    .as_u64()
                    .is_none_or(|n| !(1..=u64::from(max)).contains(&n))
            {
                return Err(Fault(400, "output_limit"));
            }
            provided = true;
        }
    }
    if provided {
        return Ok(None);
    }
    q.values.insert(fields[0].into(), json!(max));
    q.parameters.insert(fields[0].into());
    Ok(Some(max))
}

async fn inference(
    State(s): State<Shared>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Extension(proxies): Extension<TrustedProxies>,
    req: Request,
) -> Response {
    let coding = req.extensions().get::<encoding::Coding>().copied();
    let path = req.uri().path();
    let route =
        if path == "/v1/audio/embeddings" && !content_type(req.headers(), "application/json") {
            s.bundle
                .route_at("/api/v1/audio/embeddings")
                .filter(|r| r.operation == SPEAKER)
                .or_else(|| s.bundle.route_at(path))
        } else {
            s.bundle.route_at(path)
        };
    let Some(route) = route else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let id = Uuid::new_v4();
    let mut trace = Trace::start(id, s.revision, s.recent.clone(), route);
    let result = async {
        let global = s.global_permit()?;
        let token = bearer(req.headers())?;
        let started = std::time::Instant::now();
        let identity = s.store.authenticate(token.clone()).await;
        trace.diagnostics.add("auth", started.elapsed());
        let identity = identity?;
        trace.identify(
            &identity.tenant_id,
            &identity.key_id,
            crate::application::label(req.headers()),
        );
        let hops = crate::peer::incoming(req.headers(), s.gateway_id, identity.policy.gateway)?;
        // Correlation is separate from local request IDs, receipts and cancellation.
        // Only a validated gateway hop can supply the root UUID.
        if !hops.is_empty()
            && let Ok(Some(root)) = single(req.headers(), "x-request-id")
            && let Ok(id) = Uuid::parse_str(root)
            && !id.is_nil()
            && id.to_string() == root
        {
            trace.link(id);
        }
        let key = s.admit(&identity)?;
        if !identity.policy.operations.contains(&route.operation) {
            return Err(policy_error("operation_forbidden"));
        }
        let ip = proxies
            .client(peer, req.headers())
            .ok_or(Fault(400, "invalid_forwarded_for"))?;
        let mut q = requirements(req.headers(), route)?;
        q.hops = hops;
        let cap = s
            .sharing
            .tenants
            .get(&identity.tenant_id)
            .and_then(|l| l.output);
        for name in ["x-zato-task", "x-zato-conversation"] {
            if let Some(value) = single(req.headers(), name)? {
                let id = Uuid::parse_str(value).map_err(|_| INVALID)?;
                if name == "x-zato-task" {
                    trace.task(id)
                } else if s.sharing.affinity && matches!(route.operation.as_str(), CHAT | RESPONSES)
                {
                    q.affinity = Some(format!("{}:{id}", identity.tenant_id));
                }
            }
        }
        if route.response == "websocket" {
            let mut stop = trace.track();
            let switch = tokio::select! {
                biased;
                _=stop.changed()=>return Err(Fault(409,"operator_stopped")),
                r=crate::websocket::open(&s, req, q, &identity, &token, ip, &mut trace)=>r?,
            };
            return Ok((switch, global, key));
        }
        let input = s.input_buffer(route, req.headers())?;
        let req = track_upload(&trace, req);
        let (req, _input) = input::prepare(req, route, input, &mut trace).await?;
        if route.response == "native-job" {
            let response =
                crate::resources::submit(&s, req, q, &identity, &token, ip, &mut trace).await?;
            return Ok((dispatch::Reply::Job(response), global, key));
        }
        let started = std::time::Instant::now();
        let before = trace.upload_time();
        let json = content_type(req.headers(), "application/json");
        let mut history = Bytes::new();
        let parsed = async {
            let payload = if route.operation == CHAT {
                history = json_bytes(req, crate::chat::MAX_BYTES).await?;
                let mut chat: crate::chat::Chat =
                    serde_json::from_slice(&history).map_err(|_| INVALID)?;
                q.input_bytes = history.len() as i64;
                let (system, other) = chat.validate(&mut q, cap)?;
                trace.context(system, other);
                dispatch::Payload::Chat(chat)
            } else if route.operation == "image.generate" {
                dispatch::Payload::Image(crate::media::Image::parse(req, &mut q).await?)
            } else if route.operation == DECISION {
                crate::decisions::parse(req, &mut q).await?
            } else if matches!(route.operation.as_str(), EMBED | RESPONSES) {
                crate::text::parse(req, &mut q, cap).await?
            } else {
                crate::upload::parse(req, &mut q).await?
            };
            Ok::<_, Fault>(payload)
        }
        .await;
        if json {
            trace.diagnostics.add(
                "parse",
                started
                    .elapsed()
                    .saturating_sub(trace.upload_time() - before),
            );
        }
        let mut payload = parsed?;
        // Old bundles bind JSON to a separate analysis profile. A newly
        // discovered speaker offer serves both encodings from one binding.
        if matches!(payload, dispatch::Payload::Analysis(_))
            && q.profile == crate::audio::ANALYSIS
            && let Some((model, _)) = s.bundle.registry.resolve_model(&q.model)
            && s.bundle.registry.offerings(&model.id, None).any(|(d, o)| {
                d.routes(o)
                    && o.operation == SPEAKER
                    && o.audio_response_model.is_some()
                    && o.parameters.iter().any(|p| p == "audio_base64")
            })
        {
            q.profile = "zato.speaker-embeddings.v1".into();
        }
        if let dispatch::Payload::Responses(r) = &payload {
            let (system, other) = r.context_counts();
            trace.context(system, other);
        }
        if matches!(route.operation.as_str(), CHAT | RESPONSES)
            && let Some(limit) = q
                .values
                .get("max_tokens")
                .or_else(|| q.values.get("max_completion_tokens"))
                .or_else(|| q.values.get("max_output_tokens"))
        {
            trace.output_limit(limit);
        }
        let mut stop = trace.track();
        let response = tokio::select! {
            biased;
            _=stop.changed()=>return Err(Fault(409,"operator_stopped")),
            r=dispatch::send(&s, &q, &mut payload, &identity, &token, ip, &mut trace)=>r?,
        };
        Ok((response, global, key))
    }
    .await;
    match result {
        Ok((dispatch::Reply::Rejected(error), _, _)) => buffered(trace, error, error.fault.1),
        Ok((dispatch::Reply::Job(response), _, _)) => {
            let outcome = if response.status() == 202 {
                "ok"
            } else {
                "submission_indeterminate"
            };
            buffered(trace, response, outcome)
        }
        Ok((dispatch::Reply::Switch(upgrade), global, key)) => {
            reply(id, Ok(upgrade.launch(trace, global, key)))
        }
        Ok((
            dispatch::Reply::Json {
                body,
                buffer,
                fingerprint,
                audio_headers,
                outcome,
            },
            _global,
            _key,
        )) => {
            let mut response = buffer.response(body, coding, &mut trace).await;
            response.headers_mut().extend(audio_headers);
            if let Some(fp) = fingerprint {
                response
                    .headers_mut()
                    .insert("x-zato-output-fingerprint", fp);
            }
            buffered(trace, response, outcome)
        }
        Ok((dispatch::Reply::Stream(upstream, offer, kind), global, key)) => reply(
            id,
            Ok(crate::stream::relay(
                upstream,
                trace,
                (global, key, offer),
                kind,
                coding,
            )),
        ),
        Err(e) => {
            let e: Fault = e;
            let mut response = buffered(trace, e, e.1);
            if matches!(e.0, 502 | 504 | 508) || e.1 == "operator_stopped" {
                provider::no_replay(&mut response);
            }
            if e.1 == "music_daily_limit" {
                let left = 86400 - crate::sharing::now() % 86400;
                response
                    .headers_mut()
                    .insert("retry-after", left.to_string().parse().unwrap());
            }
            response
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zato::usage::Recent;

    #[tokio::test]
    async fn waiting_for_input_is_not_gateway_work() {
        let recent = Recent::default();
        let mut trace = Trace::begin(Uuid::new_v4(), 1, recent.clone(), "chat", "test", "/test");
        let stream = unfold(Some("{}"), |next| async move {
            let chunk = next?;
            tokio::time::sleep(Duration::from_millis(8)).await;
            Some((Ok::<_, std::io::Error>(chunk), None))
        });
        let req = axum::http::Request::post("/test")
            .header("content-type", "application/json")
            .body(Body::from_stream(stream))
            .unwrap();
        let (_, n) = read_json::<serde_json::Value>(track_upload(&trace, req), 16)
            .await
            .unwrap();
        assert_eq!(n, 2);
        trace.finish(400, "invalid_request");
        let row = &recent.snapshot()[0];
        assert!(row["upstream_ms"].is_null());
        assert!(row["ms"].as_f64().unwrap() - row["gateway_ms"].as_f64().unwrap() >= 6.0);
    }
}
