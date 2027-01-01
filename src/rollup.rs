//! Mergeable request statistics. No per-request IDs, timestamps or payloads.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const DIMENSIONS: [&str; 10] = [
    "tenant",
    "key_id",
    "node",
    "model",
    "operation",
    "resolved",
    "model_revision",
    "outcome",
    "app",
    "provider",
];
pub type Labels = [String; DIMENSIONS.len()];
pub type Metrics = BTreeMap<String, (f64, usize)>;

#[derive(Default, Serialize, Deserialize)]
pub struct Summary {
    pub totals: Totals,
    // Preserve the joint distribution. Older summaries cannot be split retrospectively.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cache_bands: BTreeMap<u32, CacheBand>,
    pub metrics: Metrics,
    // Preserve hour-of-day counts when merging hourly summaries into days.
    // Previously compacted days have no known hours.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hours: BTreeMap<u8, usize>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct CacheBand {
    pub samples: usize,
    pub input: u64,
    pub cached: u64,
    ttft: Histogram,
}
impl CacheBand {
    pub fn merge(&mut self, other: &Self) {
        self.samples += other.samples;
        self.input += other.input;
        self.cached += other.cached;
        self.ttft.merge(&other.ttft);
    }
    pub fn report(&self) -> Value {
        json!({"samples":self.samples,"input":self.input,"cached":self.cached,
          "uncached":self.input-self.cached,"ttft_samples":self.ttft.count(),
          "ttft_p50_ms":self.ttft.percentile(50),"ttft_p95_ms":self.ttft.percentile(95)})
    }
}
impl Summary {
    pub fn record(&mut self, row: &Value) {
        self.totals.record(row);
        // Only fields normalized by Usage are present. Count each independently.
        let mut observe = |name: &str, v: &Value| {
            if let Some(n) = v
                .as_f64()
                .or_else(|| v.as_bool().map(|b| u8::from(b) as f64))
                && (0.0..=9_007_199_254_740_991.0).contains(&n)
            {
                let m = self.metrics.entry(name.to_owned()).or_default();
                m.0 += n;
                m.1 += 1;
            }
        };
        for field in [
            "headers_ms",
            "gateway_ms",
            "gateway_ttft_ms",
            "gateway_stream_ms",
            "sse_events",
            "upstream_ms",
            "wire_bytes",
            "wire_output_bytes",
            "sse_full_parse",
            "input_bytes",
            "output_bytes",
            "ms",
            "attempts",
            "ttfb_ms",
            "ttft_ms",
        ] {
            observe(field, &row[field]);
        }
        let usage = &row["usage"];
        if row["outcome"] == "ok"
            && matches!(
                row["operation"].as_str(),
                Some("llm.chat" | "llm.responses")
            )
            && let Some(n) = tokens(&usage["prompt_tokens"]).filter(|n| *n > 0)
            && let Some(hit) = tokens(&usage["input_cache_read"]).filter(|hit| *hit <= n)
        {
            let lower = match n {
                ..=1023 => 1,
                1024..=4095 => 1024,
                4096..=16383 => 4096,
                16384..=65535 => 16384,
                _ => 65536,
            };
            let band = self.cache_bands.entry(lower).or_default();
            band.samples += 1;
            band.input += n;
            band.cached += hit;
            band.ttft.observe(&row["ttft_ms"]);
        }
        if let Some(tokens) = usage["prompt_tokens"].as_u64() {
            observe("long_input", &json!(tokens >= 4096));
        }
        for field in [
            "prompt_tokens",
            "completion_tokens",
            "input_cache_read",
            "input_cache_write",
            "input_uncached",
            "output_text",
            "output_reasoning",
        ] {
            observe(field, &usage[field]);
        }
        for group in ["gufo", "service"] {
            if let Some(metrics) = usage[group].as_object() {
                for (field, v) in metrics {
                    if field.len() <= 48
                        && field.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
                    {
                        observe(&format!("{group}.{field}"), v);
                    }
                }
            }
        }
    }

    pub fn merge(&mut self, source: &Self) {
        self.totals.merge(&source.totals);
        for (&lower, band) in &source.cache_bands {
            self.cache_bands.entry(lower).or_default().merge(band);
        }
        for (&hour, &count) in &source.hours {
            *self.hours.entry(hour).or_default() += count;
        }
        for (field, (sum, count)) in &source.metrics {
            let m = self.metrics.entry(field.clone()).or_default();
            m.0 += sum;
            m.1 += count;
        }
    }
}

