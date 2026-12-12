//! Best-effort analytics. Only sanitized request summaries enter this queue.
use rusqlite::{Connection, Error, OpenFlags, Result, params};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const RETENTION_MS: i64 = 30 * 24 * 3600 * 1000;
const MAX_ROWS: i64 = 100_000;
const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone)]
pub struct History {
    path: Arc<Path>,
    queue: SyncSender<(i64, String)>,
    dropped: Arc<AtomicU64>,
    #[cfg(unix)]
    file: Arc<std::sync::OnceLock<(u64, u64)>>,
}

fn cutoff() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    now.as_millis() as i64 - RETENTION_MS
}

fn timestamp(row: &Value) -> Option<i64> {
    if row["id"].as_str()?.is_empty() {
        return None;
    }
    row["at"].as_i64().filter(|at| *at >= 0)
}

impl History {
    pub fn open(path: PathBuf) -> Self {
        // SQLite NOFOLLOW checks ancestors too. Resolve aliases such as
        // macOS /var but never follow a link at the database name itself.
        let path = path
            .parent()
            .and_then(|dir| dir.canonicalize().ok())
            .zip(path.file_name())
            .map(|(parent, name)| parent.join(name))
            .unwrap_or(path);
        let (queue, rx) = sync_channel(1024);
        let history = Self {
            path: path.into(),
            queue,
            dropped: Arc::default(),
            #[cfg(unix)]
            file: Arc::default(),
        };
        // A failed open or thread start disconnects the queue. The request
        // path then counts drops in exactly the same way as for a full queue.
        if let Ok(mut db) = history.connect(true) {
            let dropped = history.dropped.clone();
            let _ = thread::Builder::new()
                .name("zato-history".into())
                .spawn(move || {
                    let mut batch = Vec::with_capacity(128);
                    loop {
                        if write(&mut db, &batch).is_err() {
                            dropped.fetch_add(batch.len() as u64, Relaxed);
                        }
                        batch.clear();
                        match rx.recv_timeout(Duration::from_secs(3600)) {
                            Ok(row) => batch.push(row),
                            Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => continue, // prune while idle
                        }
                        batch.extend(rx.try_iter().take(127));
                    }
                });
        }
        history
    }

    pub fn record(&self, row: &Value) {
        if let Some(at) = timestamp(row) {
            let body = row.to_string();
            if body.len() <= MAX_BYTES && self.queue.try_send((at, body)).is_ok() {
                return;
            }
        }
        self.dropped.fetch_add(1, Relaxed);
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    pub fn visit(&self, since_ms: u64, mut f: impl FnMut(Value)) -> Result<()> {
        let Ok(since) = i64::try_from(since_ms) else {
            return Ok(());
        };
        let db = self.connect(false)?;
        let mut stmt = db.prepare(
            "SELECT at, body FROM requests WHERE at >= ?1 AND length(CAST(body AS BLOB)) <= ?3
             ORDER BY at DESC, rowid DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![since.max(cutoff()), MAX_ROWS, MAX_BYTES as i64])?;
        while let Some(row) = rows.next()? {
            if let Ok(at) = row.get::<_, i64>(0)
                && let Ok(raw) = row.get::<_, String>(1)
                && let Ok(value) = serde_json::from_str::<Value>(&raw)
                && timestamp(&value) == Some(at)
            {
                f(value);
            }
        }
        Ok(())
    }

    fn connect(&self, writer: bool) -> Result<Connection> {
        let path = self.path.as_ref();
        let invalid = || Error::InvalidPath(path.to_owned());
        if writer && !path.exists() {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(path).map_err(|_| invalid())?;
        }
        let meta = path.symlink_metadata().map_err(|_| invalid())?;
        if !meta.is_file() {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let id = (meta.dev(), meta.ino());
            if meta.mode() & 0o077 != 0 || meta.nlink() != 1 || self.file.get_or_init(|| id) != &id
            {
                return Err(invalid());
            }
        }
        let access = if writer {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        db.busy_timeout(Duration::from_millis(250))?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        if writer && meta.len() == 0 {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE requests(at INTEGER NOT NULL, body TEXT NOT NULL);
                 CREATE INDEX requests_at ON requests(at);
                 PRAGMA application_id=0x5A415448;
                 COMMIT;",
            )?;
        }
        if db.query_row("PRAGMA application_id", [], |r| r.get::<_, u32>(0))? != 0x5A415448 {
            return Err(invalid());
        }
        if writer {
            let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            if mode != "wal" {
                return Err(invalid());
            }
            db.execute_batch("PRAGMA synchronous=NORMAL")?;
        }
        Ok(db)
    }
}

fn write(db: &mut Connection, batch: &[(i64, String)]) -> Result<()> {
    let tx = db.transaction()?;
    {
        let mut insert = tx.prepare("INSERT INTO requests(at,body) VALUES(?1,?2)")?;
        for (at, body) in batch {
            insert.execute(params![at, body])?;
        }
    }
    // Append-only rowids avoid scanning the full window to enforce its cap.
    tx.execute(
        "DELETE FROM requests WHERE rowid <= (SELECT max(rowid) FROM requests) - ?1",
        [MAX_ROWS],
    )?;
    tx.execute("DELETE FROM requests WHERE at < ?1", [cutoff()])?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, time::Instant};

