//! The downstream body owns the response, admission permits and trace.
//! Dropping it closes the upstream read without claiming remote cancellation.
use crate::server::Permit;
use axum::{
    body::Body,
    response::{IntoResponse, Response},
};
use futures_util::stream::unfold;
use serde::Deserialize;
use serde_json::Value;
use std::io;
use zato::usage::{Trace, Usage};

pub enum Kind {
    Audio(&'static str),
    Artifact(&'static str),
    Chat,
    Responses(String),
}

pub const MAX_ARTIFACT: usize = 256 * 1024 * 1024;
const MAX_OBSERVED: usize = 64 * 1024;

// Only skip building a Value for a fully validated, ordinary text delta
// after TTFT is known. Unknown fields (including errors, timings and tools),
// non-null usage and escaped strings fall back to the full parser. Serde's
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
    #[serde(borrow)]
    choices: [TextChoice<'a>; 1],
    #[serde(default)]
    usage: (),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TextChoice<'a> {
    index: u64,
    #[serde(borrow)]
    delta: TextDelta<'a>,
    #[serde(default)]
    logprobs: (),
    finish_reason: (),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct TextDelta<'a> {
    content: Option<&'a str>,
    reasoning_content: Option<&'a str>,
    reasoning: Option<&'a str>,
}

#[derive(Default)]
struct Observer {
    check_model: Option<String>,
    mismatch: bool,
    response_model: Option<String>,
    terminal: Option<crate::text::Terminal>,
    line: Vec<u8>,
    data: Vec<u8>,
    oversized: bool,
    parse_failed: bool,
    done: bool,
    error: bool,
    token: bool,
    events: u64,
}

impl Observer {
    fn outcome(&self) -> Option<&'static str> {
        if self.error {
            None
        } else if self.response_model.is_some() {
            self.terminal
                .filter(|_| !self.parse_failed)
                .map(|t| t.outcome())
        } else {
            self.done.then_some("ok")
        }
    }

    fn observe(&mut self, chunk: &[u8], usage: &mut Usage) {
        // Most HTTP reads contain exactly one complete data line. Borrow it
        // directly, but never bypass an unfinished line or a multi-line event.
        if self.line.is_empty()
            && self.data.is_empty()
            && !self.oversized
            && chunk.len() < MAX_OBSERVED
            && let Some(data) = chunk.strip_prefix(b"data:")
            && let Some(event) = data
                .strip_suffix(b"\n\n")
                .or_else(|| data.strip_suffix(b"\r\n\r\n"))
            && !event.contains(&b'\n')
        {
            self.event(event.trim_ascii(), usage);
        } else {
            self.consume_lines(chunk, usage);
        }
        if self.parse_failed {
            *usage = Usage::default();
        }
    }

    fn consume_lines(&mut self, chunk: &[u8], usage: &mut Usage) {
        for &b in chunk {
            if b == b'\n' {
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
                if self.line.is_empty() && !self.oversized {
                    let mut data = std::mem::take(&mut self.data);
                    self.event(data.trim_ascii(), usage);
                    data.clear();
                    self.data = data;
                } else if let Some(data) = self.line.strip_prefix(b"data:") {
                    let data = data.strip_prefix(b" ").unwrap_or(data);
                    if !self.oversized && self.data.len() + data.len() < MAX_OBSERVED {
                        self.data.extend_from_slice(data);
                        self.data.push(b'\n');
                    } else {
                        self.parse_failed = true;
                        self.data.clear();
                    }
                }
                self.line.clear();
                self.oversized = false;
            } else if self.line.len() < MAX_OBSERVED {
                self.line.push(b);
            } else {
                self.parse_failed = true;
                self.oversized = true;
            }
        }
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
            self.done = true;
            return;
        }
        if self.terminal.is_some() {
            self.error = true;
            return;
        }
        self.events += 1;
        if self.token
            && self.check_model.is_none()
            && self.response_model.is_none()
            && serde_json::from_slice::<TextChunk>(event).is_ok()
        {
            return;
        }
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
                if let Some(expected) = &self.check_model
                    && v["model"] != *expected
                {
                    self.mismatch = true;
                }
                if !self.token
                    && let Some(choices) = v["choices"].as_array()
                {
                    self.token = choices.iter().any(|choice| {
                        let d = &choice["delta"];
                        text(&d["content"])
                            || text(&d["audio"]["data"])
                            || text(&d["audio"]["transcript"])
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
) -> Response {
    trace.status = Some(200);
    let artifact = matches!(kind, Kind::Artifact(_));
    let (mime, observer) = match kind {
        Kind::Audio(mime) | Kind::Artifact(mime) => (mime, None),
        Kind::Chat => ("text/event-stream", Some(Observer::default())),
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
    let stop = permits.1.watch(trace.id);
    let initial = Some((upstream, trace, permits, observer, stop));
    let stream = unfold(initial, move |state| async move {
        let (mut upstream, mut trace, permits, mut observer, mut stop) = state?;
        let next = tokio::time::timeout(std::time::Duration::from_secs(120), upstream.chunk());
        let result = tokio::select! {
            biased;
            _=stop.2.changed()=>{ trace.finish(200,"operator_stopped");return Some((Err(io::Error::other("stream stopped")),None)) },
            r=trace.upstream(next)=>r
        };
        match result {
            Ok(Ok(Some(chunk))) => {
                if artifact && trace.bytes + chunk.len() > MAX_ARTIFACT {
                    trace.finish(200, "incomplete");
                    return Some((Err(io::Error::other("artifact too large")), None));
                }
                trace.record(chunk.len());
                if let Some(obs) = &mut observer {
                    obs.observe(&chunk, &mut trace.usage);
                    trace.stream_progress(
                        obs.token,
                        obs.outcome(),
                        (!obs.parse_failed).then_some(obs.events),
                    );
                }
                trace.hand_off();
                Some((Ok(chunk), Some((upstream, trace, permits, observer, stop))))
            }
            Ok(Ok(None)) if observer.is_none() && trace.bytes > 0 => {
                trace.finish(200, "ok");
                None
            }
            Ok(Ok(None)) if let Some(outcome) = observer.as_ref().and_then(Observer::outcome) => {
                trace.finish(200, outcome);
                None
            }
            _ => {
                trace.finish(200, "incomplete");
                Some((Err(io::Error::other("incomplete upstream stream")), None))
            }
        }
    });
    (
        [("content-type", mime), ("x-accel-buffering", "no")],
        Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEXT: &str = r#"{"id":"a","object":"chat.completion.chunk","created":123,"model":"test","choices":[{"index":0,"delta":{"content":"ёж"},"finish_reason":null}]}"#;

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
        assert!(observer.line.len() <= MAX_OBSERVED);
        observer.observe(
            b"\n\ndata: {\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n\n",
            &mut usage,
        );
        assert!(!observer.done && !usage.complete && usage.prompt_tokens.is_none());
        observer.observe(b"data: [DONE]\n\n", &mut usage);
        assert!(observer.done);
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
