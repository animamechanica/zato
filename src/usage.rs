//! Lossy operational events. Never persist bodies or use these for billing.
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Write,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

static DROPPED: AtomicU64 = AtomicU64::new(0);
static LOG: LazyLock<SyncSender<Value>> = LazyLock::new(|| {
    let (writer, reader) = sync_channel(4096);
    std::thread::spawn(move || {
        for event in reader {
            if writeln!(std::io::stderr(), "{event}").is_err() {
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    writer
});

#[derive(Default, Serialize, Debug)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub input_uncached: Option<u64>,
    pub input_cache_read: Option<u64>,
    pub output_reasoning: Option<u64>,
    pub output_text: Option<u64>,
    pub complete: bool,
}

impl Usage {
    pub fn from_chat(raw: &Value) -> Self {
        Self::generated(
            raw,
            "prompt_tokens",
            "completion_tokens",
            "prompt_tokens_details",
            "completion_tokens_details",
        )
    }

    pub fn from_responses(raw: &Value) -> Self {
        Self::generated(
            raw,
            "input_tokens",
            "output_tokens",
            "input_tokens_details",
            "output_tokens_details",
        )
    }

    pub fn from_embeddings(raw: &Value) -> Self {
        let prompt_tokens = raw["prompt_tokens"].as_u64();
        Self {
            prompt_tokens,
            complete: prompt_tokens.is_some()
                && raw
                    .get("total_tokens")
                    .is_none_or(|v| v.as_u64() == prompt_tokens),
            ..Default::default()
        }
    }

    fn generated(
        raw: &Value,
        prompt: &str,
        completion: &str,
        input_details: &str,
        output_details: &str,
    ) -> Self {
        let input = raw[prompt].as_u64();
        let output = raw[completion].as_u64();
        let cached = raw[input_details].get("cached_tokens");
        let reasoning = raw[output_details].get("reasoning_tokens");
        let split = |count: Option<u64>, detail: Option<&Value>| {
            let part = detail.and_then(Value::as_u64);
            let remaining = count.zip(part).and_then(|(total, n)| total.checked_sub(n));
            (remaining, part)
        };
        let (input_uncached, input_cache_read) = split(input, cached);
        let (output_text, output_reasoning) = split(output, reasoning);
        let sum = input.zip(output).and_then(|(i, o)| i.checked_add(o));
        let complete = sum.is_some()
            && raw.get("total_tokens").is_none_or(|v| v.as_u64() == sum)
            && (cached.is_none() || input_uncached.is_some())
            && (reasoning.is_none() || output_text.is_some());
        Self {
            prompt_tokens: input,
            completion_tokens: output,
            input_uncached,
            input_cache_read,
            output_reasoning,
            output_text,
            complete,
        }
    }
}

/// Bounded, process-local summary for the operator. No payloads or credentials.
#[derive(Clone, Default)]
pub struct Recent(Arc<Mutex<VecDeque<Value>>>);

impl Recent {
    pub fn snapshot(&self) -> Vec<Value> {
        self.0.lock().unwrap().iter().cloned().collect()
    }

    fn record(&self, event: &Value) {
        let row = json!({
            "id":event["request_id"], "at":event["timestamp_ms"],
            "operation":event["operation"], "model":event["requested_model"], "resolved":event["model"],
            "node":event["deployment"], "code":event["http_status"],
            "outcome":event["outcome"], "ms":event["duration_ms"],
            "attempts":event["attempts"], "usage":event["usage"],
            "revision":event["config_revision"]
        });
        let mut rows = self.0.lock().unwrap();
        if rows.len() == 50 {
            rows.pop_back();
        }
        rows.push_front(row);
    }
}

pub struct Trace {
    recent: Recent,
    pub id: Uuid,
    started: Instant,
    meta: Value,
    attempt: Option<Instant>,
    attempts: usize,
    finished: bool,
    pub status: Option<u16>,
    pub bytes: usize,
    pub usage: Usage,
}

impl Trace {
    pub fn start(
        id: Uuid,
        revision: i64,
        recent: Recent,
        route: &crate::registry::Binding,
    ) -> Self {
        let trace = Self {
            recent,
            id,
            started: Instant::now(),
            attempt: None,
            attempts: 0,
            finished: false,
            status: None,
            bytes: 0,
            usage: Usage::default(),
            meta: json!({
              "service":"zato","operation":route.operation,"profile":route.profile,
              "route":route.path,"request_id":id.to_string(),"config_revision":revision
            }),
        };
        trace.emit("request_started", "started");
        trace
    }
    pub fn identify(&mut self, tenant: &str, key: &str) {
        self.meta["tenant_id"] = json!(tenant);
        self.meta["key_id"] = json!(key);
    }
    pub fn elapsed(&self) -> std::time::Duration {
        self.started.elapsed()
    }
    pub fn attempt(
        &mut self,
        requested: &str,
        model: &str,
        provider: &str,
        deployment: &str,
        input: usize,
    ) {
        self.attempt = Some(Instant::now());
        self.attempts += 1;
        self.meta["requested_model"] = json!(requested);
        self.meta["model"] = json!(model);
        self.meta["provider"] = json!(provider);
        self.meta["deployment"] = json!(deployment);
        self.meta["input_bytes"] = json!(input);
    }
    pub fn headers(&mut self, status: u16) {
        self.meta["upstream_status"] = json!(status);
        self.meta["headers_ms"] = json!(self.started.elapsed().as_millis());
    }
    pub fn record(&mut self, n: usize) {
        if self.bytes == 0 && n > 0 {
            self.meta["ttfb_ms"] = json!(self.started.elapsed().as_millis());
        }
        self.bytes += n;
    }
    pub fn websocket_end(&mut self, input: usize, code: u16, outcome: &str) {
        self.meta["input_bytes"] = json!(input);
        self.meta["close_code"] = json!(code);
        self.finish(101, outcome)
    }
    pub fn retry(&mut self) {
        self.emit("attempt_finished", "connect_failed");
        self.attempt = None;
    }
    pub fn finish(&mut self, status: u16, outcome: &str) {
        self.status = Some(status);
        self.end(outcome);
    }
    fn end(&mut self, outcome: &str) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.attempt.is_some() {
            self.emit("attempt_finished", outcome);
            self.attempt = None;
        }
        self.emit("request_finished", outcome);
    }
    fn emit(&self, event: &str, outcome: &str) {
        let mut v = self.meta.clone();
        v["event"] = json!(event);
        v["timestamp_ms"] = json!(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        v["outcome"] = json!(outcome);
        v["duration_ms"] = json!(self.attempt.unwrap_or(self.started).elapsed().as_millis());
        v["attempts"] = json!(self.attempts);
        if self.attempt.is_some() {
            v["attempt_id"] = json!(self.attempts);
        }
        v["http_status"] = json!(self.status);
        v["output_bytes"] = json!(self.bytes);
        v["usage"] = json!(self.usage);
        v["usage_complete"] = json!(self.usage.complete);
        v["usage_source"] = json!(if self.usage.prompt_tokens.is_some()
            || self.usage.completion_tokens.is_some()
        {
            "provider"
        } else {
            "unknown"
        });
        v["dropped_events"] = json!(DROPPED.load(Ordering::Relaxed));
        if event == "request_finished" {
            self.recent.record(&v);
        }
        if LOG.try_send(v).is_err() {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        if !self.finished {
            self.meta["cancel_requested"] = json!(self.attempt.is_some());
            self.meta["cancel_confirmed"] = Value::Null;
            self.end(if self.status.is_some() {
                "incomplete"
            } else {
                "disconnected"
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operator_history_is_bounded_and_excludes_key_metadata() {
        let recent = Recent::default();
        for i in 1..=51 {
            recent.record(&json!({"request_id": i,"key_id":"hidden","payload":"hidden"}));
        }
        let rows = recent.snapshot();
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0]["id"], 51);
        assert_eq!(rows[49]["id"], 2);
        assert!(!json!(rows).to_string().contains("hidden"));
    }

    #[test]
    fn missing_not_free() {
        let missing = Usage::from_chat(&Value::Null);
        assert!(missing.prompt_tokens.is_none() && !missing.complete);
        let partial = Usage::from_chat(&json!({"prompt_tokens":0}));
        assert_eq!(partial.prompt_tokens, Some(0));
        assert!(partial.completion_tokens.is_none() && !partial.complete);
        let plain = Usage::from_chat(&json!({"prompt_tokens":0,"completion_tokens":0}));
        assert!(plain.complete && plain.input_cache_read.is_none());
    }
    #[test]
    fn subset_counters_are_not_additive() {
        let usage = Usage::from_chat(
            &json!({"prompt_tokens":1250,"completion_tokens":600,"total_tokens":1850,
            "prompt_tokens_details":{"cached_tokens":250},"completion_tokens_details":{"reasoning_tokens":100}}),
        );
        assert!(usage.complete);
        assert_eq!(usage.input_uncached, Some(1000));
        assert_eq!(usage.output_text, Some(500));
        assert_eq!(usage.prompt_tokens, Some(1250));
    }
    #[test]
    fn impossible_counts_are_incomplete() {
        for raw in [
            json!({"prompt_tokens":1,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":3}}),
            json!({"prompt_tokens":1,"completion_tokens":2,"total_tokens":4}),
            json!({"prompt_tokens":u64::MAX,"completion_tokens":1}),
            json!({"prompt_tokens":1,"completion_tokens":-1}),
        ] {
            assert!(!Usage::from_chat(&raw).complete);
        }
    }
}