// Milliseconds up to 1023 are exact. Larger samples share the first ten
// significant bits, bounding error below 0.2% regardless of retention.
#[derive(Default, Serialize, Deserialize)]
struct Histogram(BTreeMap<u64, usize>);
impl Histogram {
    fn observe(&mut self, sample: &Value) {
        if let Some(ms) = sample.as_u64() {
            self.insert(ms);
        }
    }
    // Store microseconds for fractional timings only. Older summaries keep
    // their existing millisecond bins and do not contribute zero samples.
    fn observe_fractional_ms(&mut self, sample: &Value) {
        if let Some(ms) = sample.as_f64().filter(|v| *v >= 0.0) {
            self.insert((ms * 1000.0).round() as u64);
        }
    }
    fn insert(&mut self, value: u64) {
        let shift = value.checked_ilog2().unwrap_or(0).saturating_sub(9);
        *self.0.entry(value >> shift << shift).or_default() += 1;
    }
    fn fractional_ms(&self, pct: usize) -> Option<f64> {
        self.percentile(pct).map(|us| us as f64 / 1000.0)
    }
    fn count(&self) -> usize {
        self.0.values().sum()
    }
    fn merge(&mut self, other: &Self) {
        for (&ms, n) in &other.0 {
            *self.0.entry(ms).or_default() += n;
        }
    }
    fn percentile(&self, pct: usize) -> Option<u64> {
        let mut rank = (self.count() * pct).div_ceil(100);
        for (&ms, &n) in &self.0 {
            if n >= rank {
                return Some(ms);
            }
            rank -= n;
        }
        None
    }
}

