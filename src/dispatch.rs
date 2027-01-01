//! Only a failed connection before transmission can advance to another app.
use crate::{
    chat::Chat,
    health::Verdict,
    http::{Fault, TIMEOUT, UNAVAILABLE, UPSTREAM, content_type, single},
    server::{Permit, Shared, buffer::Output},
    stream::Kind,
    text::{self, Embeddings, Responses},
};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::time::timeout;
use zato::{
    auth::{Identity, NodeSettings},
    registry::{Offer, SPEAKER, embedding},
    selection::Request,
    usage::{Trace, Usage},
};

const TOTAL: Duration = Duration::from_secs(120);
// A cold embedding engine may page in the weights on the first request.
pub(crate) const EMBED_HEADERS_SECS: u64 = 60;

pub enum Payload<'a> {
    Chat(Chat<'a>),
    Image(crate::media::Image),
    Decision(crate::decisions::Decision),
    Embeddings(Embeddings),
    Responses(Responses),
    Multipart(Option<reqwest::multipart::Form>),
    Speech(crate::upload::Speech),
    Analysis(crate::audio::Analysis),
}

pub enum Reply {
    Rejected(crate::http::provider::Rejection),
    Job(axum::response::Response),
    Switch(Box<crate::websocket::Upgrade>),
    Json {
        body: Value,
        buffer: Output,
        fingerprint: Option<axum::http::HeaderValue>,
        audio_headers: axum::http::HeaderMap,
        outcome: &'static str,
    },
    Stream(reqwest::Response, Permit, Kind),
}

fn transport(e: reqwest::Error) -> Fault {
    if e.is_timeout() { TIMEOUT } else { UPSTREAM }
}