    fn rows(history: &History, since: u64) -> Vec<Value> {
        let mut result = vec![];
        history.visit(since, |row| result.push(row)).unwrap();
        result
    }

    #[test]
    fn recorded_once_across_reopen_and_filtered_by_time() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.db");
        let history = History::open(path.clone());
        let now = (cutoff() + RETENTION_MS) as u64;
        let older = json!({"at": now-1000, "id":"a"});
        let recent = json!({"at": now, "id":"b", "usage":{"prompt_tokens":12}});
        history.record(&older);
        history.clone().record(&recent);
        let start = Instant::now();
        while rows(&history, 0).len() != 2 {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(history.dropped(), 0);
        history.record(&json!({"at": now, "id": "too-big", "data":"x".repeat(MAX_BYTES)}));
        assert_eq!(history.dropped(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        }
        drop(history);
        let reopened = History::open(path);
        assert_eq!(rows(&reopened, now), vec![recent.clone()]);
        assert_eq!(rows(&reopened, 0), vec![recent, older]);
        let reader = reopened.connect(false).unwrap();
        assert!(reader.execute("DELETE FROM requests", []).is_err());
    }

    #[test]
    fn prunes_expired_and_over_capacity_in_one_batch() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE requests(at INTEGER, body TEXT);")
            .unwrap();
        let now = cutoff() + RETENTION_MS;
        db.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < ?1)
             INSERT INTO requests(at,body) SELECT ?2, 'old' FROM n",
            params![MAX_ROWS, now],
        )
        .unwrap();
        write(&mut db, &[(now, "new".into())]).unwrap();
        let size = |db: &Connection| {
            db.query_row("SELECT count(*),min(rowid) FROM requests", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })
            .unwrap()
        };
        assert_eq!(size(&db), (MAX_ROWS, 2));
        db.execute("UPDATE requests SET at=?1 WHERE rowid=2", [cutoff() - 1])
            .unwrap();
        write(&mut db, &[]).unwrap();
        assert_eq!(size(&db), (MAX_ROWS - 1, 3));
    }

    #[test]
    fn failed_open_drops_without_touching_unrelated_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("invalid.db");
        fs::write(&path, "broken").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let history = History::open(path.clone());
        history.record(&json!({"at":cutoff()+1000, "id":"n"}));
        assert_eq!(history.dropped(), 1);
        assert!(history.visit(0, |_| panic!()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"broken");
    }

    #[test]
    fn skips_corrupt_rows_and_rejects_foreign_database() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.db");
        let history = History::open(path.clone());
        let db = history.connect(true).unwrap();
        let now = cutoff() + RETENTION_MS;
        let expected = json!({"at": now, "id": "ok"});
        db.execute(
            "INSERT INTO requests VALUES (?1,'{'), (?1,?2), (?1,?3)",
            params![
                now,
                expected.to_string(),
                json!({"at":now-1,"id":"bad"}).to_string()
            ],
        )
        .unwrap();
        assert_eq!(rows(&history, 0), vec![expected]);
        db.execute_batch("PRAGMA application_id=0").unwrap();
        let other = History::open(path);
        assert!(other.visit(0, |_| panic!()).is_err());
    }
}
