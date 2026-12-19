//! Optional presentation fields for the llama.cpp and Gufo metric families.
//! Discovery and collection are independent of this adapter.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Props {
    total_slots: u32,
    default_generation_settings: Generation,
}

#[derive(Deserialize)]
struct Generation {
    n_ctx: u32,
}

// Consume only recognized metrics. Other series remain available to the
// generic renderer and the same counter is never displayed twice.
type Scalars<'a> = BTreeMap<&'a str, Option<f64>>;

fn gauge(series: &mut Scalars<'_>, key: &str) -> Option<f64> {
    series.remove(key)?.filter(|n| *n >= 0.0)
}

fn count(series: &mut Scalars<'_>, key: &str) -> Option<u64> {
    gauge(series, key)
        .filter(|n| n.fract() == 0.0)
        .map(|n| n as u64)
}

pub fn normalize(series: &mut Scalars<'_>, props: Option<&[u8]>) -> Option<Value> {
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
        ("gufo_request_preemptions_total", "preemptions"),
        ("gufo_device_lost_total", "device_lost"),
    ] {
        if let Some(n) = count(series, key) {
            values[name] = json!(n);
        }
    }
    for (key, name) in [
        ("llamacpp:prompt_tokens_seconds", "prompt_tps"),
        ("llamacpp:predicted_tokens_seconds", "decode_tps"),
    ] {
        if let Some(n) = gauge(series, key) {
            values[name] = json!(n);
        }
    }
    // This ratio covers active contexts only, not the retained prefix cache.
    if let Some(ratio) = gauge(series, "llamacpp:kv_cache_usage_ratio").filter(|n| *n <= 1.0) {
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
        let n = count(series, &format!("gufo_{metric}_seconds_count"));
        if metric == "e2e_request_latency"
            && let Some(n) = n
        {
            values["requests"] = json!(n);
        }
        if let Some(total) = gauge(series, &format!("gufo_{metric}_seconds_sum"))
            && let Some(n) = n.filter(|n| *n > 0)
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
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str, props: Option<&[u8]>) -> Option<Value> {
        let data = crate::telemetry::prometheus(text, props)?;
        assert_eq!(data["series"], json!({}));
        Some(data["values"].clone())
    }

    #[test]
    fn node_metrics() {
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
        let sample = parse(metrics, Some(props)).unwrap();
        assert_eq!(
            sample,
            json!({
                "lanes":3,"context_tokens":262144,"busy":2,"queued":1,"kv_ratio":0.25,
                "decode_tps":50.5,"cache_queries":1000,"cache_hits":910,
                "queue_ms":200.0,"ttft_ms":500.0,"latency_ms":2000.0,"requests":7
            })
        );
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
        assert_eq!(sample, json!({"generated_tokens":0}));
    }
}
