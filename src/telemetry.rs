//! Optional live telemetry on the existing, pinned node transport. Discovery
//! never follows links, contacts a peer's admin port or issues inference calls.
use crate::{gufo, transport::Upstream};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use zato::registry::Provider;

const MAX_SAFE: u64 = (1 << 53) - 1;
const TTL: Duration = Duration::from_secs(15);

pub fn enabled(upstream: &Upstream, provider: Option<&Provider>) -> bool {
    !upstream.external
        && upstream.gateway.is_none()
        && provider.is_some_and(|p| p.data_policy == "private" && p.processing_chain_private)
}

pub struct Sample {
    at: Instant,
    data: Value,
}

impl Sample {
    // Whitelist the two numeric maps. Do not copy recent request records,
    // paths, server labels or credentials into the history database.
    pub fn record(&self, history: &zato::history::History, scope: String) {
        let mut points = BTreeMap::new();
        for (group, prefix) in [("values", ""), ("series", "prom.")] {
            if let Some(fields) = self.data[group].as_object() {
                for (field, v) in fields {
                    if let Some(value) = v.as_f64() {
                        points.insert(format!("{prefix}{field}"), value);
                    }
                }
            }
        }
        if let Some(rates) = self.data["_rates"].as_object() {
            for (key, n) in rates {
                if let Some(rate) = n.as_f64() {
                    points.insert(format!("rate.{key}"), rate);
                }
            }
        }
        // Divide each observation by its actual capacity, not today's limit.
        for (key, numerator, denominator) in [
            ("load_ratio", "busy", "lanes"),
            ("error_ratio", "errors", "completed"),
        ] {
            if let (Some(&n), Some(&total)) = (points.get(numerator), points.get(denominator))
                && total > 0.0
                && n <= total
            {
                points.insert(key.to_owned(), n / total);
            }
        }
        if let Some(format) = self.data["format"].as_str() {
            history.record_node(scope, format, points);
        }
    }

    pub fn view(&self) -> Option<Value> {
        let age = self.at.elapsed();
        if age > TTL {
            return None;
        }
        let mut data = self.data.clone();
        data.as_object_mut()?.remove("_rates");
        data["age_secs"] = json!(age.as_secs());
        Some(data)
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

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Metrics,
    Status,
}

impl Source {
    async fn read(self, upstream: &Upstream) -> Option<Value> {
        match self {
            Self::Metrics => {
                let bytes = get(upstream, "/metrics", 256 * 1024).await?;
                let text = std::str::from_utf8(&bytes).ok()?;
                let props = if text.lines().any(|l| l.starts_with("llamacpp:")) {
                    get(upstream, "/props", 16384).await
                } else {
                    None
                };
                prometheus(text, props.as_deref())
            }
            Self::Status => status(&get(upstream, "/v1/status", 128 * 1024).await?),
        }
    }
}

#[derive(Default)]
pub struct Collector {
    source: Option<Source>,
    retry: Option<Instant>,
    previous: Option<(Instant, BTreeMap<String, f64>)>,
}

impl Collector {
    // First observations and decreases establish a new baseline. Never
    // attribute a pre-restart total to a single sampling interval.
    fn counter_changes(&mut self, data: &mut Value) {
        let Some(raw) = data.as_object_mut().and_then(|d| d.remove("_counters")) else {
            self.previous = None;
            return;
        };
        let current: BTreeMap<String, f64> = serde_json::from_value(raw).unwrap_or_default();
        let now = Instant::now();
        if let Some((at, before)) = &self.previous {
            let seconds = at.elapsed().as_secs_f64();
            if seconds > 0. && seconds <= TTL.as_secs_f64() {
                let mut rates = BTreeMap::new();
                for (id, n) in &current {
                    if let Some(old) = before.get(id)
                        && n >= old
                    {
                        rates.insert(id, (n - old) / seconds);
                    }
                }
                data["_rates"] = json!(rates);
            }
        }
        self.previous = Some((now, current));
    }

