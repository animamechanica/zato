//! Operator queries over bounded, sanitized request summaries. No data-plane reads.
use crate::{
    http::{Fault, INVALID, read_json},
    server::Shared,
};
use axum::{
    Json,
    extract::{Request, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;
use zato::history::History;

static READERS: Semaphore = Semaphore::const_new(2);
const UNAVAILABLE: Fault = Fault(503, "analytics_unavailable");
const DIMENSIONS: [&str; 4] = ["tenant", "key_id", "node", "model"];
const BUCKETS: u64 = 30;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    hours: u64,
    group: String,
    #[serde(default)]
    filters: BTreeMap<String, String>,
}

pub async fn report(State(s): State<Shared>, req: Request) -> Result<Json<Value>, Fault> {
    let (q, _) = read_json::<Query>(req, 4096).await?;
    if !matches!(q.hours, 1 | 6 | 24 | 168 | 720)
        || !DIMENSIONS.contains(&q.group.as_str())
        || q.filters
            .iter()
            .any(|(k, v)| !DIMENSIONS.contains(&k.as_str()) || v.is_empty())
    {
        return Err(INVALID);
    }
    let history = s.recent.history.clone().ok_or(UNAVAILABLE)?;
    let guard = READERS
        .try_acquire()
        .map_err(|_| Fault(429, "analytics_busy"))?;
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        aggregate(&history, q, now)
            .map(Json)
            .map_err(|_| UNAVAILABLE)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

#[derive(Default)]
struct Totals {
    requests: usize,
    errors: usize,
    complete: usize,
    prompt: Option<u64>,
    output: Option<u64>,
    cache_samples: usize,
    cache_input: u64,
    cached: u64,
    durations: Vec<u64>,
    ttfb: Vec<u64>,
    ttft: Vec<u64>,
}

fn tokens(value: &Value) -> Option<u64> {
    // Limit outliers to a range that can also be added exactly by the UI.
    value.as_u64().filter(|n| *n <= u32::MAX.into())
}

fn quantile(values: &mut [u64], pct: usize) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let i = (values.len() * pct).div_ceil(100) - 1;
    Some(*values.select_nth_unstable(i).1)
}

impl Totals {
    fn record(&mut self, r: &Value) {
        self.requests += 1;
        self.errors += usize::from(r["outcome"] != "ok");
        self.durations.extend(r["ms"].as_u64());
        self.ttfb.extend(r["ttfb_ms"].as_u64());
        self.ttft.extend(r["ttft_ms"].as_u64());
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

    fn result(mut self) -> Value {
        json!({
            "requests": self.requests,"errors":self.errors,"complete":self.complete,
            "input": self.prompt, "output": self.output, "cache_samples":self.cache_samples,
            "cache_input":self.cache_input, "cached":self.cached,
            "hit_rate":(self.cache_input>0).then(||self.cached as f64/self.cache_input as f64),
            "p50_ms":quantile(&mut self.durations,50), "p95_ms":quantile(&mut self.durations,95),
            "ttfb_ms":quantile(&mut self.ttfb,50), "ttft_ms":quantile(&mut self.ttft,50),
            "ttft_samples":self.ttft.len()
        })
    }
}

fn aggregate(history: &History, q: Query, now: u64) -> rusqlite::Result<Value> {
    let span = q.hours * 3_600_000;
    let start = now - span;
    let step = span / BUCKETS;
    let mut total = Totals::default();
    let mut buckets: Vec<_> = (0..BUCKETS).map(|_| Totals::default()).collect();
    let mut groups = BTreeMap::<String, Totals>::new();
    let mut options = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut metrics = BTreeMap::<String, (f64, usize)>::new();
    let mut truncated = false;
    history.visit(start, |row| {
        let Some(at) = row["at"].as_u64().filter(|at| *at <= now && *at >= start) else {
            return;
        };
        for field in DIMENSIONS {
            if let Some(label) = row[field].as_str() {
                let set = options.entry(field).or_default();
                if set.len() < 1000 {
                    set.insert(label.to_owned());
                } else if !set.contains(label) {
                    truncated = true;
                }
            }
        }
        if q.filters
            .iter()
            .any(|(k, v)| row[k].as_str() != Some(v.as_str()))
        {
            return;
        }
        let bucket = ((at - start) / step).min(BUCKETS - 1) as usize;
        buckets[bucket].record(&row);
        total.record(&row);
        let label = row[&q.group].as_str().unwrap_or_default();
        groups.entry(label.to_owned()).or_default().record(&row);
        // Only fields normalized by Usage are present. Count each independently.
        let mut observe = |name: &str, v: &Value| {
            if let Some(n) = v
                .as_f64()
                .or_else(|| v.as_bool().map(|b| u8::from(b) as f64))
                && (0.0..=9_007_199_254_740_991.0).contains(&n)
            {
                let m = metrics.entry(name.to_owned()).or_default();
                m.0 += n;
                m.1 += 1;
            }
        };
        for field in [
            "headers_ms",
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
        if let Some(provider) = usage["gufo"].as_object() {
            for (field, v) in provider {
                if field.len() <= 48 && field.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
                    observe(&format!("gufo.{field}"), v);
                }
            }
        }
    })?;
    let mut ranked = groups.into_iter().collect::<Vec<_>>();
    ranked.sort_by_key(|(_, t)| std::cmp::Reverse(t.requests));
    let group_count = ranked.len();
    let rows = ranked
        .into_iter()
        .take(200)
        .map(|(label, t)| json!({"label":label,"stats":t.result()}))
        .collect::<Vec<_>>();
    Ok(json!({
        "start":start,"end":now,"step":step,"dropped":history.dropped(),
        "total":total.result(),"series":buckets.into_iter().map(Totals::result).collect::<Vec<_>>(),
        "filters":options,"filters_truncated":truncated,"groups":rows,"group_count":group_count,
        "metrics":metrics
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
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
