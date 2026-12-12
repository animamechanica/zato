//! The downstream body owns the response, admission permits and trace.
//! Dropping it closes the upstream read without claiming remote cancellation.
use crate::server::Permit;
use axum::{
    body::Body,
    response::{IntoResponse, Response},
};
use futures_util::stream::unfold;
use serde_json::Value;
use std::io;
use tokio::sync::OwnedSemaphorePermit;
use zato::usage::{Trace, Usage};

const MAX_OBSERVED: usize = 64 * 1024;

#[derive(Default)]
struct Observer {
    line: Vec<u8>,
    data: Vec<u8>,
    oversized: bool,
    parse_failed: bool,
    done: bool,
    error: bool,
}

impl Observer {
    fn observe(&mut self, chunk: &[u8], usage: &mut Usage) {
        for &b in chunk {
            if b == b'\n' {
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
                if self.line.is_empty() && !self.oversized {
                    self.event(usage);
                    self.data.clear();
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
        if self.parse_failed {
            *usage = Usage::default();
        }
    }

    fn event(&mut self, usage: &mut Usage) {
        let event = self.data.trim_ascii();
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
        match serde_json::from_slice::<Value>(event) {
            Ok(v) if v.get("error").is_some() => self.error = true,
            Ok(v) if !v["usage"].is_null() => *usage = Usage::from_chat(&v["usage"]),
            Ok(_) => (),
            Err(_) => self.parse_failed = true,
        }
    }
}

pub fn relay(
    upstream: reqwest::Response,
    mut trace: Trace,
    permits: (OwnedSemaphorePermit, Permit, Permit),
) -> Response {
    trace.status = Some(200);
    let initial = Some((upstream, trace, permits, Observer::default()));
    let stream = unfold(initial, |state| async move {
        let (mut upstream, mut trace, permits, mut observer) = state?;
        match upstream.chunk().await {
            Ok(Some(chunk)) => {
                trace.record(chunk.len());
                observer.observe(&chunk, &mut trace.usage);
                Some((Ok(chunk), Some((upstream, trace, permits, observer))))
            }
            Ok(None) if observer.done && !observer.error => {
                trace.finish(200, "ok");
                None
            }
            _ => {
                trace.finish(200, "incomplete");
                Some((Err(io::Error::other("incomplete upstream stream")), None))
            }
        }
    });
    (
        [
            ("content-type", "text/event-stream"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
