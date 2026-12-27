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
use zato::{
    history::History,
    rollup::{CacheBand, DIMENSIONS, Metrics, Summary, Totals},
};

static READERS: Semaphore = Semaphore::const_new(2);
const UNAVAILABLE: Fault = Fault(503, "analytics_unavailable");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    hours: i64,
    group: String,
    #[serde(default)]
    filters: BTreeMap<String, String>,
    #[serde(default)]
    include_other_groups: bool,
}

pub async fn report(State(s): State<Shared>, req: Request) -> Result<Json<Value>, Fault> {
    let (q, _) = read_json::<Query>(req, 4096).await?;
    if !matches!(q.hours, 1 | 6 | 24 | 168 | 720 | 2160 | 8760 | 17520)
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
            .as_millis() as i64;
        let node = q.filters.get("node").cloned();
        let provider = q.filters.get("provider").cloned();
        let selected_key = q.filters.get("key_id").cloned();
        let by_key = q.group == "key_id";
        let sessions = s.realtime(&q.group, &q.filters);
        let mut report = aggregate(&history, q, now).map_err(|_| UNAVAILABLE)?;
        report["active_realtime"] = sessions;
        // A selected key or a top group may fall outside the 1000 filter choices.
        let mut ids: Vec<_> = report["filters"]["key_id"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        ids.extend(selected_key.as_deref());
        if by_key {
            ids.extend(
                report["groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["label"].as_str()),
            );
        }
        report["key_names"] = json!(s.store.analytics_key_names(&ids).map_err(|_| UNAVAILABLE)?);
        // Service readings are not attributable to a client, model or key.
        let registry = &s.bundle.registry;
        let scopes = registry
            .deployments
            .iter()
            .filter(|d| {
                provider
                    .as_ref()
                    .is_none_or(|selected| selected == &d.provider)
                    && node.as_ref().is_none_or(|selected| selected == &d.id)
                    && s.upstreams.get(&d.id).is_some_and(|up| {
                        crate::telemetry::enabled(up, registry.provider(&d.provider))
                    })
            })
            .map(|d| (d.id.clone(), s.telemetry_scope(&d.id)))
            .collect::<Vec<_>>();
        let (Some(start), Some(end), Some(step)) = (
            report["start"].as_i64(),
            report["end"].as_i64(),
            report["step"].as_i64(),
        ) else {
            return Err(UNAVAILABLE);
        };
        report["node_history"] = history
            .node_series(&scopes, start, end, step)
            .unwrap_or(Value::Null);
        report["node_dropped"] = json!(history.node_dropped());
        let mut events = s
            .store
            .timeline(start, end, node.as_deref())
            .map_err(|_| UNAVAILABLE)?;
        report["events_truncated"] = json!(events.len() > 200);
        events.truncate(200);
        report["events"] = json!(events);
        Ok(Json(report))
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

fn aggregate(history: &History, q: Query, now: i64) -> rusqlite::Result<Value> {
    let span = q.hours * 3_600_000;
    // Include the current partial minute/hour/day at the end of each chart.
    let resolution = match q.hours {
        1..=24 => 60_000,
        25..=720 => 3_600_000,
        _ => 86_400_000,
    };
    let end = (now / resolution + 1) * resolution;
    let start = end - span;
    // Never cut an hour/day summary in two. A chart point must stay in
    // the same column after compaction.
    let columns = match q.hours {
        168 => 28,          // 6 hours
        8760 | 17520 => 73, // 5 or 10 days
        _ => 30,
    };
    let step = span / columns;
    // Compare closed windows aligned to the coarsest stored resolution.
    let compare_unit = match q.hours {
        1 | 6 => 60_000,
        24 | 168 => 3_600_000,
        _ => 86_400_000,
    };
    let compare_end = (now / compare_unit) * compare_unit;
    let compare_start = if q.hours <= 720 {
        compare_end - 2 * span
    } else {
        start
    };
    let mut earlier = Summary::default();
    let mut later = Summary::default();
    let mut total = Summary::default();
    let mut buckets: Vec<_> = (0..columns).map(|_| Summary::default()).collect();
    let mut hours = BTreeMap::<i64, usize>::new();
    let mut models = BTreeMap::<(String, String, String), Summary>::new();
    let mut cache = BTreeMap::<_, CacheBand>::new();
    let mut groups = BTreeMap::<String, (Totals, Metrics)>::new();
    let mut options = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut truncated = false;
    let group = DIMENSIONS
        .iter()
        .position(|k| *k == q.group)
        .ok_or(rusqlite::Error::InvalidQuery)?;
    history.visit(compare_start, end, |at, labels, summary| {
        let mut matches_group = true;
        let mut matches_others = true;
        for (field, label) in DIMENSIONS.into_iter().zip(&labels) {
            if q.filters.get(field).is_some_and(|filter| filter != label) {
                if field == q.group {
                    matches_group = false;
                } else {
                    matches_others = false;
                }
            }
            if at < start || label.is_empty() {
                continue;
            }
            let set = options.entry(field).or_default();
            if set.len() < 1000 {
                set.insert(label.to_owned());
            } else if !set.contains(label) {
                truncated = true;
            }
        }
        // Keep alternatives visible in the comparison table only. Charts,
        // totals and comparison periods still require every filter.
        if !matches_others {
            return;
        }
        if at >= start && (matches_group || q.include_other_groups) {
            let (totals, metrics) = groups.entry(labels[group].clone()).or_default();
            totals.merge(&summary.totals);
            if labels[4].starts_with("audio.") {
                for (field, (sum, count)) in &summary.metrics {
                    if field.starts_with("service.") {
                        let m = metrics.entry(field.clone()).or_default();
                        m.0 += sum;
                        m.1 += count;
                    }
                }
            }
        }
        if !matches_group {
            return;
        }
        if at < compare_end - span {
            earlier.merge(&summary)
        } else if at < compare_end {
            later.merge(&summary)
        }
        if at < start {
            return;
        }
        // Keep real instants for browser-local weekday and DST conversion.
        for (&hour, &count) in &summary.hours {
            let time = at / 86_400_000 * 86_400_000 + hour as i64 * 3_600_000;
            *hours.entry(time).or_default() += count;
        }
        // Rejects before dispatch have no measured model performance. Compare
        // successful calls by actual destination, version and operation.
        if labels[7] == "ok"
            && !labels[5].is_empty()
            && !labels[4].is_empty()
            && summary.totals.calls() > 0
        {
            let id = (labels[4].clone(), labels[5].clone(), labels[6].clone());
            for (&lower, band) in &summary.cache_bands {
                cache
                    .entry((id.clone(), labels[2].clone(), lower, labels[8].clone()))
                    .or_default()
                    .merge(band);
            }
            models.entry(id).or_default().merge(&summary);
        }
        let bucket = ((at - start) / step) as usize;
        buckets[bucket].merge(&summary);
        total.merge(&summary);
    })?;
    let (covered, lost) = history.coverage(start, end, step)?;
    let comparison = if q.hours <= 720 {
        let (seen, losses) = history.coverage(compare_start, compare_end, span)?;
        Some(
            json!({"from":compare_start,"until":compare_end,"covered_ms":seen,"lost":losses,
          "previous":earlier.totals.result(),"current":later.totals.result(),
          "previous_metrics":earlier.metrics,"current_metrics":later.metrics}),
        )
    } else {
        None
    };
    // A drill-down narrows the charts, but the table retains sibling rows.
    // Merge their histograms before ranking and truncating to 200 groups.
    let groups_total = (q.include_other_groups && q.filters.contains_key(&q.group)).then(|| {
        let mut totals = Totals::default();
        let mut metrics = Metrics::new();
        for (stats, audio) in groups.values() {
            totals.merge(stats);
            for (field, &(sum, count)) in audio {
                let m = metrics.entry(field.clone()).or_default();
                m.0 += sum;
                m.1 += count;
            }
        }
        let mut row = totals.result();
        row["metrics"] = json!(metrics);
        row
    });
    let mut ranked = groups.into_iter().collect::<Vec<_>>();
    ranked.sort_by_key(|(_, (t, _))| std::cmp::Reverse(t.requests));
    let group_count = ranked.len();
    let rows = ranked
        .into_iter()
        .take(200)
        .map(|(label, (t, metrics))| {
            let mut row = json!({"label":label,"stats":t.result()});
            if !metrics.is_empty() {
                row["metrics"] = json!(metrics)
            }
            row
        })
        .collect::<Vec<_>>();
    let unplaced = total.totals.requests.saturating_sub(hours.values().sum());
    let mut models = models.into_iter().collect::<Vec<_>>();
    models.sort_by_key(|(_, m)| std::cmp::Reverse(m.totals.calls()));
    let models_truncated = models.len() > 200;
    let performance = models
        .into_iter()
        .take(200)
        .map(|((operation, model, revision), summary)| {
            let stats = summary.totals.result();
            json!({"operation":operation,"model":model,"revision":revision,
            "calls":stats["model_calls"],"p50_ms":stats["p50_ms"],"p95_ms":stats["p95_ms"],
            "generation":summary.metrics.get("gufo.completion_tokens_per_second")})
        })
        .collect::<Vec<_>>();
    // Use the same sum and sample count as the detailed table, even when
    // older minutes have been compacted into hours or days.
    let series = buckets
        .into_iter()
        .enumerate()
        .map(|(i, bucket)| {
            let from = start + i as i64 * step;
            let until = from + step;
            let current = until > now;
            let gap = (until.min(now) - from - covered[i]).max(0);
            let n = bucket.totals.requests;
            let state = if lost[i] != 0 {
                "loss"
            } else if current {
                "current"
            } else if gap > 0 {
                "gap"
            } else if n == 0 {
                "empty"
            } else if n < 20 {
                "sparse"
            } else {
                "complete"
            };
            let mut row = bucket.totals.result();
            row["quality"] = json!({"from":from,"until":until,"current":current,
                "version":(covered[i]>0).then_some(2),"covered_ms":covered[i],
                "missing_ms":gap,"lost":lost[i],"state":state});
            row["metrics"] = json!(bucket.metrics);
            row
        })
        .collect::<Vec<_>>();
    let truncated_cache = cache.len() > 200;
    let cache_rows:Vec<_>=cache.into_iter().take(200).map(|((op,node,lower,app),band)|{
        json!({"operation":op.0,"model":op.1,"revision":op.2,"node":node,"min_tokens":lower,"app":app,"stats":band.report()})
    }).collect();
    let mut report = json!({
        "cache_comparison":cache_rows,"cache_truncated":truncated_cache,
        "start":start,"end":end,"step":step,"covered_ms":covered,"lost":lost.iter().sum::<i64>(),"comparison":comparison,"dropped":history.dropped(),
        "total":total.totals.result(),"series":series,
        "filters":options,"filters_truncated":truncated,"groups":rows,"group_count":group_count,
        "metrics":total.metrics,
        "heatmap":{"hours":hours.into_iter().collect::<Vec<_>>(),"unplaced":unplaced},
        "performance":performance,"performance_truncated":models_truncated
    });
    if let Some(row) = groups_total {
        report["groups_total"] = row;
    }
    Ok(report)
}
