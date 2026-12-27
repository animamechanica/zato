//! The downstream body owns the response, admission permits and trace.
//! Dropping it closes the upstream read without claiming remote cancellation.
use crate::{
    health::Verdict,
    http::encoding::{Coding, Encoder},
    server::Permit,
};
use axum::{
    body::{Body, Bytes},
    response::{IntoResponse, Response},
};
use futures_util::stream::unfold;
use serde::Deserialize;
use serde_json::Value;
use std::io;
use zato::usage::{Trace, Usage};

pub enum Kind {
    Audio(&'static str, usize),
    Artifact(&'static str),
    Chat(String),
    Responses(String),
}

pub const MAX_ARTIFACT: usize = 256 * 1024 * 1024;
// Responses terminal events can include the entire generated text.
const MAX_OBSERVED: usize = 1024 * 1024;

// Skip building a Value only for fully validated ordinary text deltas.
// Unknown fields (including errors, timings and tools) and non-null
// usage fall back to the full parser. Serde's
// IgnoredAny would skip validation of some malformed strings and numbers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TextChunk<'a> {
    id: &'a str,
    object: &'a str,
    created: u64,
    model: &'a str,
    system_fingerprint: Option<&'a str>,
    choices: [TextChoice; 1],
    #[serde(default)]
    usage: (),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TextChoice {
    index: u64,
    delta: TextDelta,
    #[serde(default)]
    logprobs: (),
    finish_reason: (),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextDelta {
    content: Option<Fragment>,
    reasoning_content: Option<Fragment>,
    reasoning: Option<Fragment>,
}

// Only the first non-empty fragment matters. Validate escapes and UTF-8 in
// one pass, borrowing even the deserializer's temporary unescaped string.
struct Fragment(bool);
impl<'de> Deserialize<'de> for Fragment {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Text;
        impl serde::de::Visitor<'_> for Text {
            type Value = Fragment;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a text fragment")
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Fragment, E> {
                Ok(Fragment(!s.is_empty()))
            }
        }
        d.deserialize_str(Text)
    }
}

#[derive(Default)]
struct Observer {
    check_model: Option<String>,
    mismatch: bool,
    response_model: Option<String>,
    terminal: Option<crate::text::Terminal>,
    reported: bool,
    pending: Vec<u8>,
    parse_failed: bool,
    done: bool,
    error: bool,
    token: bool,
    events: u64,
    full_parse: u64,
}

impl Observer {
    fn failed(&self) -> bool {
        self.error || self.mismatch || self.parse_failed
    }

    fn outcome(&self) -> Option<&'static str> {
        if self.failed() || !self.pending.is_empty() {
            None
        } else if self.response_model.is_some() {
            self.terminal.map(|t| t.outcome())
        } else {
            (self.done && self.events > 0).then_some("ok")
        }
    }

    // Only release whole, checked events. HTTP chunks can split a model ID,
    // a UTF-8 character or even the final CRLF. Scan each new byte once.
    fn forward(&mut self, chunk: Bytes, usage: &mut Usage) -> Bytes {
        let old = self.pending.len();
        let data = if old == 0 {
            &chunk[..]
        } else {
            self.pending.extend_from_slice(&chunk);
            &self.pending[..]
        };
        let end = (old..data.len())
            .rev()
            .find(|&i| {
                data[i] == b'\n'
                    && (i == 0
                        || data[..i].ends_with(b"\n")
                        || data[..i].ends_with(b"\n\r")
                        || data[..i] == *b"\r")
            })
            .map_or(0, |i| i + 1);
        if data.len() - end > MAX_OBSERVED {
            self.parse_failed = true;
        } else if end == 0 {
            if old == 0 {
                self.pending.extend_from_slice(&chunk);
            }
            return Bytes::new();
        } else {
            let mut wire = if old == 0 {
                chunk
            } else {
                Bytes::from(std::mem::take(&mut self.pending))
            };
            self.pending.extend_from_slice(&wire.split_off(end));
            self.frames(&wire, usage);
            if !self.failed() {
                return wire;
            }
        }
        *usage = Usage::default();
        Bytes::new()
    }

