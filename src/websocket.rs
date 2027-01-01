//! One authenticated HTTP/1.1 upgrade, one pinned app, no replay.
mod events;
use crate::{
    dispatch::Reply,
    health::Verdict,
    http::{Fault, INVALID, TIMEOUT, UNAVAILABLE, UPSTREAM, single},
    server::{Permit, Shared},
};
use axum::{
    body::Body,
    extract::{Query, Request},
    http::Version,
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use std::time::{Duration, Instant};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Error, Message,
        handshake::{client::generate_key, derive_accept_key, server::create_response_with_body},
        protocol::{CloseFrame, Role, WebSocketConfig},
    },
};
use zato::{auth::Identity, selection, usage::Trace};

const MAX_MESSAGE: usize = 1024 * 1024;
const IDLE: Duration = Duration::from_secs(120);
const WRITE: Duration = Duration::from_secs(10);
const TOTAL: Duration = Duration::from_secs(3600);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    model: Option<String>,
    intent: Option<String>,
}

pub struct Upgrade {
    response: Response,
    client: OnUpgrade,
    upstream: reqwest::Upgraded,
    offer: Permit,
    limit: u64,
    session: events::Session,
}

fn default_model(s: &Shared, identity: &Identity, q: &selection::Request) -> Result<String, Fault> {
    let r = &s.bundle.registry;
    if !identity.policy.operations.contains(&q.operation) {
        return Err(Fault(403, "operation_forbidden"));
    }
    if r.aliases.contains_key("realtime/default") {
        return Ok("realtime/default".to_owned());
    }
    // An outage must not silently change the default. Consider configured
    // routes and key scope, independent of temporary readiness and load.
    let p = &identity.policy;
    let mut choices = p.models.iter().filter(|id| {
        r.offerings(id, Some((&q.operation, &q.profile)))
            .any(|(d, o)| {
                d.routes(o)
                    && p.providers.contains(&d.provider)
                    && q.provider_pin.as_ref().is_none_or(|v| v == &d.provider)
                    && q.deployment_pin.as_ref().is_none_or(|v| v == &d.id)
                    && (!(p.private_only || q.private_only)
                        || r.provider(&d.provider).is_some_and(|v| {
                            v.processing_chain_private && v.data_policy == "private"
                        }))
            })
    });
    let first = choices
        .next()
        .ok_or(Fault(403, "realtime_model_forbidden"))?;
    if choices.next().is_some() {
        return Err(Fault(400, "realtime_model_required"));
    }
    Ok(first.clone())
}

pub async fn open(
    s: &Shared,
    req: Request,
    mut q: selection::Request,
    identity: &Identity,
    token: &str,
    client_ip: std::net::IpAddr,
    trace: &mut Trace,
) -> Result<Reply, Fault> {
    let h = req.headers();
    if req.version() != Version::HTTP_11
        || h.contains_key("transfer-encoding")
        || single(h, "content-length")?.is_some_and(|v| v != "0")
        || h.contains_key("sec-websocket-protocol")
        || !STANDARD
            .decode(single(h, "sec-websocket-key")?.ok_or(INVALID)?)
            .is_ok_and(|v| v.len() == 16)
    {
        return Err(INVALID);
    }
    for name in ["upgrade", "connection", "sec-websocket-version"] {
        single(h, name)?;
    }
    let response = create_response_with_body(&req, Body::empty).map_err(|_| INVALID)?;
    let Model { model, intent } = Query::<Model>::try_from_uri(req.uri())
        .map_err(|_| INVALID)?
        .0;
    if intent.as_deref().is_some_and(|s| s != "transcription") {
        return Err(Fault(400, "invalid_realtime_intent"));
    }
    q.model = match model {
        Some(id) => id,
        None if intent.is_some() => default_model(s, identity, &q)?,
        _ => return Err(INVALID),
    };
    if q.model.is_empty() || q.model.len() > 256 {
        return Err(INVALID);
    }
    let (target, offer) = s.reserve(&q, identity, None, trace)?;
    let (d, o) = (target.deployment, target.offer);
    let binding = s.bundle.binding(d, o).ok_or(UNAVAILABLE)?;
    let key = generate_key();
    let request = s.upstreams[&d.id]
        .routed(&binding.path, s.gateway_id, &q.hops, o)?
        .header("x-request-id", trace.trace_id())
        .header(crate::forwarded::XFF, client_ip.to_string())
        .version(Version::HTTP_11)
        .query(&[("model", &o.upstream_model)])
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", &key);
    if !s.ready(&d.id) {
        return Err(UNAVAILABLE);
    }
    trace.model_revision(s.bundle.registry.model(&o.model));
    trace.quote = s.discovery.quote(d, o);
    trace.attempt(&q.model, &o.model, &d.provider, &d.id, 0);
    let start = Instant::now();
    let result = timeout(WRITE, trace.upstream(request.send())).await;
    let res = match result {
        Ok(Ok(response)) => response,
        _ => {
            offer.report(Verdict::TransportError, trace.elapsed());
            return Err(match result {
                Ok(Err(e)) if !e.is_timeout() => UPSTREAM,
                _ => TIMEOUT,
            });
        }
    };
    trace.headers(res.status().as_u16());
    if res.status().is_client_error() || res.status().is_server_error() {
        let error = crate::http::provider::Rejection::from_response(&res, o.relay.is_some());
        offer.report(Verdict::HttpStatus(error), trace.elapsed());
        return Ok(Reply::Rejected(error));
    }
    let result = timeout(
        WRITE.saturating_sub(start.elapsed()),
        connect(res, &key, trace),
    )
    .await
    .unwrap_or(Err(TIMEOUT));
    s.response(&d.id, if result.is_ok() { 101 } else { 502 });
    let upstream = result?;
    // Revocation or replacement during a slow upstream handshake must win.
    if s.store.authenticate(token.to_owned()).await? != *identity {
        return Err(Fault(401, "invalid_key"));
    }
    if !s.ready(&d.id) {
        return Err(UNAVAILABLE);
    }
    let mut labels: std::collections::BTreeMap<_, _> = [
        ("tenant", &identity.tenant_id),
        ("key_id", &identity.key_id),
        ("node", &d.id),
        ("model", &q.model),
        ("resolved", &o.model),
        ("operation", &o.operation),
        ("provider", &d.provider),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.clone()))
    .collect();
    labels.insert("app".to_owned(), trace.app().to_owned());
    if let Some(m) = s.bundle.registry.model(&o.model) {
        labels.insert("model_revision".into(), m.revision.clone());
    }
    Ok(Reply::Switch(Box::new(Upgrade {
        session: events::Session {
            public: q.model,
            resolved: o.model.clone(),
            upstream: o.upstream_model.clone(),
            labels,
            strict: o.features.iter().any(|f| f == "pcm16"),
            rate: 24000,
            audio_us: 0,
            max_seconds: o.limits.max_audio_seconds,
            first: None,
            commit: None,
            errors: 0,
        },
        response,
        client: hyper::upgrade::on(req),
        upstream,
        offer,
        limit: o.limits.max_input_bytes,
    })))
}

