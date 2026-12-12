//! Numeric, node-wide Gufo telemetry. Never fetch /slots or retain text or labels.
use crate::transport::Upstream;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use zato::registry::Provider;

pub fn enabled(app: &str, provider: Option<&Provider>) -> bool {
    app == "gufo"
        && provider.is_some_and(|p| p.data_policy == "private" && p.processing_chain_private)
}

pub struct Sample {
    at: Instant,
    values: Value,
}

impl Sample {
    pub fn view(&self) -> Option<Value> {
        let age = self.at.elapsed();
        if age > Duration::from_secs(15) {
            return None;
        }
        let mut values = self.values.clone();
        values["age_secs"] = json!(age.as_secs());
        Some(values)
    }
}

async fn get(upstream: &Upstream, path: &str, limit: usize) -> Option<Vec<u8>> {
    let mut response = upstream
        .request(reqwest::Method::GET, path)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    if response.status() != 200 {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

pub async fn collect(upstream: &Upstream) -> Option<Sample> {
    let (metrics, props) = tokio::join!(
        get(upstream, "/metrics", 65536),
        get(upstream, "/props", 16384)
    );
    parse(std::str::from_utf8(&metrics?).ok()?, props.as_deref())
}

#[derive(Deserialize)]
struct Props {
    total_slots: u32,
    default_generation_settings: Generation,
}

#[derive(Deserialize)]
struct Generation {
    n_ctx: u32,
}

// Gufo 0.40 exposes each selected series once without labels. Reject ambiguous
// samples instead of mixing them with per-model or per-client breakdowns.
fn scalar<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut matches = text.lines().filter_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then_some(value.trim())
    });
    let value = matches.next()?;
    matches.next().is_none().then_some(value)
}

const MAX_SAFE: u64 = (1 << 53) - 1;

fn parse(text: &str, props: Option<&[u8]>) -> Option<Sample> {
    let count = |key: &str| {
        scalar(text, key)?
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= MAX_SAFE)
    };
    let gauge = |key: &str| {
        scalar(text, key)?
            .parse::<f64>()
            .ok()
            .filter(|n| (0.0..=MAX_SAFE as f64).contains(n))
    };
    let mut values = json!({});
    for (key, name) in [
        ("llamacpp:requests_processing", "busy"),
        ("llamacpp:requests_deferred", "queued"),
        ("llamacpp:prompt_tokens_total", "prompt_tokens"),
        ("llamacpp:tokens_predicted_total", "generated_tokens"),
        ("llamacpp:n_tokens_max", "max_tokens_seen"),
        (
            "llamacpp:spec_decode_num_draft_tokens_total",
            "draft_tokens",
        ),
        (
            "llamacpp:spec_decode_num_accepted_tokens_total",
            "accepted_tokens",
        ),
        ("gufo_prefix_cache_queries_total", "cache_queries"),
        ("gufo_prefix_cache_hits_total", "cache_hits"),
        ("gufo_e2e_request_latency_seconds_count", "requests"),
        ("gufo_request_preemptions_total", "preemptions"),
        ("gufo_device_lost_total", "device_lost"),
    ] {
        if let Some(n) = count(key) {
            values[name] = json!(n);
        }
    }
    for (key, name) in [
        ("llamacpp:prompt_tokens_seconds", "prompt_tps"),
        ("llamacpp:predicted_tokens_seconds", "decode_tps"),
    ] {
        if let Some(n) = gauge(key) {
            values[name] = json!(n);
        }
    }
    // This ratio covers active contexts only, not the retained prefix cache.
    if let Some(ratio) = gauge("llamacpp:kv_cache_usage_ratio").filter(|n| *n <= 1.0) {
        values["kv_ratio"] = json!(ratio);
    }
    for (metric, name) in [
        ("request_queue", "queue_ms"),
        ("time_to_first_token", "ttft_ms"),
        ("e2e_request_latency", "latency_ms"),
        ("request_prefill_time", "prefill_ms"),
        ("request_decode_time", "decode_ms"),
        ("inter_token_latency", "inter_token_ms"),
    ] {
        // Each histogram has a different observation count, including zero.
        if let Some(total) = gauge(&format!("gufo_{metric}_seconds_sum"))
            && let Some(n) = count(&format!("gufo_{metric}_seconds_count")).filter(|n| *n > 0)
        {
            values[name] = json!(total * 1000.0 / n as f64);
        }
    }
    if values.as_object()?.is_empty() {
        return None;
    }
    if let Some(props) = props.and_then(|raw| serde_json::from_slice::<Props>(raw).ok())
        && props.total_slots > 0
        && props.default_generation_settings.n_ctx > 0
    {
        values["lanes"] = json!(props.total_slots);
        values["context_tokens"] = json!(props.default_generation_settings.n_ctx);
    }
    Some(Sample {
        at: Instant::now(),
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_gufo() {
        let mut provider = Provider {
            id: "local".into(),
            data_policy: "private".into(),
            processing_chain_private: true,
        };
        assert!(enabled("gufo", Some(&provider)));
        assert!(!enabled("other", Some(&provider)));
        provider.processing_chain_private = false;
        assert!(!enabled("gufo", Some(&provider)));
        provider.data_policy = "external".into();
        assert!(!enabled("gufo", Some(&provider)));
    }

    #[test]
    fn node_metrics_and_expiry() {
        let props = br#"{"total_slots":3,"default_generation_settings":{"n_ctx":262144},
                         "template":"hidden","model_path":"hidden"}"#;
        let metrics = r#"
llamacpp:requests_processing 2
llamacpp:requests_deferred 1
llamacpp:kv_cache_usage_ratio 0.25
llamacpp:predicted_tokens_seconds 50.5
gufo_prefix_cache_queries_total 1000
gufo_prefix_cache_hits_total 910
gufo_request_queue_seconds_sum 2
gufo_request_queue_seconds_count 10
gufo_time_to_first_token_seconds_sum 4
gufo_time_to_first_token_seconds_count 8
gufo_e2e_request_latency_seconds_count 7
gufo_e2e_request_latency_seconds_sum 14
gufo_device_lost_total{label="hidden"} 1
arbitrary 4
"#;
        let mut sample = parse(metrics, Some(props)).unwrap();
        assert_eq!(
            sample.values,
            json!({
                "lanes":3,"context_tokens":262144,"busy":2,"queued":1,"kv_ratio":0.25,
                "decode_tps":50.5,"cache_queries":1000,"cache_hits":910,
                "queue_ms":200.0,"ttft_ms":500.0,"latency_ms":2000.0,"requests":7
            })
        );
        assert_eq!(sample.view().unwrap()["age_secs"], 0);
        sample.at -= Duration::from_secs(16);
        assert!(sample.view().is_none());
    }

    #[test]
    fn malformed_series_are_missing_not_zero() {
        let bad = r#"
llamacpp:requests_processing -1
llamacpp:requests_deferred 0
llamacpp:requests_deferred 1
llamacpp:kv_cache_usage_ratio 2
llamacpp:predicted_tokens_seconds NaN
llamacpp:prompt_tokens_seconds inf
gufo_prefix_cache_queries_total 9007199254740992
gufo_time_to_first_token_seconds_sum 1
gufo_time_to_first_token_seconds_count 0
"#;
        assert!(parse(bad, None).is_none());
        let text = format!("{bad}llamacpp:tokens_predicted_total 0\n");
        let sample = parse(&text, Some(b"not-json")).unwrap();
        assert_eq!(sample.values, json!({"generated_tokens":0}));
    }
}