    pub async fn collect(&mut self, upstream: &Upstream) -> Option<Sample> {
        if self.retry.is_some_and(|at| Instant::now() < at) {
            return None;
        }
        // Only poll the working endpoint. A failed read allows rediscovery.
        let sources = match self.source {
            Some(Source::Status) => [Source::Status, Source::Metrics],
            _ => [Source::Metrics, Source::Status],
        };
        for source in sources {
            if let Some(mut data) = source.read(upstream).await {
                self.counter_changes(&mut data);
                self.source = Some(source);
                self.retry = None;
                return Some(Sample {
                    at: Instant::now(),
                    data,
                });
            }
        }
        // Retry a transient outage promptly. Avoid constant 404s on servers
        // without telemetry, while still discovering newly enabled sources.
        self.previous = None;
        if self.source.take().is_none() {
            self.retry = Some(Instant::now() + Duration::from_secs(300));
        }
        None
    }
}

// Only unique, unlabelled scalar series. Never return HELP text, labels,
// histograms, timestamps or arbitrary fields from an upstream JSON object.
pub(crate) fn prometheus(text: &str, props: Option<&[u8]>) -> Option<Value> {
    let mut types = BTreeMap::new();
    let mut scalars = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split_ascii_whitespace();
        let Some(name) = parts.next() else { continue };
        if name == "#" {
            if let (Some("TYPE"), Some(key), Some(kind @ ("counter" | "gauge"))) =
                (parts.next(), parts.next(), parts.next())
            {
                types.insert(key, kind);
            }
            continue;
        }
        if name.len() > 96
            || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_:".contains(&c))
        {
            continue;
        }
        let n = parts
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.abs() <= MAX_SAFE as f64 && parts.next().is_none());
        scalars.entry(name).and_modify(|v| *v = None).or_insert(n);
    }
    let is_gufo = scalars.keys().any(|key| key.starts_with("gufo_"));
    let normalized = gufo::normalize(&mut scalars, props);
    let series: BTreeMap<_, _> = scalars
        .into_iter()
        .filter_map(|(name, n)| {
            let n = n?;
            match types.get(name).copied() {
                Some("gauge") => Some((name, n)),
                Some("counter") if n >= 0.0 => Some((name, n)),
                None if name.ends_with("_total") && n >= 0.0 => Some((name, n)),
                _ => None,
            }
        })
        .take(48)
        .collect();
    let format = if normalized.is_some() {
        if is_gufo { "gufo" } else { "llama" }
    } else if !series.is_empty() {
        "prometheus"
    } else {
        return None;
    };
    let mut counters: BTreeMap<_, _> = series
        .iter()
        .filter(|(k, _)| match types.get(**k) {
            Some(&"counter") => true,
            None => k.ends_with("_total"),
            _ => false,
        })
        .map(|(k, v)| (*k, *v))
        .collect();
    if let Some(g) = normalized.as_ref() {
        for k in [
            "prompt_tokens",
            "generated_tokens",
            "draft_tokens",
            "accepted_tokens",
            "cache_queries",
            "cache_hits",
            "preemptions",
            "device_lost",
            "requests",
        ] {
            if let Some(n) = g[k].as_f64() {
                counters.insert(k, n);
            }
        }
    }
    Some(
        json!({"source":"/metrics","format":format,"_counters":counters,
                "values":normalized.unwrap_or_else(||json!({})), "series":series}),
    )
}

// A status window is scoped to the node credential. Deserialize only the
// fields used for aggregation. Do not retain or export individual records.
#[derive(Deserialize)]
struct Status {
    active_requests: u64,
    requests: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    status: Option<u16>,
    elapsed_ms: Option<f64>,
}