fn validate(res: &reqwest::Response, key: &str) -> Result<(), Fault> {
    let h = res.headers();
    let header = |name| single(h, name).ok().flatten().unwrap_or_default();
    if res.status() != 101
        || !header("upgrade").eq_ignore_ascii_case("websocket")
        || !header("connection")
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        || header("sec-websocket-accept") != derive_accept_key(key.as_bytes())
        || h.contains_key("sec-websocket-extensions")
        || h.contains_key("sec-websocket-protocol")
    {
        return Err(UPSTREAM);
    }
    Ok(())
}

pub async fn probe(up: &crate::transport::Upstream, path: &str, id: &str) -> Result<(), Fault> {
    timeout(WRITE, async {
        let key = generate_key();
        let res = up
            .request(reqwest::Method::GET, path)
            .version(Version::HTTP_11)
            .query(&[("model", id)])
            .header("connection", "Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", &key)
            .send()
            .await
            .map_err(|_| UPSTREAM)?;
        validate(&res, &key)?;
        let socket = res.upgrade().await.map_err(|_| UPSTREAM)?;
        let mut ws = App::from_raw_socket(
            socket,
            Role::Client,
            Some(
                WebSocketConfig::default()
                    .max_message_size(Some(MAX_MESSAGE))
                    .max_frame_size(Some(MAX_MESSAGE)),
            ),
        )
        .await;
        let msg = ws.next().await.ok_or(UPSTREAM)?.map_err(|_| UPSTREAM)?;
        let event: serde_json::Value =
            serde_json::from_str(msg.to_text().map_err(|_| UPSTREAM)?).map_err(|_| UPSTREAM)?;
        if event["type"] != "session.created"
            || event
                .pointer("/session/audio/input/transcription/model")
                .is_some_and(|v| v != id)
        {
            return Err(UPSTREAM);
        }
        let _ = ws.close(None).await;
        Ok(())
    })
    .await
    .map_err(|_| TIMEOUT)?
}

async fn connect(
    res: reqwest::Response,
    key: &str,
    trace: &mut Trace,
) -> Result<reqwest::Upgraded, Fault> {
    validate(&res, key)?;
    trace.upstream(res.upgrade()).await.map_err(|_| UPSTREAM)
}

type Client = WebSocketStream<TokioIo<Upgraded>>;
type App = WebSocketStream<reqwest::Upgraded>;