// Round once per request. Integer sums preserve sub-cent estimates and
// signed savings across minute, hour and day compaction and grouping.
#[derive(Default, Serialize, Deserialize)]
struct Money {
    picodollars: i128,
    count: usize,
}
impl Money {
    fn add(&mut self, value: &Value) {
        if let Some(n) = value.as_f64() {
            self.picodollars = self.picodollars.saturating_add((n * 1e12).round() as i128);
            self.count += 1;
        }
    }
    fn merge(&mut self, other: &Self) {
        self.picodollars = self.picodollars.saturating_add(other.picodollars);
        self.count += other.count;
    }
    fn usd(&self) -> Option<f64> {
        (self.count != 0).then(|| self.picodollars as f64 / 1e12)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Costs {
    estimated: Money,
    cloud: Money,
    savings: Money,
    reference_only: usize,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Totals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    costs: Option<Box<Costs>>,
    pub requests: usize,
    errors: usize,
    #[serde(default)]
    work: Work,
    complete: usize,
    prompt: Option<u64>,
    output: Option<u64>,
    cache_samples: usize,
    cache_input: u64,
    cached: u64,
    durations: Histogram,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    stages: BTreeMap<String, Histogram>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    failures: BTreeMap<String, usize>,
    #[serde(default)]
    gateway_us: Histogram,
    #[serde(default)]
    gateway_ttft_us: Histogram,
    #[serde(default)]
    stream: StreamTotals,
    #[serde(default)]
    upstream_us: Histogram,
    ttfb: Histogram,
    ttft: Histogram,
}

// Merge the numerators and denominators, not per-request rates. Legacy
// requests without event counts must not contribute any gateway time.
#[derive(Default, Serialize, Deserialize)]
struct StreamTotals {
    relay_us: u64,
    events: u64,
    samples: usize,
}

// A request may have zero model attempts, multiple retries, or many images.
// Music completion belongs to the single committed terminal transition.
#[derive(Default, Serialize, Deserialize)]
struct Work {
    known: usize,
    attempts: usize,
    calls: usize,
    failed: usize,
    generations: usize,
}
impl Work {
    fn record(&mut self, row: &Value) {
        let (Some(op), Some(n)) = (row["operation"].as_str(), row["attempts"].as_u64()) else {
            return;
        };
        self.known += 1;
        if let Some(count) = row["generations"].as_u64() {
            self.generations += count as usize;
        }
        if n == 0 || op.starts_with("job.") {
            return;
        }
        self.attempts += n as usize;
        self.calls += 1;
        if row["outcome"] != "ok" {
            self.failed += 1;
        } else if row["generations"].is_null()
            && matches!(
                op,
                "llm.chat" | "llm.responses" | "audio.speak" | "audio.transcribe"
            )
        {
            self.generations += 1;
        }
    }
}

fn tokens(value: &Value) -> Option<u64> {
    // Limit outliers to a range that can also be added exactly by the UI.
    value.as_u64().filter(|n| *n <= u32::MAX.into())
}

impl Totals {
    pub fn calls(&self) -> usize {
        self.work.calls
    }
    pub fn merge(&mut self, other: &Self) {
        self.requests += other.requests;
        if let Some(other) = &other.costs {
            let cost = self.costs.get_or_insert_default();
            cost.estimated.merge(&other.estimated);
            cost.cloud.merge(&other.cloud);
            cost.savings.merge(&other.savings);
            cost.reference_only += other.reference_only;
        }
        self.errors += other.errors;
        self.work.known += other.work.known;
        self.work.attempts += other.work.attempts;
        self.work.calls += other.work.calls;
        self.work.failed += other.work.failed;
        self.work.generations += other.work.generations;
        self.complete += other.complete;
        if let Some(n) = other.prompt {
            *self.prompt.get_or_insert(0) += n;
        }
        if let Some(n) = other.output {
            *self.output.get_or_insert(0) += n;
        }
        self.cache_samples += other.cache_samples;
        self.cache_input += other.cache_input;
        self.cached += other.cached;
        self.durations.merge(&other.durations);
        for (stage, times) in &other.stages {
            self.stages.entry(stage.clone()).or_default().merge(times);
        }
        for (reason, count) in &other.failures {
            *self.failures.entry(reason.clone()).or_default() += count;
        }
        self.gateway_us.merge(&other.gateway_us);
        self.gateway_ttft_us.merge(&other.gateway_ttft_us);
        self.stream.relay_us += other.stream.relay_us;
        self.stream.events += other.stream.events;
        self.stream.samples += other.stream.samples;
        self.upstream_us.merge(&other.upstream_us);
        self.ttfb.merge(&other.ttfb);
        self.ttft.merge(&other.ttft);
    }
    fn record(&mut self, r: &Value) {
        self.requests += 1;
        self.work.record(r);
        if let Some(v) = r.get("cost") {
            let cost = self.costs.get_or_insert_default();
            cost.estimated.add(&v["estimated_usd"]);
            cost.cloud.add(&v["cloud_usd"]);
            cost.savings.add(&v["savings_usd"]);
            cost.reference_only +=
                usize::from(v["savings_usd"].is_number() && v["estimated_usd"].is_null());
        }
        self.errors += usize::from(r["outcome"] != "ok");
        self.durations.observe(&r["ms"]);
        if let Some(times) = r["stage_ms"].as_object() {
            for (stage, v) in times {
                self.stages
                    .entry(stage.clone())
                    .or_default()
                    .observe_fractional_ms(v);
            }
        }
        if r["gateway_stream_ms"].is_number() {
            self.stages
                .entry("stream".into())
                .or_default()
                .observe_fractional_ms(&r["gateway_stream_ms"]);
        }
        if r["outcome"] != "ok" {
            let mut reasons = std::collections::BTreeSet::new();
            if let Some(code) = r["failure"].as_str() {
                reasons.insert(code);
            }
            if let Some(rejected) = r["rejected"].as_array() {
                reasons.extend(rejected.iter().filter_map(|pair| pair[0].as_str()));
            }
            if reasons.is_empty()
                && let Some(code) = r["outcome"].as_str()
            {
                reasons.insert(code);
            }
            for reason in reasons {
                *self.failures.entry(reason.to_owned()).or_default() += 1;
            }
        }
        self.gateway_us.observe_fractional_ms(&r["gateway_ms"]);
        self.gateway_ttft_us
            .observe_fractional_ms(&r["gateway_ttft_ms"]);
        if let (Some(events), Some(ms)) =
            (r["sse_events"].as_u64(), r["gateway_stream_ms"].as_f64())
            && events > 0
            && ms >= 0.0
        {
            self.stream.events += events;
            self.stream.relay_us += (ms * 1000.).round() as u64;
            self.stream.samples += 1;
        }
        self.upstream_us.observe_fractional_ms(&r["upstream_ms"]);
        self.ttfb.observe(&r["ttfb_ms"]);
        self.ttft.observe(&r["ttft_ms"]);
        let u = &r["usage"];
        self.complete += usize::from(u["complete"] == true);
        if let Some(input) = tokens(&u["prompt_tokens"]) {
            *self.prompt.get_or_insert(0) += input;
            if let Some(read) = tokens(&u["input_cache_read"]).filter(|n| *n <= input) {
                self.cache_samples += 1;
                self.cache_input += input;
                self.cached += read;
            }
        }
        if let Some(count) = tokens(&u["completion_tokens"]) {
            *self.output.get_or_insert(0) += count;
        }
    }

    pub fn result(self) -> Value {
        let stages=self.stages.into_iter().map(|(stage,h)| (stage,json!({
            "samples":h.count(),"p50_ms":h.fractional_ms(50),"p95_ms":h.fractional_ms(95),"p99_ms":h.fractional_ms(99)
        }))).collect::<serde_json::Map<_,_>>();
        let mut result = json!({
            "stages":stages,"failure_counts":self.failures,
            "requests": self.requests,"errors":self.errors,"complete":self.complete,
            "work_samples":self.work.known,"attempts":self.work.attempts,"model_calls":self.work.calls,
            "model_errors":self.work.failed,"generations":self.work.generations,
            "model_success":(self.work.calls>0).then(||1.-self.work.failed as f64/self.work.calls as f64),
            "input": self.prompt, "output": self.output, "cache_samples":self.cache_samples,
            "cache_coverage":(self.requests>0).then(||self.cache_samples as f64/self.requests as f64),
            "duration_samples":self.durations.count(),"ttfb_samples":self.ttfb.count(),
            "cache_input":self.cache_input, "cached":self.cached,
            "hit_rate":(self.cache_input>0).then(||self.cached as f64/self.cache_input as f64),
            "p50_ms":self.durations.percentile(50), "p95_ms":self.durations.percentile(95),
            "gateway_p50_ms":self.gateway_us.fractional_ms(50),
            "gateway_p95_ms":self.gateway_us.fractional_ms(95),
            "gateway_samples":self.gateway_us.count(),
            "gateway_ttft_p50_ms":self.gateway_ttft_us.fractional_ms(50),
            "gateway_ttft_p95_ms":self.gateway_ttft_us.fractional_ms(95),
            "gateway_ttft_samples":self.gateway_ttft_us.count(),
            "sse_events":self.stream.events,
            "gateway_stream_samples":self.stream.samples,
            "gateway_ms_per_1k_events":(self.stream.events>0).then(|| self.stream.relay_us as f64 / self.stream.events as f64),
            "upstream_p50_ms":self.upstream_us.fractional_ms(50),
            "upstream_p95_ms":self.upstream_us.fractional_ms(95),
            "upstream_samples":self.upstream_us.count(),
            "ttfb_ms":self.ttfb.percentile(50), "ttft_ms":self.ttft.percentile(50),
            "ttft_p95_ms":self.ttft.percentile(95),"ttft_samples":self.ttft.count()
        });
        if let Some(c) = self.costs {
            result["cost"] = json!({
                "estimated_usd":c.estimated.usd(), "cloud_usd":c.cloud.usd(), "savings_usd":c.savings.usd(),
                "priced_calls":c.estimated.count, "cloud_calls":c.cloud.count, "savings_calls":c.savings.count,
                "reference_only_calls":c.reference_only,
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_comparison_preserves_joint_samples_and_length_boundaries() {
        let mut a = Summary::default();
        for (n, cached, outcome) in [
            (0, 0, "ok"),
            (1, 2, "ok"),
            (1023, 500, "ok"),
            (1024, 0, "ok"),
            (4096, 4096, "ok"),
            (16384, 500, "ok"),
            (65536, 1, "ok"),
            (65536, 0, "disconnected"),
        ] {
            a.record(
                &json!({"outcome":outcome,"operation":"llm.chat","ttft_ms":7,
                             "usage":{"prompt_tokens":n,"input_cache_read":cached}}),
            );
        }
        let mut b = Summary::default();
        b.record(&json!({"outcome":"ok","operation":"llm.responses",
                         "usage":{"prompt_tokens":4097,"input_cache_read":0}}));
        b.merge(&serde_json::from_value(json!(a)).unwrap());
        assert_eq!(
            b.cache_bands.keys().copied().collect::<Vec<_>>(),
            [1, 1024, 4096, 16384, 65536]
        );
        assert_eq!(b.cache_bands[&1].samples, 1);
        assert_eq!(b.cache_bands[&65536].samples, 1);
        let row = b.cache_bands[&4096].report();
        assert_eq!(row["samples"], 2);
        assert_eq!(row["uncached"], 4097);
        assert_eq!(row["ttft_samples"], 1);
    }
    #[test]
    fn stages_merge_only_observed_samples_and_deduplicate_rejections() {
        let mut a = Summary::default();
        a.record(&json!({"outcome":"ok","ms":9}));
        a.record(&json!({"stage_ms":{"auth":0.001},"outcome":"ok"}));
        let mut b = Summary::default();
        b.record(&json!({"stage_ms":{"auth":0.125},"outcome":"no_eligible",
            "rejected":[["cooldown","a"],["cooldown","b"],["node_capacity","c"]]}));
        a.merge(&serde_json::from_value(serde_json::to_value(b).unwrap()).unwrap());
        let result = a.totals.result();
        assert_eq!(
            result["stages"]["auth"],
            json!({"samples":2,"p50_ms":0.001,"p95_ms":0.125,"p99_ms":0.125})
        );
        assert_eq!(
            result["failure_counts"],
            json!({"cooldown":1,"node_capacity":1})
        );
    }

    #[test]
    fn stream_cost_is_event_weighted_and_old_buckets_stay_unknown() {
        let mut old = serde_json::to_value(Summary::default()).unwrap();
        let totals = old["totals"].as_object_mut().unwrap();
        totals.remove("gateway_ttft_us");
        totals.remove("stream");
        let mut summary: Summary = serde_json::from_value(old).unwrap();
        summary.record(&json!({"gateway_ms":90,"ttft_ms":7}));
        let unknown = serde_json::from_value::<Summary>(serde_json::to_value(&summary).unwrap())
            .unwrap()
            .totals
            .result();
        assert!(unknown["gateway_ms_per_1k_events"].is_null());
        assert!(unknown["gateway_ttft_p95_ms"].is_null());
        summary.record(
            &json!({"gateway_ms":5,"gateway_ttft_ms":0,"gateway_stream_ms":1.5,"sse_events":100}),
        );
        let mut other = Summary::default();
        other.record(&json!({"gateway_ms":50,"gateway_ttft_ms":0.84,"gateway_stream_ms":8.5,"sse_events":900}));
        summary.merge(&other);
        let result = summary.totals.result();
        assert_eq!(result["gateway_ttft_samples"], 2);
        assert_eq!(result["gateway_ttft_p50_ms"], 0.0);
        assert_eq!(result["gateway_ttft_p95_ms"], 0.84);
        assert_eq!(result["gateway_stream_samples"], 2);
        assert_eq!(result["sse_events"], 1000);
        assert_eq!(result["gateway_ms_per_1k_events"], 10.0);
    }

    #[test]
    fn old_buckets_merge_without_inventing_gateway_samples() {
        let mut old = Summary::default();
        old.record(&json!({"ms":17,"outcome":"ok"}));
        let mut raw = serde_json::to_value(old).unwrap();
        let fields = raw["totals"].as_object_mut().unwrap();
        fields.remove("gateway_us");
        fields.remove("upstream_us");
        let mut merged: Summary = serde_json::from_value(raw).unwrap();
        let mut new = Summary::default();
        new.record(&json!({"ms":0,"gateway_ms":0.028,"upstream_ms":null}));
        new.record(&json!({"ms":120,"gateway_ms":0.923,"upstream_ms":119.35}));
        merged.merge(&new);
        let t = merged.totals.result();
        assert_eq!(t["requests"], 3);
        assert_eq!(t["gateway_samples"], 2);
        assert_eq!(t["upstream_samples"], 1);
        assert_eq!(t["gateway_p50_ms"], 0.028);
        assert_eq!(t["gateway_p95_ms"], 0.923);
        assert!((119.1..=119.35).contains(&t["upstream_p95_ms"].as_f64().unwrap()));
        assert_eq!(merged.metrics["upstream_ms"], (119.35, 1));
    }

    #[test]
    fn work_excludes_preflight_and_counts_verified_results() {
        let mut t = Totals::default();
        for row in [
            json!({"operation":"llm.chat","attempts":0,"outcome":"invalid_key"}),
            json!({"operation":"llm.chat","attempts":2,"outcome":"ok"}),
            json!({"operation":"image.generate","attempts":1,"outcome":"ok","generations":3}),
            json!({"operation":"llm.chat","attempts":1,"outcome":"disconnected"}),
        ] {
            t.record(&row);
        }
        let v = t.result();
        assert_eq!(v["requests"], 4);
        assert_eq!(v["attempts"], 4);
        assert_eq!(v["model_calls"], 3);
        assert_eq!(v["model_errors"], 1);
        assert_eq!(v["generations"], 4);
    }

    #[test]
    fn weighted_hits_and_missing_timings() {
        let mut t = Totals::default();
        for (total, read) in [(20, Some(20)), (80, Some(0)), (100, None), (2, Some(3))] {
            t.record(
                &json!({"usage":{"prompt_tokens":total,"input_cache_read":read},
                "ms":total, "outcome":"ok"}),
            );
        }
        let v = t.result();
        assert_eq!(v["hit_rate"], 0.2);
        assert_eq!(v["cache_samples"], 2);
        assert_eq!(v["p95_ms"], 100);
        assert_eq!(v["p50_ms"], 20);
        assert!(v["ttft_ms"].is_null() && v["output"].is_null());
        assert!(Totals::default().result()["hit_rate"].is_null());
    }
}