    fn frames(&mut self, wire: &[u8], usage: &mut Usage) {
        use std::borrow::Cow;
        let mut data: Option<Cow<[u8]>> = None;
        let mut size = 0;
        for line in wire.split_inclusive(|&b| b == b'\n') {
            size += line.len();
            let line = &line[..line.len() - 1];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            // Reject ambiguous bare CR delimiters instead of letting the
            // downstream SSE parser see an event the validator didn't see.
            if size > MAX_OBSERVED || line.contains(&b'\r') {
                self.parse_failed = true;
                return;
            }
            if line.is_empty() {
                if let Some(event) = data.take() {
                    self.event(event.trim_ascii(), usage);
                    if self.failed() {
                        return;
                    }
                }
                size = 0;
            } else if let Some(value) = line.strip_prefix(b"data:") {
                let value = value.strip_prefix(b" ").unwrap_or(value);
                if let Some(buf) = &mut data {
                    buf.to_mut().push(b'\n');
                    buf.to_mut().extend_from_slice(value);
                } else {
                    data = Some(Cow::Borrowed(value));
                }
            }
        }
    }

    fn observe(&mut self, chunk: &[u8], usage: &mut Usage) {
        self.forward(Bytes::copy_from_slice(chunk), usage);
    }

    fn event(&mut self, event: &[u8], usage: &mut Usage) {
        if event.is_empty() {
            return;
        }
        if self.done {
            self.error = true;
            return;
        }
        if event == b"[DONE]" {
            self.error =
                self.events == 0 || (self.response_model.is_some() && self.terminal.is_none());
            self.done = !self.error;
            return;
        }
        if self.terminal.is_some() {
            self.error = true;
            return;
        }
        self.events += 1;
        if self.response_model.is_none()
            && let Ok(delta) = serde_json::from_slice::<TextChunk>(event)
        {
            self.mismatch = self
                .check_model
                .as_deref()
                .is_some_and(|id| id != delta.model);
            self.error = delta.object != "chat.completion.chunk";
            if !self.token {
                let t = &delta.choices[0].delta;
                self.token = [&t.content, &t.reasoning_content, &t.reasoning]
                    .into_iter()
                    .flatten()
                    .any(|f| f.0);
            }
            return;
        }
        self.full_parse += 1;
        let text = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty());
        match serde_json::from_slice::<Value>(event) {
            Ok(v) if !v["error"].is_null() => self.error = true,
            Ok(v) if self.response_model.is_some() => {
                let response = &v["response"];
                match v["type"].as_str() {
                    Some(kind @ ("response.completed" | "response.incomplete")) => {
                        self.terminal = crate::text::terminal(
                            response,
                            self.response_model.as_deref().unwrap(),
                        )
                        .filter(|t| t.event() == kind);
                        if self.terminal.is_some() {
                            *usage = Usage::response_body(response);
                        } else {
                            self.error = true;
                        }
                    }
                    Some(
                        "response.output_text.delta"
                        | "response.reasoning_summary_text.delta"
                        | "response.reasoning_text.delta"
                        | "response.refusal.delta",
                    ) => {
                        self.token |= text(&v["delta"]);
                    }
                    Some("response.failed" | "error") | None => self.error = true,
                    Some(_) => (),
                }
            }
            Ok(v) => {
                if let Some(expected) = &self.check_model {
                    if v["model"] != *expected {
                        self.mismatch = true;
                        return;
                    }
                    if v["object"] != "chat.completion.chunk"
                        || !v["choices"].as_array().is_some_and(|rows| {
                            if rows.is_empty() {
                                v["usage"].is_object() || v["timings"].is_object()
                            } else {
                                rows.iter().all(|row| row["delta"].is_object())
                            }
                        })
                    {
                        self.error = true;
                        return;
                    }
                }
                if !self.token
                    && let Some(choices) = v["choices"].as_array()
                {
                    self.token = choices.iter().any(|choice| {
                        let d = &choice["delta"];
                        text(&d["content"])
                            || text(&d["audio"]["data"])
                            || text(&d["audio"]["transcript"])
                            || text(&d["refusal"])
                            || text(&d["reasoning_content"])
                            || text(&d["reasoning"])
                            || d["tool_calls"].as_array().is_some_and(|calls| {
                                calls.iter().any(|call| {
                                    text(&call["function"]["name"])
                                        || text(&call["function"]["arguments"])
                                })
                            })
                    });
                }
                if !v["usage"].is_null() || v["timings"].is_object() {
                    usage.observe_chat(&v);
                }
            }
            Err(_) => self.parse_failed = true,
        }
    }
}

