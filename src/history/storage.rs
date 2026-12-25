//! History schema v1. One aggregate per time interval and set of dimensions.
use super::{MAX_BYTES, now, timestamp};
use crate::rollup::{DIMENSIONS, Labels, Summary};
use rusqlite::{Connection, Error, OptionalExtension, Result, TransactionBehavior, params};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const MINUTE: i64 = 60_000;
pub(super) const HOUR: i64 = 60 * MINUTE;
pub(super) const DAY: i64 = 24 * HOUR;
pub(super) const MAX_ROWS: i64 = 50;
type Batch = BTreeMap<(i64, String), Summary>;

fn add(batch: &mut Batch, at: i64, row: &Value) {
    let labels = DIMENSIONS.map(|dim| row[dim].as_str().unwrap_or_default());
    let key = serde_json::to_string(&labels).expect("serializable labels");
    batch
        .entry((at / MINUTE * MINUTE, key))
        .or_default()
        .record(row);
}

fn store(db: &Connection, width: i64, batch: Batch) -> Result<()> {
    let mut get =
        db.prepare_cached("SELECT stats FROM rollups WHERE width=?1 AND at=?2 AND labels=?3")?;
    let mut put = db.prepare_cached(
        "INSERT INTO rollups(width,at,labels,stats) VALUES(?1,?2,?3,?4)
        ON CONFLICT(width,at,labels) DO UPDATE SET stats=excluded.stats",
    )?;
    for ((at, key), mut part) in batch {
        if let Some(raw) = get
            .query_row(params![width, at, key], |r| r.get::<_, String>(0))
            .optional()?
        {
            part.merge(&serde_json::from_str(&raw).map_err(|_| Error::InvalidQuery)?);
        }
        let body = serde_json::to_string(&part).map_err(|_| Error::InvalidQuery)?;
        put.execute(params![width, at, key, body])?;
    }
    Ok(())
}

