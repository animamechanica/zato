//! Numeric point samples from private services. A sample is a gauge reading,
//! including when the source reports a cumulative counter or a rolling window.
//! Store sums for weighted means, never interpret them as new requests.
use super::*;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use storage::MINUTE;

const LIMIT: usize = 80;
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Stat {
    sum: f64,
    peak: f64,
    n: u64,
}

type Stats = BTreeMap<String, Stat>;

pub(super) struct Reading {
    at: i64,
    scope: String,
    format: String,
    stats: Stats,
}

fn merge(into: &mut Stats, values: Stats) {
    for (name, sample) in values {
        if let Some(v) = into.get_mut(&name) {
            v.sum += sample.sum;
            v.peak = v.peak.max(sample.peak);
            v.n += sample.n;
        } else if into.len() < LIMIT {
            into.insert(name, sample);
        }
    }
}

impl History {
    pub fn record_node(&self, scope: String, format: &str, values: BTreeMap<String, f64>) {
        let stats = values
            .into_iter()
            .filter(|(k, n)| {
                k.len() <= 104
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b":._".contains(&b))
                    && n.abs() <= 9_007_199_254_740_991.0
            })
            .take(LIMIT)
            .map(|(k, n)| {
                (
                    k,
                    Stat {
                        sum: n,
                        peak: n,
                        n: 1,
                    },
                )
            })
            .collect::<Stats>();
        if stats.is_empty() {
            return;
        }
        let row = Reading {
            at: now(),
            scope,
            format: format.into(),
            stats,
        };
        if self.queue.try_send(Message::Node(row)).is_err() {
            self.node_dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn node_dropped(&self) -> u64 {
        self.node_dropped.load(Relaxed)
    }

    pub fn node_series(
        &self,
        scopes: &[(String, String)],
        start: i64,
        end: i64,
        step: i64,
    ) -> Result<Value> {
        if start < 0
            || step <= 0
            || end <= start
            || (end - start) % step != 0
            || (end - start) / step > 128
        {
            return Err(Error::InvalidQuery);
        }
        let columns = ((end - start) / step) as usize;
        let db = self.connect(false)?;
        let mut query = db.prepare(
            "SELECT at,format,stats FROM node_history
            WHERE scope=?1 AND at>=?2 AND at<?3 ORDER BY at DESC",
        )?;
        let mut result = json!({});
        for (node, scope) in scopes {
            let mut rows = query.query(params![scope, start, end])?;
            let mut format = None;
            let mut buckets = vec![Stats::new(); columns];
            while let Some(row) = rows.next()? {
                let source = row.get::<_, String>(1)?;
                // Never mix unrelated gauge definitions after a source change.
                if format.get_or_insert_with(|| source.clone()) != &source {
                    continue;
                }
                let at = row.get::<_, i64>(0)?;
                let stats = decode(row.get(2)?)?;
                merge(&mut buckets[((at - start) / step) as usize], stats);
            }
            if let Some(format) = format {
                let mut metrics = BTreeMap::new();
                for (i, bucket) in buckets.into_iter().enumerate().rev() {
                    for (name, v) in bucket {
                        if metrics.len() >= LIMIT && !metrics.contains_key(&name) {
                            continue;
                        }
                        let points = metrics
                            .entry(name)
                            .or_insert_with(|| vec![Value::Null; columns]);
                        points[i] = json!([v.sum / v.n as f64, v.peak, v.n]);
                    }
                }
                result[node] = json!({"format":format,"metrics":metrics});
            }
        }
        Ok(result)
    }
}

fn decode(raw: String) -> Result<Stats> {
    serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)
}

fn store(db: &Connection, row: &Reading, width: i64) -> Result<()> {
    let at = row.at / width * width;
    let key = params![row.scope, at, width, row.format];
    let mut get = db.prepare_cached(
        "SELECT stats FROM node_history WHERE scope=?1 AND at=?2 AND width=?3 AND format=?4",
    )?;
    let mut stats = get
        .query_row(key, |r| r.get(0))
        .optional()?
        .map(decode)
        .transpose()?
        .unwrap_or_default();
    merge(&mut stats, row.stats.clone());
    let body = serde_json::to_string(&stats).map_err(|_| Error::InvalidQuery)?;
    db.prepare_cached(
        "INSERT OR REPLACE INTO node_history(scope,at,width,format,stats) VALUES(?1,?2,?3,?4,?5)",
    )?
    .execute(params![row.scope, at, width, row.format, body])?;
    Ok(())
}

pub(super) fn write(db: &mut Connection, row: &Reading) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    store(&tx, row, MINUTE)?;
    tx.commit()
}

// Called in the same maintenance transaction as request compaction.
pub(super) fn compact(db: &Connection, clock: i64) -> Result<()> {
    let day = clock / DAY;
    db.execute("DELETE FROM node_history WHERE at<?1", [(day - 729) * DAY])?;
    for (from, to, cutoff) in [
        (MINUTE, HOUR, (clock / HOUR - 24) * HOUR),
        (HOUR, DAY, (day - 30) * DAY),
    ] {
        let mut query = db.prepare_cached(
            "SELECT rowid,scope,at,format,stats FROM node_history
          WHERE width=?1 AND at<?2 ORDER BY at LIMIT 256",
        )?;
        loop {
            let mut batch = BTreeMap::new();
            let mut ids = Vec::new();
            {
                let mut rows = query.query(params![from, cutoff])?;
                while let Some(row) = rows.next()? {
                    ids.push(row.get::<_, i64>(0)?);
                    let at = row.get::<_, i64>(2)? / to * to;
                    let key = (row.get::<_, String>(1)?, at, row.get::<_, String>(3)?);
                    merge(batch.entry(key).or_default(), decode(row.get(4)?)?);
                }
            }
            if ids.is_empty() {
                break;
            }
            for ((scope, at, format), stats) in batch {
                store(
                    db,
                    &Reading {
                        scope,
                        at,
                        format,
                        stats,
                    },
                    to,
                )?;
            }
            let mut remove = db.prepare_cached("DELETE FROM node_history WHERE rowid=?1")?;
            for id in ids {
                remove.execute([id])?;
            }
        }
    }
    Ok(())
}