pub fn check_responses(bytes: &[u8], expected: &str) -> bool {
    let mut obs = Observer {
        response_model: Some(expected.into()),
        ..Default::default()
    };
    obs.observe(bytes, &mut Usage::default());
    obs.outcome() == Some("ok")
}

pub fn check_chat(bytes: &[u8], expected: &str, usage: &mut Usage) -> Result<(), &'static str> {
    let mut obs = Observer {
        check_model: Some(expected.into()),
        ..Default::default()
    };
    obs.observe(bytes, usage);
    if obs.mismatch {
        return Err("model_mismatch");
    }
    if obs.parse_failed || !obs.token || obs.outcome() != Some("ok") {
        return Err("incomplete");
    }
    Ok(())
}

pub fn relay(
    upstream: reqwest::Response,
    mut trace: Trace,
    permits: (Permit, Permit, Permit),
    kind: Kind,
    coding: Option<Coding>,
) -> Response {
    trace.status = Some(200);
    let artifact = matches!(kind, Kind::Artifact(_));
    let limit = match kind {
        Kind::Audio(_, limit) => Some(limit),
        Kind::Artifact(_) => Some(MAX_ARTIFACT),
        _ => None,
    };
    let (mime, observer) = match kind {
        Kind::Audio(mime, _) | Kind::Artifact(mime) => (mime, None),
        Kind::Chat(model) => (
            "text/event-stream",
            Some(Observer {
                check_model: Some(model),
                ..Default::default()
            }),
        ),
        Kind::Responses(model) => (
            "text/event-stream",
            Some(Observer {
                response_model: Some(model),
                ..Default::default()
            }),
        ),
    };
    if observer.is_some() {
        trace.start_sse();
    } else {
        trace.hand_off();
    }
    let coding = coding.filter(|_| observer.is_some());
    let encoder = coding.map(|c| {
        let start = std::time::Instant::now();
        let writer = Encoder::new(c);
        trace.diagnostics.response_encoding = Some(c.name());
        trace.diagnostics.add("compress", start.elapsed());
        writer
    });
    let stop = permits.1.watch_stream(
        trace.id,
        trace.stream_signal(if observer.is_some() { "sse" } else { "binary" }),
        None,
    );
    let initial = Some((upstream, trace, permits, observer, stop, encoder));
    let stream = unfold(initial, move |state| async move {
        let (mut upstream, mut trace, permits, mut observer, mut stop, mut encoder) = state?;
        loop {
            let next = tokio::time::timeout(std::time::Duration::from_secs(120), upstream.chunk());
            let result = tokio::select! {
                biased;
                _=stop.2.wait_for(|v|*v)=>{ trace.finish(200,"operator_stopped");return Some((Err(io::Error::other("stream stopped")),None)) },
                r=trace.upstream(next)=>r
            };
            return match result {
                Ok(Ok(Some(mut chunk))) => {
                    if limit.is_some_and(|max| chunk.len() > max.saturating_sub(trace.bytes)) {
                        trace.diagnostics.failure = Some("response_size");
                        if !artifact {
                            permits
                                .2
                                .report(Verdict::StreamContractError, trace.elapsed());
                        }
                        tokio::task::yield_now().await;
                        trace.finish(200, "incomplete");
                        return Some((Err(io::Error::other("upstream output too large")), None));
                    }
                    if let Some(obs) = &mut observer {
                        chunk = obs.forward(chunk, &mut trace.usage);
                        trace.diagnostics.sse_full_parse = Some(obs.full_parse);
                        if obs.failed() {
                            trace.diagnostics.failure = Some(if obs.mismatch {
                                "model_mismatch"
                            } else if obs.parse_failed {
                                "invalid_event"
                            } else {
                                "stream_error"
                            });
                            permits
                                .2
                                .report(Verdict::StreamContractError, trace.elapsed());
                            // Let HTTP flush the headers before signalling a broken body,
                            // even if the first read already contained a bad event.
                            tokio::task::yield_now().await;
                            trace.finish(200, "incomplete");
                            return Some((Err(io::Error::other("invalid upstream event")), None));
                        }
                        if chunk.is_empty() {
                            continue;
                        }
                        // SDKs often close immediately at the terminal event.
                        let outcome = obs.outcome();
                        if outcome.is_some() && !obs.reported {
                            permits.2.report(Verdict::Valid, trace.elapsed());
                            obs.reported = true;
                        }
                    }
                    let original = chunk.len();
                    if let Some(writer) = &mut encoder {
                        let start = std::time::Instant::now();
                        match writer.chunk(&chunk) {
                            Ok(data) => chunk = data,
                            Err(e) => {
                                trace.diagnostics.failure = Some("compression_error");
                                trace.finish(200, "incomplete");
                                return Some((Err(e), None));
                            }
                        }
                        trace.diagnostics.add("compress", start.elapsed());
                        *trace.diagnostics.wire_output_bytes.get_or_insert(0) += chunk.len();
                    }
                    if let Some(obs) = &observer {
                        trace.stream_progress(obs.token, obs.outcome(), Some(obs.events));
                    }
                    trace.record(original);
                    trace.hand_off();
                    Some((
                        Ok(chunk),
                        Some((upstream, trace, permits, observer, stop, encoder)),
                    ))
                }
                Ok(Ok(None)) if observer.is_none() && trace.bytes > 0 => {
                    if !artifact {
                        permits.2.report(Verdict::Valid, trace.elapsed());
                    }
                    trace.finish(200, "ok");
                    None
                }
                Ok(Ok(None))
                    if let Some(outcome) = observer.as_ref().and_then(Observer::outcome) =>
                {
                    if let Some(writer) = encoder {
                        let start = std::time::Instant::now();
                        let tail = writer.finish();
                        trace.diagnostics.add("compress", start.elapsed());
                        match tail {
                            Ok(data) => {
                                *trace.diagnostics.wire_output_bytes.get_or_insert(0) += data.len();
                                trace.finish(200, outcome);
                                return Some((Ok(Bytes::from(data)), None));
                            }
                            Err(e) => {
                                trace.diagnostics.failure = Some("compression_error");
                                trace.finish(200, "incomplete");
                                return Some((Err(e), None));
                            }
                        }
                    }
                    trace.finish(200, outcome);
                    None
                }
                failure => {
                    trace.diagnostics.failure = Some(match failure {
                        Err(_) => "body_timeout",
                        Ok(Err(e)) if e.is_timeout() => "body_timeout",
                        Ok(Err(_)) => "upstream_read",
                        _ => "missing_terminal",
                    });
                    if !artifact {
                        permits.2.report(Verdict::StreamIncomplete, trace.elapsed());
                    }
                    tokio::task::yield_now().await;
                    trace.finish(200, "incomplete");
                    Some((Err(io::Error::other("incomplete upstream stream")), None))
                }
            };
        }
    });
    let mut res = (
        [("content-type", mime), ("x-accel-buffering", "no")],
        Body::from_stream(stream),
    )
        .into_response();
    if let Some(c) = coding {
        c.mark(&mut res);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEXT: &str = r#"{"id":"a","object":"chat.completion.chunk","created":123,"model":"test","choices":[{"index":0,"delta":{"content":"ёж"},"finish_reason":null}]}"#;

    #[test]
    fn escaped_text_uses_one_pass_from_the_first_token() {
        let mut observer = Observer {
            check_model: Some("test".into()),
            ..Default::default()
        };
        let mut usage = Usage::default();
        for fragment in ["", r#"line\n\u00e9\""#, r#"\ud834\udd1e"#] {
            let frame = TEXT.replace("ёж", fragment);
            observer.event(frame.as_bytes(), &mut usage);
            assert_eq!(observer.token, !fragment.is_empty());
            assert!(!observer.failed());
            assert_eq!(observer.full_parse, 0);
        }
    }

    #[test]
    fn fast_chat_path_matches_full_observation_across_event_boundaries() {
        assert!(serde_json::from_str::<TextChunk>(TEXT).is_ok());
        let usage = r#"{"usage":{"prompt_tokens":12,"completion_tokens":3}}"#;
        let stream = format!(
            ": heartbeat\n\ndata: {TEXT}\n\ndata: {TEXT}\r\n\r\ndata: {TEXT}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
        );
        for size in 1..=stream.len() {
            let mut observer = Observer::default();
            let mut counts = Usage::default();
            for chunk in stream.as_bytes().chunks(size) {
                observer.observe(chunk, &mut counts);
            }
            assert!(observer.token && !observer.parse_failed && counts.complete);
            assert_eq!(observer.outcome(), Some("ok"));
            assert_eq!(observer.events, 4);
            assert_eq!(counts.completion_tokens, Some(3));
        }
        let mut observer = Observer::default();
        let mut counts = Usage::default();
        for event in stream.split_inclusive("\n\n") {
            observer.observe(event.as_bytes(), &mut counts);
        }
        assert_eq!(observer.events, 4);
        assert!(counts.complete);
    }

    #[test]
    fn wrong_model_on_fast_path_never_reaches_client() {
        let first = format!("data: {TEXT}\n\n");
        let bad = format!(
            "data: {}\r\n\r\ndata: [DONE]\n\n",
            TEXT.replace("test", "wrong")
        );
        for size in 1..=bad.len() {
            let mut observer = Observer {
                check_model: Some("test".into()),
                ..Default::default()
            };
            let mut usage = Usage::default();
            assert_eq!(
                observer.forward(Bytes::from(first.clone()), &mut usage),
                first
            );
            for chunk in bad.as_bytes().chunks(size) {
                assert!(
                    observer
                        .forward(Bytes::copy_from_slice(chunk), &mut usage)
                        .is_empty()
                );
                if observer.failed() {
                    break;
                }
            }
            assert!(observer.mismatch && observer.outcome().is_none());
        }
        let bom = format!("\u{feff}{bad}");
        assert_eq!(
            check_chat(bom.as_bytes(), "test", &mut Usage::default()),
            Err("model_mismatch")
        );
    }

    #[test]
    fn ordinary_deltas_cannot_hide_malformed_data_usage_or_errors() {
        let first = format!("data: {TEXT}\n\n");
        let mut cases = vec![
            TEXT.replace("ёж", r#"\uD800"#).into_bytes(),
            TEXT.replace("123", "1e9999").into_bytes(),
            TEXT.replace(
                r#""ёж""#,
                &format!("{}0{}", "[".repeat(150), "]".repeat(150)),
            )
            .into_bytes(),
        ];
        let mut invalid = TEXT.as_bytes().to_vec();
        invalid[TEXT.find("ёж").unwrap()] = 0xff;
        cases.push(invalid);
        for bad in cases {
            let mut obs = Observer::default();
            let mut usage = Usage::default();
            obs.observe(first.as_bytes(), &mut usage);
            obs.observe(&[b"data: ", bad.as_slice(), b"\n\n"].concat(), &mut usage);
            assert!(obs.parse_failed);
        }
        for extra in [
            r#""usage":{"prompt_tokens":2,"completion_tokens":3}"#,
            r#""error":{"message":"failed"}"#,
            r#""timings":{"predicted_ms":1}"#,
            r#""id":"duplicate""#,
        ] {
            let json = format!("{{{extra},{}", &TEXT[1..]);
            assert!(serde_json::from_str::<TextChunk>(&json).is_err());
            let mut obs = Observer::default();
            let mut usage = Usage::default();
            obs.observe(first.as_bytes(), &mut usage);
            obs.observe(format!("data: {json}\n\n").as_bytes(), &mut usage);
            assert_eq!(obs.error, extra.starts_with("\"error\""));
            assert_eq!(usage.complete, extra.starts_with("\"usage\""));
            assert!(!obs.parse_failed);
        }
    }

    #[test]
    fn splits_inside_utf8_and_crlf() {
        let data = ": comment\r\n\r\ndata: {\"delta\":\"ёж\"}\r\n\r\ndata: {\"usage\":\r\ndata: {\"prompt_tokens\":1,\"completion_tokens\":3}}\r\n\r\ndata: [DONE]\r\n\r\n";
        for size in 1..=data.len() {
            let mut observer = Observer::default();
            let mut usage = Usage::default();
            for chunk in data.as_bytes().chunks(size) {
                observer.observe(chunk, &mut usage);
            }
            assert!(observer.done && !observer.error && usage.complete);
            assert_eq!(usage.completion_tokens, Some(3));
        }
    }
    #[test]
    fn observer_failures_never_invent_counts() {
        let mut observer = Observer::default();
        let mut usage = Usage::default();
        observer.observe(b"data: invalid\n\n", &mut usage);
        observer.observe(&vec![b'a'; MAX_OBSERVED * 2], &mut usage);
        assert!(observer.pending.len() <= MAX_OBSERVED);
        observer.observe(
            b"\n\ndata: {\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n\n",
            &mut usage,
        );
        assert!(!observer.done && !usage.complete && usage.prompt_tokens.is_none());
        observer.observe(b"data: [DONE]\n\n", &mut usage);
        assert!(observer.outcome().is_none());
    }

    #[test]
    fn client_closing_after_done_retains_usage_and_first_delta() {
        let route = serde_json::from_value(serde_json::json!({
            "operation":"llm.chat","profile":"openai.chat.v1","method":"POST",
            "path":"/v1/chat/completions","request":"json","response":"json-or-sse"
        }))
        .unwrap();
        let recent = zato::usage::Recent::default();
        for done in [false, true] {
            let mut trace = Trace::start(uuid::Uuid::new_v4(), 1, recent.clone(), &route);
            trace.status = Some(200);
            trace.start_sse();
            let mut obs = Observer::default();
            let mut chunk = |data: &str| {
                trace.record(data.len());
                obs.observe(data.as_bytes(), &mut trace.usage);
                trace.stream_progress(obs.token, obs.outcome(), Some(obs.events));
                obs.token
            };
            assert!(!chunk(
                ": ping\n\ndata: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n"
            ));
            if done {
                assert!(chunk(
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"first\"}}]}\n\n"
                ));
                chunk(
                    "data: {\"timings\":{\"prompt_n\":0,\"cache_n\":5,\"predicted_n\":2,\"component_cache\":{\"selected_tokens\":5}}}\n\n",
                );
                chunk(
                    "data: {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2,\"cached_tokens\":5}}\n\n",
                );
                chunk("data: [DONE]\n\n");
            }
            // The body is dropped immediately, before a final poll sees EOF.
            drop(trace);
            let row = &recent.snapshot()[0];
            assert_eq!(row["outcome"], if done { "ok" } else { "incomplete" });
            assert_eq!(row["ttft_ms"].is_number(), done);
            assert_eq!(row["gateway_ttft_ms"].is_number(), done);
            assert_eq!(row["sse_events"], if done { 4 } else { 1 });
            assert!(row["gateway_stream_ms"].is_number());
            assert_eq!(row["usage"]["complete"], done);
            if done {
                assert_eq!(row["usage"]["input_cache_read"], 5);
                assert_eq!(row["usage_source"], "provider");
            }
        }
    }

    #[test]
    fn responses_terminal_without_done_keeps_usage() {
        let mut obs = Observer {
            response_model: Some("test".into()),
            ..Default::default()
        };
        let mut usage = Usage::default();
        obs.observe(b"data: {\"type\":\"response.created\"}\n\n", &mut usage);
        assert!(!obs.token && obs.outcome().is_none());
        obs.observe(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
            &mut usage,
        );
        assert!(obs.token && obs.outcome().is_none());
        let terminal = serde_json::json!({"type":"response.completed", "response":{
            "object":"response", "model":"test", "id":"a", "status":"completed",
            "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":7,"output_tokens":3,
                "input_tokens_details":{"cached_tokens":2,"cache_write_tokens":5}},
            "timings":{"predicted_ms":31.5,"component_cache":{"selected_tokens":2}}
        }});
        let data = format!("data: {terminal}\n\n");
        obs.observe(data.as_bytes(), &mut usage);
        assert_eq!(obs.outcome(), Some("ok"));
        assert!(usage.complete && !obs.done);
        assert_eq!(usage.input_cache_read, Some(2));
        assert_eq!(usage.input_cache_write, Some(5));
        assert_eq!(usage.gufo["decode_ms"], 31.5);
        obs.observe(data.as_bytes(), &mut usage);
        assert!(obs.outcome().is_none());
    }
}