impl Upgrade {
    pub fn launch(self, mut trace: Trace, global: Permit, key: Permit) -> Response {
        trace.status = Some(101);
        // A duplex session has no unique request/response boundary. Measure
        // gateway and upstream latency only for the HTTP upgrade handshake.
        trace.hand_off();
        let mut session = self.session;
        let mut stop = key.watch_stream(
            trace.id,
            trace.stream_signal("websocket"),
            Some(std::mem::take(&mut session.labels)),
        );
        tokio::spawn(async move {
            let _permits = (global, key, self.offer);
            let Ok(Ok(socket)) = timeout(WRITE, self.client).await else {
                return;
            };
            let config = WebSocketConfig::default()
                .read_buffer_size(16 * 1024)
                .write_buffer_size(0)
                .max_write_buffer_size(MAX_MESSAGE * 2)
                .max_message_size(Some(MAX_MESSAGE))
                .max_frame_size(Some(MAX_MESSAGE));
            let mut client =
                Client::from_raw_socket(TokioIo::new(socket), Role::Server, Some(config)).await;
            let mut app = App::from_raw_socket(self.upstream, Role::Client, Some(config)).await;
            let mut input = 0;
            let end = tokio::select! {
                _=stop.2.wait_for(|v|*v)=>End::Stop(1001,"operator_stopped"),
                result=timeout(TOTAL,relay(&mut client,&mut app,&mut trace,&mut input,self.limit,&mut session))=>
                    result.unwrap_or(End::Stop(1001,"deadline")),
            };
            let (code, outcome) = match end {
                End::Closed(code) => (
                    code,
                    if matches!(code, 1000 | 1001 | 1005) {
                        "ok"
                    } else {
                        "incomplete"
                    },
                ),
                End::Stop(code, outcome) => {
                    let close = Message::Close(Some(CloseFrame {
                        code: code.into(),
                        reason: outcome.into(),
                    }));
                    let _ = timeout(Duration::from_secs(2), async {
                        tokio::join!(client.send(close.clone()), app.send(close))
                    })
                    .await;
                    (code, outcome)
                }
            };
            tokio::join!(shutdown(client.get_mut()), shutdown(app.get_mut()));
            session.finish(&mut trace, outcome);
            trace.websocket_end(input, code, outcome);
        });
        self.response
    }
}

// On a size error, the peer may still be sending the rejected frame.
// Avoid resetting TCP and losing the close code. Bound both wait and bytes.
async fn shutdown(socket: &mut (impl AsyncRead + AsyncWrite + Unpin)) {
    let _ = timeout(Duration::from_secs(1), async {
        socket.shutdown().await?;
        io::copy(&mut socket.take((2 * MAX_MESSAGE) as u64), &mut io::sink()).await
    })
    .await;
}

enum End {
    Closed(u16),
    Stop(u16, &'static str),
}

#[derive(Default)]
struct Rate {
    window: Option<Instant>,
    messages: usize,
    bytes: usize,
}
impl Rate {
    fn allow(&mut self, len: usize) -> bool {
        if self
            .window
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.window = Some(Instant::now());
            self.messages = 0;
            self.bytes = 0;
        }
        self.messages += 1;
        self.bytes += len;
        self.messages <= 128 && self.bytes <= 4 * MAX_MESSAGE
    }
}

// One message at a time. Awaiting a write propagates backpressure to both
// peers. Each hop answers its own ping and acknowledges the peer's close.
async fn relay(
    client: &mut Client,
    app: &mut App,
    trace: &mut Trace,
    input: &mut usize,
    limit: u64,
    session: &mut events::Session,
) -> End {
    let (mut incoming, mut outgoing) = (Rate::default(), Rate::default());
    loop {
        let (from_client, event) = tokio::select! {
            msg=client.next()=>(true,msg),
            msg=app.next()=>(false,msg),
            _=tokio::time::sleep(IDLE)=>return End::Stop(1001,"idle_timeout"),
        };
        let mut msg = match event {
            Some(Ok(msg)) => msg,
            Some(Err(Error::Capacity(_))) => return End::Stop(1009, "message_too_large"),
            _ if from_client => return End::Stop(1001, "disconnected"),
            _ => return End::Stop(1011, "incomplete"),
        };
        if let Message::Close(frame) = &msg {
            let code = frame.as_ref().map_or(1005, |f| u16::from(f.code));
            let closing = async {
                if from_client {
                    let _ = client.flush().await;
                    app.send(msg).await
                } else {
                    let _ = app.flush().await;
                    client.send(msg).await
                }
            };
            return if matches!(timeout(WRITE, closing).await, Ok(Ok(()))) {
                End::Closed(code)
            } else {
                End::Stop(1011, "incomplete")
            };
        }
        let rate = if from_client {
            &mut incoming
        } else {
            &mut outgoing
        };
        if !rate.allow(msg.len()) {
            return End::Stop(1008, "rate_limit");
        }
        let control = msg.is_ping() || msg.is_pong();
        if !control && from_client {
            *input += msg.len();
            if *input as u64 > limit {
                return End::Stop(1009, "input_limit");
            }
        } else if !control {
            trace.record(msg.len());
        }
        if !control && let Err(end) = session.inspect(&mut msg, from_client, trace) {
            return end;
        }
        let write = async {
            match (from_client, control) {
                (true, true) => client.flush().await,
                (false, true) => app.flush().await,
                (true, false) => app.send(msg).await,
                (false, false) => client.send(msg).await,
            }
        };
        if !matches!(timeout(WRITE, write).await, Ok(Ok(()))) {
            return End::Stop(1011, "write_failed");
        }
    }
}
