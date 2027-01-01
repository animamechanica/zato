//! An explicit allowlist, independent of any extra fields in stderr traces.
//! The hot path writes one compact JSON string. Only readers and background
//! aggregation need a materialized value, shared between all consumers.
use super::{Context, Trace, Usage};
use crate::history::History;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

#[derive(Serialize)]
pub(super) struct RecentRecord<'a> {
    id: &'a str,
    trace_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_requested: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cancel_confirmed: Option<Option<bool>>,
    pub at: i64,
    operation: &'a str,
    model: Option<&'a str>,
    resolved: Option<&'a str>,
    model_revision: Option<&'a str>,
    generations: Option<usize>,
    node: Option<&'a str>,
    code: Option<u16>,
    outcome: &'a str,
    pub ms: u128,
    #[serde(flatten)]
    diagnostics: &'a super::Diagnostics,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_status: Option<u16>,
    tenant: Option<&'a str>,
    key_id: Option<&'a str>,
    app: Option<&'a str>,
    headers_ms: Option<u128>,
    ttfb_ms: Option<u128>,
    ttft_ms: Option<u128>,
    pub gateway_ms: f64,
    pub upstream_ms: Option<f64>,
    gateway_ttft_ms: Option<f64>,
    pub gateway_stream_ms: Option<f64>,
    pub sse_events: Option<u64>,
    provider: Option<&'a str>,
    pub usage_source: &'static str,
    input_bytes: Option<usize>,
    output_bytes: usize,
    output_limit: Option<u64>,
    pub output_limit_exceeded: Option<bool>,
    attempts: usize,
    usage: &'a Usage,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost: Option<crate::pricing::Estimate>,
    context_chars: Option<&'a Context>,
    revision: i64,
    task_id: Option<&'a str>,
    check_mode: Option<String>,
}

impl<'a> RecentRecord<'a> {
    pub fn new(t: &'a Trace, end: Instant, outcome: &'a str) -> Self {
        let m = &t.meta;
        let gateway = t.gateway_time(end).as_micros();
        let stream = t
            .sse_start_us
            .zip(t.sse_events)
            .filter(|(_, count)| *count > 0);
        let limit = m
            .output_limit
            .zip(t.usage.completion_tokens)
            .filter(|_| !t.usage.from_timings);
        Self {
            id: &m.request_id,
            trace_id: t.trace_id(),
            cancel_requested: m.cancel_requested,
            cancel_confirmed: m.cancel_confirmed,
            at: crate::history::now(),
            operation: &m.operation,
            model: m.requested_model.as_deref(),
            resolved: m.model.as_deref(),
            model_revision: m.model_revision.as_deref(),
            generations: m.generations,
            node: m.deployment.as_deref(),
            code: t.status,
            outcome,
            diagnostics: &t.diagnostics,
            upstream_status: m.upstream_status,
            ms: end
                .duration_since(t.attempt.unwrap_or(t.started))
                .as_millis(),
            tenant: m.tenant_id.as_deref(),
            key_id: m.key_id.as_deref(),
            app: m.app.as_deref(),
            headers_ms: m.headers_ms,
            ttfb_ms: m.ttfb_ms,
            ttft_ms: m.ttft_ms,
            gateway_ms: gateway as f64 / 1000.,
            upstream_ms: (t.attempts > 0)
                .then(|| t.upstream_wait.elapsed().as_micros() as f64 / 1000.),
            gateway_ttft_ms: m.gateway_ttft_ms,
            gateway_stream_ms: stream
                .map(|(start, _)| gateway.saturating_sub(start) as f64 / 1000.),
            sse_events: stream.map(|(_, count)| count),
            provider: m.provider.as_deref(),
            usage_source: t.usage.source(),
            input_bytes: m.input_bytes,
            output_bytes: t.bytes,
            output_limit: m.output_limit,
            output_limit_exceeded: limit.map(|(cap, actual)| actual > cap),
            attempts: t.attempts,
            usage: &t.usage,
            cost: t
                .quote
                .as_deref()
                .unwrap_or(&crate::pricing::Quote::EMPTY)
                .estimate(&t.usage, outcome),
            context_chars: m.context_chars.as_ref(),
            revision: m.config_revision,
            task_id: m.task_id.as_deref(),
            check_mode: m.check_mode.clone(),
        }
    }
}

pub(crate) struct Encoded {
    pub at: i64,
    pub body: String,
    decoded: OnceLock<Value>,
}

impl Encoded {
    pub fn value(&self) -> &Value {
        self.decoded
            .get_or_init(|| serde_json::from_str(&self.body).expect("internal request JSON"))
    }

    pub fn restored(row: Value) -> Arc<Self> {
        Arc::new(Self {
            at: row["at"].as_i64().unwrap_or_default(),
            body: row.to_string(),
            decoded: OnceLock::from(row),
        })
    }
}

#[derive(Clone, Default)]
pub struct Recent {
    pub(super) active: Arc<Mutex<std::collections::HashMap<uuid::Uuid, super::active::Active>>>,
    rows: Arc<Mutex<VecDeque<Arc<Encoded>>>>,
    pub history: Option<History>,
}

impl Recent {
    pub fn snapshot(&self) -> Vec<Value> {
        let cutoff = crate::history::now().saturating_sub(86_400_000);
        let snapshot = {
            let mut rows = self.rows.lock().unwrap();
            rows.retain(|row| row.at >= cutoff);
            rows.clone()
        };
        snapshot.iter().map(|row| row.value().clone()).collect()
    }
    pub fn with_history(history: History) -> Self {
        let rows = history
            .restore()
            .unwrap_or_default()
            .into_iter()
            .map(Encoded::restored)
            .collect();
        Self {
            rows: Arc::new(Mutex::new(rows)),
            history: Some(history),
            active: Default::default(),
        }
    }

    /// Merge requests completed by a draining worker, retaining pending writes.
    pub fn catch_up(&self) {
        if let Some(history) = &self.history
            && let Ok(saved) = history.restore()
        {
            let mut rows = self.rows.lock().unwrap();
            for row in saved {
                if !rows.iter().any(|r| r.value()["id"] == row["id"]) {
                    rows.push_back(Encoded::restored(row));
                }
            }
            rows.make_contiguous()
                .sort_by_key(|r| std::cmp::Reverse(r.at));
            rows.truncate(50);
        }
    }

    pub(super) fn record(&self, record: &RecentRecord<'_>) {
        let row = Arc::new(Encoded {
            at: record.at,
            body: serde_json::to_string(record).expect("request summary"),
            decoded: OnceLock::new(),
        });
        if let Some(history) = &self.history {
            history.enqueue(&row);
        }
        let mut rows = self.rows.lock().unwrap();
        if rows.len() == 50 {
            rows.pop_back();
        }
        rows.push_front(row);
    }
}