fn status(bytes: &[u8]) -> Option<Value> {
    let report: Status = serde_json::from_slice(bytes).ok()?;
    if report.active_requests > MAX_SAFE || report.requests.len() > 100 {
        return None;
    }
    let mut completed = 0;
    let mut errors = 0;
    let mut timings = Vec::new();
    for row in &report.requests {
        let Some(code) = row.status else { continue };
        if !(200..600).contains(&code) {
            return None;
        }
        completed += 1;
        errors += usize::from(code >= 400);
        if let Some(ms) = row
            .elapsed_ms
            .filter(|n| (0.0..=MAX_SAFE as f64).contains(n))
        {
            timings.push(ms);
        }
    }
    let mut values = json!({"active":report.active_requests, "records":report.requests.len(),
        "completed":completed,"errors":errors,"timed":timings.len()});
    if !timings.is_empty() {
        timings.sort_unstable_by(f64::total_cmp);
        values["p50_ms"] = json!(timings[timings.len().div_ceil(2) - 1]);
        values["p95_ms"] = json!(timings[(timings.len() * 95).div_ceil(100) - 1]);
    }
    Some(json!({"source":"/v1/status","format":"status","values":values,"series":{}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter_reset_does_not_inflate_history() {
        let mut collector = Collector::default();
        for (total, expected) in [(10, false), (15, true), (1, false), (2, true)] {
            let mut data = prometheus(&format!("work_total {total}"), None).unwrap();
            collector.counter_changes(&mut data);
            assert_eq!(data["_rates"]["work_total"].is_number(), expected);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn scalar_series_need_no_engine_registration() {
        let text = r#"# HELP engine_depth hidden
# TYPE engine_depth gauge
engine_depth 7
# TYPE temp gauge
temp -2
computations_total 1.2e3
# TYPE failures counter
failures -3
# TYPE noise gauge
noise NaN
# TYPE per_key gauge
per_key{key="hidden"} 123
repeated_total 1
repeated_total 2
pass_total 9007199254740992
"#;
        let view = prometheus(text, None).unwrap();
        assert_eq!(view["format"], "prometheus");
        assert_eq!(
            view["series"],
            json!({"engine_depth":7.0,"temp":-2.0,"computations_total":1200.0})
        );
        assert!(!view.to_string().contains("hidden"));
        assert!(prometheus("not metrics\ninvalid_total inf\n", None).is_none());
        let many = (0..100)
            .map(|i| format!("a{i}_total 0\n"))
            .collect::<String>();
        assert_eq!(
            prometheus(&many, None).unwrap()["series"]
                .as_object()
                .unwrap()
                .len(),
            48
        );
    }

    #[test]
    fn window_only_counts_completed_records_and_available_times() {
        let data = status(
            br#"{"active_requests":1,"requests":[
            {"key_id":"hidden","status":200,"elapsed_ms":20},
            {"status":200,"elapsed_ms":0,"endpoint":"hidden"},
            {"status":500,"elapsed_ms":null},
            {"status":null,"elapsed_ms":4000}],"models":["hidden"]}"#,
        )
        .unwrap();
        assert_eq!(
            data["values"],
            json!({"active":1,"records":4,"completed":3,"errors":1,
            "timed":2,"p50_ms":0.0,"p95_ms":20.0})
        );
        assert!(!data.to_string().contains("hidden"));
        let empty = status(br#"{"active_requests":0,"requests":[]}"#).unwrap();
        assert!(empty["values"].get("p95_ms").is_none());
        assert!(status(br#"{"active_requests":1,"requests":[{"status":900}]}"#).is_none());
        assert!(status(br#"{"ok":true}"#).is_none());
        let too_many = json!({"active_requests":0,"requests":vec![json!({"status":200});101]});
        assert!(status(too_many.to_string().as_bytes()).is_none());
        let mut sample = Sample {
            at: Instant::now(),
            data,
        };
        assert_eq!(sample.view().unwrap()["age_secs"], 0);
        sample.at -= Duration::from_secs(16);
        assert!(sample.view().is_none());
    }
}