pub async fn send(
    s: &Shared,
    q: &Request,
    payload: &mut Payload<'_>,
    identity: &Identity,
    token: &str,
    client_ip: std::net::IpAddr,
    trace: &mut Trace,
) -> Result<Reply, Fault> {
    let mut previous = None;
    for attempt in 1..=2 {
        let (target, permit) = s.reserve(q, identity, previous, trace)?;
        let d = target.deployment;
        let o = target.offer;
        let binding = s.bundle.binding(d, o).ok_or(UNAVAILABLE)?;
        // A capacity refusal must happen before the billable POST.
        let buffer = s.output_buffer(q, o)?;
        let request = s.upstreams[&d.id]
            .routed(&binding.path, s.gateway_id, &q.hops, o)?
            .header("x-request-id", trace.trace_id())
            .header(crate::forwarded::XFF, client_ip.to_string());
        let request = if q.background {
            request.header("x-ambient-priority", "background")
        } else {
            request
        };
        let start = Instant::now();
        let request = match payload {
            Payload::Chat(chat) => {
                chat.model.clone_from(&o.upstream_model);
                // Reuse the known input size rather than growing a buffer for
                // every copy of a long chat history. Always serialize the
                // validated projection, never forward provider controls.
                let mut bytes = Vec::with_capacity(q.input_bytes as usize + 64);
                serde_json::to_writer(&mut bytes, chat).map_err(|_| UPSTREAM)?;
                request
                    .header("content-type", "application/json")
                    .body(bytes)
            }
            Payload::Image(i) => {
                i.model.clone_from(&o.upstream_model);
                request.json(i)
            }
            Payload::Decision(d) => {
                d.model.clone_from(&o.upstream_model);
                request.json(d)
            }
            Payload::Embeddings(e) => {
                e.bind(o)?;
                let request = request.json(&e);
                e.model = o.response_model().into();
                request
            }
            Payload::Responses(r) => {
                r.model.clone_from(&o.upstream_model);
                let request = request.json(&r);
                r.model = o.response_model().into();
                request
            }
            Payload::Analysis(a) => {
                a.model.clone_from(&o.upstream_model);
                request.json(a)
            }
            Payload::Speech(speech) => {
                speech.bind(&o.upstream_model);
                request.json(speech)
            }
            Payload::Multipart(form) => {
                let mut form = form
                    .take()
                    .ok_or(UPSTREAM)?
                    .text("model", o.upstream_model.clone());
                let field = "timestamp_granularities[]";
                if let Some(values) = q.values.get(field).and_then(Value::as_array) {
                    let values: Vec<_> = values.iter().filter_map(Value::as_str).collect();
                    // Audio Inference accepts a single field and rejects duplicates.
                    if o.profile == crate::audio::TIMINGS
                        || o.features.iter().any(|f| f == crate::audio::TIMINGS)
                    {
                        form = form.text(field, values.join(","));
                    } else {
                        for value in values {
                            form = form.text(field, value.to_owned());
                        }
                    }
                }
                request.multipart(form)
            }
        };
        trace.diagnostics.add("serialize", start.elapsed());
        // Check the grant after upload, slot reservation and serialization.
        // A retry is a new dispatch even if the first connect never succeeded.
        let start = Instant::now();
        let grant = s.store.authenticate(token.to_owned()).await;
        trace.diagnostics.add("auth", start.elapsed());
        if grant? != *identity {
            return Err(Fault(401, "invalid_key"));
        }
        if !permit.ready() {
            trace.diagnostics.failure = Some("availability_changed");
            return Err(UNAVAILABLE);
        }
        let (total, headers) = match payload {
            Payload::Chat(_) | Payload::Responses(_) => {
                let secs = s
                    .activation
                    .settings
                    .get(&d.id)
                    .map_or(NodeSettings::DEFAULT_TIMEOUT, |n| n.timeout_secs);
                (TOTAL, Duration::from_secs(secs))
            }
            Payload::Decision(_) => (TOTAL, Duration::from_secs(30)),
            Payload::Embeddings(_) => (TOTAL, Duration::from_secs(EMBED_HEADERS_SECS)),
            Payload::Multipart(_)
                if matches!(
                    q.operation.as_str(),
                    "audio.transcribe" | crate::audio::DIARIZE
                ) =>
            {
                (Duration::from_secs(2460), Duration::from_secs(2100))
            }
            _ => (Duration::from_secs(600), Duration::from_secs(120)),
        };
        let budget = total
            .checked_sub(trace.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or(TIMEOUT)?;
        trace.model_revision(s.bundle.registry.model(&o.model));
        trace.quote = s.discovery.quote(d, o);
        trace.attempt(
            &q.model,
            &o.model,
            &d.provider,
            &d.id,
            q.input_bytes as usize,
        );
        // Use the same decision for the request deadline and the body relay.
        // SSE can outlive the JSON budget. Headers and idle reads stay bounded.
        let stream = match payload {
            Payload::Chat(chat) if chat.stream == Some(true) => {
                Some(Kind::Chat(o.response_model().into()))
            }
            Payload::Responses(r) if r.stream == Some(true) => {
                Some(Kind::Responses(r.model.clone()))
            }
            _ => None,
        };
        let request = if stream.is_some() {
            request
        } else {
            request.timeout(budget)
        };
        let result = trace
            .upstream(timeout(
                headers.min(budget),
                crate::transport::send(request),
            ))
            .await;
        if !matches!(&result, Ok((Ok(_), _))) {
            permit.report(Verdict::TransportError, trace.elapsed());
        }
        let (result, dial) = result.map_err(|_| {
            trace.diagnostics.failure = Some("headers_timeout");
            TIMEOUT
        })?;
        if let Some(duration) = dial {
            trace.diagnostics.add("connect", duration);
            trace.diagnostics.dialed = Some(true);
        } else if result.is_ok() && trace.diagnostics.dialed.is_none() {
            trace.diagnostics.dialed = Some(false);
        }
        let upstream = match result {
            Ok(res) => res,
            Err(e)
                if attempt == 1
                    && matches!(payload, Payload::Chat(_))
                    && q.controls.allow_fallbacks
                    && q.deployment_pin.is_none()
                    && e.is_connect()
                    && !e.is_timeout() =>
            {
                trace.retry();
                previous = Some(d.id.as_str());
                continue;
            }
            Err(e) => {
                trace.diagnostics.failure = Some(match (e.is_connect(), e.is_timeout()) {
                    (true, true) => "connect_timeout",
                    (true, false) => "connect_failed",
                    (false, true) => "headers_timeout",
                    _ => "headers_failed",
                });
                return Err(transport(e));
            }
        };
        trace.headers(upstream.status().as_u16());
        if upstream.status() != 200 {
            let mut error =
                crate::http::provider::Rejection::from_response(&upstream, o.relay.is_some());
            trace.diagnostics.retry_after_secs = error.retry_after;
            if matches!(error.status, 400 | 413 | 422)
                && matches!(payload, Payload::Chat(_) | Payload::Responses(_))
            {
                if let Some(fault) = trace
                    .upstream(crate::http::provider::token_error(
                        upstream,
                        o.relay.is_some(),
                    ))
                    .await
                {
                    error.fault = fault;
                }
            } else if matches!(error.status, 429 | 503)
                && matches!(payload, Payload::Multipart(_) | Payload::Analysis(_))
                && !s.upstreams[&d.id].external
                && let Some(fault) = trace
                    .upstream(crate::audio::scheduler_error(upstream))
                    .await
            {
                if fault.1 == "preempted" {
                    trace.usage.service.insert("preemptions", 1.into());
                }
                // Yielding work is not a node failure. Keep the bounded
                // Retry-After value, but leave rescheduling to the worker.
                error.fault = fault;
                return Ok(Reply::Rejected(error));
            }
            permit.report(Verdict::HttpStatus(error), trace.elapsed());
            return Ok(Reply::Rejected(error));
        }
        let reply = match response_kind(payload, o, &upstream, stream, trace) {
            Ok(Some(kind)) => return Ok(Reply::Stream(upstream, permit, kind)),
            Ok(None) => decode_json(s, q, payload, o, upstream, trace, buffer).await,
            Err(error) => Err(error),
        };
        if reply.is_err() && trace.diagnostics.failure.is_none() {
            trace.diagnostics.failure = Some("invalid_response");
        }
        let verdict = match &reply {
            Ok(_) => Verdict::Valid,
            Err(Fault(504, _)) => Verdict::TransportError,
            Err(_) => Verdict::ContractError,
        };
        permit.report(verdict, trace.elapsed());
        return reply;
    }
    Err(UPSTREAM)
}

fn response_kind(
    payload: &Payload<'_>,
    offer: &Offer,
    upstream: &reqwest::Response,
    stream: Option<Kind>,
    trace: &mut Trace,
) -> Result<Option<Kind>, Fault> {
    if upstream.headers().contains_key("content-encoding") {
        return Err(UPSTREAM);
    }
    if let Payload::Speech(speech) = payload {
        let limit = offer.limits.max_output_bytes.ok_or(UPSTREAM)?;
        if upstream
            .content_length()
            .is_some_and(|n| n == 0 || n > limit as u64)
        {
            return Err(UPSTREAM);
        }
        let mime = [
            "audio/mpeg",
            "audio/mp3",
            "audio/wav",
            "audio/x-wav",
            "audio/ogg",
            "audio/opus",
            "audio/flac",
            "audio/aac",
            "audio/pcm",
            "application/octet-stream",
        ]
        .into_iter()
        .find(|ty| content_type(upstream.headers(), ty))
        .ok_or(UPSTREAM)?;
        trace.usage = speech.check_audio(mime, upstream.headers())?;
        return Ok(Some(Kind::Audio(mime, limit)));
    }
    if let Some(kind) = stream {
        if !content_type(upstream.headers(), "text/event-stream") {
            return Err(UPSTREAM);
        }
        return Ok(Some(kind));
    }
    if !content_type(upstream.headers(), "application/json") {
        return Err(UPSTREAM);
    }
    Ok(None)
}

async fn decode_json(
    s: &Shared,
    q: &Request,
    payload: &Payload<'_>,
    o: &Offer,
    upstream: reqwest::Response,
    trace: &mut Trace,
    buffer: Output,
) -> Result<Reply, Fault> {
    let audio_headers = if matches!(payload, Payload::Multipart(_) | Payload::Analysis(_)) {
        crate::audio::headers(upstream.headers())
    } else {
        Default::default()
    };
    let timings: Vec<_> = upstream
        .headers()
        .get_all("server-timing")
        .iter()
        .cloned()
        .collect();
    let decision = matches!(payload, Payload::Decision(_));
    let fingerprint = if decision || embedding(&o.operation) {
        let fp = o.output_fingerprint.as_deref().ok_or(UPSTREAM)?;
        if single(upstream.headers(), "x-zato-output-fingerprint")
            .map_err(|_| UPSTREAM)?
            .is_some_and(|actual| actual != fp)
        {
            return Err(UPSTREAM);
        }
        Some(fp)
    } else {
        None
    };
    let bytes = read_response(upstream, trace, buffer.limit).await?;
    let start = Instant::now();
    let mut body = if let Payload::Image(i) = payload {
        i.response(&bytes)?
    } else if decision {
        crate::decisions::response(&bytes)?
    } else {
        serde_json::from_slice(&bytes).map_err(|_| UPSTREAM)?
    };
    drop(bytes);
    if let Some(fp) = fingerprint
        && body
            .get("output_fingerprint")
            .is_some_and(|actual| actual != fp)
    {
        return Err(UPSTREAM);
    }
    let mut outcome = "ok";
    trace.usage = match payload {
        Payload::Image(_) => {
            trace.generations(body["data"].as_array().ok_or(UPSTREAM)?.len());
            Usage::default()
        }
        Payload::Decision(d) => {
            let model = s.bundle.registry.model(&o.model).ok_or(UPSTREAM)?;
            d.validate(&body, model, o)?
        }
        Payload::Embeddings(e) if e.valid_output(&body, o.dimensions().ok_or(UPSTREAM)?) => {
            Usage::from_embeddings(&body["usage"])
        }
        Payload::Analysis(a) => {
            let model = s.bundle.registry.model(&o.model).ok_or(UPSTREAM)?;
            a.check(&body, model, o)?;
            Usage::from_speaker(&body, &body["analysis"]["quality"])
        }
        Payload::Multipart(_)
            if matches!(
                o.operation.as_str(),
                crate::audio::DIARIZE | crate::audio::VAD
            ) =>
        {
            if !crate::audio::valid_segments(&body, q) {
                return Err(UPSTREAM);
            }
            Usage::from_transcription(&body, o.operation == crate::audio::DIARIZE)
        }
        Payload::Multipart(_) if o.operation == SPEAKER => {
            let model = s.bundle.registry.model(&o.model).ok_or(UPSTREAM)?;
            let clean = text::speaker(&mut body, model, o, fingerprint.ok_or(UPSTREAM)?)?;
            let usage = Usage::from_speaker(&body, &clean["quality"]);
            body = clean;
            usage
        }
        Payload::Responses(r) => {
            outcome = text::terminal(&body, &r.model).ok_or(UPSTREAM)?.outcome();
            Usage::response_body(&body)
        }
        Payload::Multipart(_) if crate::upload::transcription(&body, q.diarized()) => {
            Usage::from_transcription(&body, q.diarized())
        }
        Payload::Chat(_) => {
            crate::chat::validate_chat_completion(&body, o.response_model()).map_err(|reason| {
                trace.diagnostics.failure = Some(reason);
                UPSTREAM
            })?;
            let mut usage = Usage::default();
            usage.observe_chat(&body);
            usage
        }
        _ => return Err(UPSTREAM),
    };
    if matches!(o.operation.as_str(), "audio.transcribe" | SPEAKER) {
        for header in timings.iter().filter_map(|v| v.to_str().ok()) {
            trace
                .usage
                .audio_server_timing(header, o.operation == SPEAKER, q.diarized());
        }
    } else if let Some(header) = timings.first().and_then(|v| v.to_str().ok()) {
        trace.usage.server_timing(header);
    }
    if matches!(payload, Payload::Multipart(_) | Payload::Analysis(_)) {
        trace.usage.audio_metrics(q.audio_ms, trace.upstream_ms());
    }
    trace.diagnostics.add("response", start.elapsed());
    Ok(Reply::Json {
        audio_headers,
        body,
        buffer,
        fingerprint: fingerprint
            .map(|fp| fp.parse())
            .transpose()
            .map_err(|_| UPSTREAM)?,
        outcome,
    })
}

pub(crate) async fn read_response(
    mut upstream: reqwest::Response,
    trace: &mut Trace,
    limit: usize,
) -> Result<Vec<u8>, Fault> {
    if upstream.content_length().is_some_and(|n| n > limit as u64) {
        trace.diagnostics.failure = Some("response_size");
        return Err(UPSTREAM);
    }
    let mut bytes = Vec::with_capacity(
        upstream
            .content_length()
            .unwrap_or_default()
            .min(1024 * 1024) as usize,
    );
    while let Some(chunk) = trace.upstream(upstream.chunk()).await.map_err(|e| {
        trace.diagnostics.failure = Some(if e.is_timeout() {
            "body_timeout"
        } else {
            "upstream_read"
        });
        transport(e)
    })? {
        trace.record(chunk.len());
        if trace.bytes > limit {
            trace.diagnostics.failure = Some("response_size");
            return Err(UPSTREAM);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