// Merge only disjoint, closed intervals. Remove their inputs in the same
// transaction. Small pages bound memory even during the first v0 migration.
fn fold(db: &Connection, from: i64, to: i64, cutoff: i64) -> Result<()> {
    loop {
        let mut batch = Batch::new();
        let mut ids = Vec::new();
        {
            let mut query = db.prepare_cached(
                "SELECT rowid,at,labels,stats FROM rollups
                WHERE width=?1 AND at<?2 ORDER BY at LIMIT 256",
            )?;
            let mut rows = query.query(params![from, cutoff])?;
            while let Some(row) = rows.next()? {
                ids.push(row.get::<_, i64>(0)?);
                let original = row.get::<_, i64>(1)?;
                let at = original / to * to;
                let mut stats: Summary = serde_json::from_str(&row.get::<_, String>(3)?)
                    .map_err(|_| Error::InvalidQuery)?;
                if to == DAY {
                    stats
                        .hours
                        .insert(((original / HOUR) % 24) as u8, stats.totals.requests);
                }
                batch.entry((at, row.get(2)?)).or_default().merge(&stats);
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let mut remove = db.prepare_cached("DELETE FROM rollups WHERE rowid=?1")?;
        for id in ids {
            remove.execute([id])?;
        }
        store(db, to, batch)?;
    }
}

fn compact(db: &Connection, now: i64) -> Result<()> {
    let day = now / DAY;
    db.execute("DELETE FROM rollups WHERE at<?1", [(day - 729) * DAY])?;
    fold(db, MINUTE, HOUR, (now / HOUR - 24) * HOUR)?;
    fold(db, HOUR, DAY, (day - 30) * DAY)?;
    super::nodes::compact(db, now)
}

pub(super) fn existing(db: &Connection, target: Option<&str>) -> Result<(i64, bool, bool, bool)> {
    let target = target.map(|url| crate::hex(&hmac_sha256::Hash::hash(url.as_bytes())));
    db.query_row(
        "SELECT revision,local,otel,node_history FROM logging
         WHERE id=1 AND target IS ?1 AND (SELECT user_version FROM pragma_user_version)=1",
        [target],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

pub(super) fn initialize(
    db: &mut Connection,
    target: Option<&str>,
) -> Result<(i64, bool, bool, bool)> {
    // Persist only the destination fingerprint. A stale browser must not
    // authorize a different recipient, even on the first opt-in.
    let target = target.map(|url| {
        let mut hash = hmac_sha256::Hash::new();
        hash.update(url.as_bytes());
        crate::hex(&hash.finalize())
    });
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
    if version == 0 {
        tx.execute_batch(
            "CREATE TABLE rollups(
            width INTEGER NOT NULL,at INTEGER NOT NULL,labels TEXT NOT NULL,stats TEXT NOT NULL,
            UNIQUE(width,at,labels));
            CREATE INDEX rollups_at ON rollups(at);
            CREATE TABLE logging(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL,
                local INTEGER NOT NULL,otel INTEGER NOT NULL,target TEXT);",
        )?;
        tx.execute("INSERT INTO logging VALUES(1,1,0,0,?1)", [&target])?;
        let mut batch = Batch::new();
        {
            let mut query = tx.prepare("SELECT at,body FROM requests ORDER BY at")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let at = row.get::<_, i64>(0)?;
                let body: String = row.get(1)?;
                let event: Value = serde_json::from_str(&body).map_err(|_| Error::InvalidQuery)?;
                if body.len() > MAX_BYTES || timestamp(&event) != Some(at) {
                    return Err(Error::InvalidQuery);
                }
                add(&mut batch, at, &event);
                if batch.len() >= 256 {
                    store(&tx, MINUTE, std::mem::take(&mut batch))?;
                }
            }
        }
        store(&tx, MINUTE, batch)?;
        tx.execute_batch("DELETE FROM requests; PRAGMA user_version=1;")?;
    } else if version != 1 {
        return Err(Error::InvalidQuery);
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS catalogs(node TEXT PRIMARY KEY,ids TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS catalog_events(node TEXT,at INTEGER,kind TEXT,model TEXT,previous TEXT);
        CREATE INDEX IF NOT EXISTS event_node ON catalog_events(node);
        CREATE TABLE IF NOT EXISTS node_history(scope TEXT NOT NULL,at INTEGER NOT NULL,
            width INTEGER NOT NULL,format TEXT NOT NULL,stats TEXT NOT NULL,
            UNIQUE(scope,at,width,format));
        CREATE INDEX IF NOT EXISTS node_history_width ON node_history(width,at);
        CREATE TABLE IF NOT EXISTS uptime(first INTEGER PRIMARY KEY,last INTEGER);
        CREATE TABLE IF NOT EXISTS collector(first INTEGER PRIMARY KEY,last INTEGER,version INTEGER);
        CREATE TABLE IF NOT EXISTS losses(at INTEGER PRIMARY KEY,n INTEGER NOT NULL);")?;
    if !tx.column_exists(None, "logging", "node_history")? {
        tx.execute_batch("ALTER TABLE logging ADD COLUMN node_history INTEGER NOT NULL DEFAULT 0")?;
    }
    // Changing or removing a destination invalidates its previous consent.
    tx.execute(
        "UPDATE logging SET revision=revision+1,otel=0,target=?1
        WHERE target IS NOT ?1",
        [target],
    )?;
    let config: (i64, bool, bool, bool) = tx.query_row(
        "SELECT revision,local,otel,node_history FROM logging WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    prune(&tx, now(), config.1)?;
    compact(&tx, now())?;
    tx.commit()?;
    if version == 0 {
        checkpoint(db);
    }
    Ok(config)
}

fn checkpoint(db: &Connection) {
    // Concurrent readers can retain a WAL snapshot until they finish.
    let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
}

pub(super) fn configure(
    db: &mut Connection,
    rev: i64,
    local: bool,
    destination: Option<&str>,
    node_history: bool,
) -> Result<bool> {
    let tx = db.transaction()?;
    if tx.execute(
        "UPDATE logging SET revision=revision+1,local=?1,otel=?2,node_history=?4 WHERE revision=?3",
        params![local, destination.is_some(), rev, node_history],
    )? != 1
    {
        return Ok(false);
    }
    if !local {
        tx.execute("DELETE FROM requests", [])?;
    }
    tx.commit()?;
    if !local {
        checkpoint(db);
    }
    Ok(true)
}

fn prune(db: &Connection, now: i64, local: bool) -> Result<()> {
    db.execute("DELETE FROM uptime WHERE last<?1", [now - 730 * DAY])?;
    db.execute("DELETE FROM collector WHERE last<?1", [now - 730 * DAY])?;
    db.execute("DELETE FROM losses WHERE at<?1", [now - 730 * DAY])?;
    if local {
        db.execute(
            "DELETE FROM requests WHERE at<?1 OR rowid <=
            (SELECT rowid FROM requests ORDER BY rowid DESC LIMIT 1 OFFSET ?2)",
            params![now - DAY, MAX_ROWS],
        )?;
    } else {
        db.execute("DELETE FROM requests", [])?;
    }
    Ok(())
}

pub(super) fn write(
    db: &mut Connection,
    rows: &[super::Entry],
    local: bool,
    clock: i64,
    maintenance: bool,
) -> Result<()> {
    // Aggregate before taking the writer lock. Detail storage remains opt-in.
    let mut batch = Batch::new();
    for row in rows {
        add(&mut batch, row.at, row.value());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if local {
        let mut put = tx.prepare_cached("INSERT INTO requests(at,body) VALUES(?1,?2)")?;
        for row in rows {
            put.execute(params![row.at, row.body])?;
        }
    }
    store(&tx, MINUTE, batch)?;
    if local || maintenance {
        prune(&tx, clock, local)?;
    }
    if maintenance {
        compact(&tx, clock)?;
    }
    tx.commit()
}

pub(super) fn visit(
    db: &Connection,
    start: i64,
    end: i64,
    mut f: impl FnMut(i64, Labels, Summary),
) -> Result<()> {
    let mut q = db.prepare(
        "SELECT at,labels,stats,width FROM rollups WHERE at>=?1 AND at<?2 ORDER BY at DESC",
    )?;
    let mut rows = q.query(params![start, end])?;
    while let Some(row) = rows.next()? {
        let mut values: Vec<String> =
            serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| Error::InvalidQuery)?;
        // Dimensions are append-only. A draining or rolled-back worker
        // projects newer rows onto its known prefix, without rewriting them.
        if values.len() >= DIMENSIONS.len() {
            values.truncate(DIMENSIONS.len());
        } else if matches!(values.len(), 4 | 8 | 9) {
            values.resize_with(DIMENSIONS.len(), String::new);
        }
        let mut labels: Labels = values.try_into().map_err(|_| Error::InvalidQuery)?;
        if labels[8].is_empty() {
            labels[8] = "unknown".into();
        }
        let mut summary: Summary =
            serde_json::from_str(&row.get::<_, String>(2)?).map_err(|_| Error::InvalidQuery)?;
        let at: i64 = row.get(0)?;
        if row.get::<_, i64>(3)? < DAY {
            summary
                .hours
                .insert(((at / HOUR) % 24) as u8, summary.totals.requests);
        }
        f(at, labels, summary);
    }
    Ok(())
}
