//! Both backup and restore publish a checked snapshot under a fresh name.
//! No overwrite of running databases or reuse of abandoned SQLite sidecars.
use super::Store;
use rusqlite::{
    Connection,
    backup::{Backup, StepResult},
};
use serde_json::{Value, json};
use std::{
    error::Error,
    fs::{self, OpenOptions},
    path::Path,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn copy(source: &Connection, target: &mut Connection) -> Result<()> {
    let backup = Backup::new(source, target)?;
    let start = Instant::now();
    loop {
        match backup.step(256)? {
            StepResult::Done => return Ok(()),
            StepResult::More => (),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
        if start.elapsed() >= Duration::from_secs(30) {
            return Err("snapshot timed out".into());
        }
    }
}

fn verify(db: &Connection) -> Result<Value> {
    let check: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let fk: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |r| r.get(0),
    )?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if check != "ok" || fk || version != 1 {
        return Err("invalid control snapshot".into());
    }
    let revoked: i64 = db.query_row(
        "SELECT count(*) FROM api_keys WHERE revoked_at IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let (revision, digest): (Option<i64>, Option<String>) = db.query_row(
        "SELECT a.activation,c.digest FROM operator o
        LEFT JOIN active_config a USING(singleton)
        LEFT JOIN config_revisions c USING(revision_id) WHERE o.singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(json!({"revision":revision,"digest":digest,"revoked":revoked}))
}

impl Store {
    pub fn snapshot(&self, destination: &Path) -> Result<Value> {
        let source = self.open(false)?;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut path = destination.as_os_str().to_owned();
            path.push(suffix);
            if Path::new(&path).try_exists()? || Path::new(&path).is_symlink() {
                return Err("choose a new path without existing files or journals".into());
            }
        }
        let tmp = destination.with_file_name(format!(".zato-{}.tmp", uuid::Uuid::new_v4()));
        let mut create = OpenOptions::new();
        create.create_new(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut create, 0o600);
        let file = create.open(&tmp)?;
        let result = (|| -> Result<Value> {
            let mut db = Connection::open(&tmp)?;
            db.execute_batch("PRAGMA trusted_schema=OFF;")?;
            copy(&source, &mut db)?;
            db.execute_batch("PRAGMA journal_mode=WAL;")?;
            let report = verify(&db)?;
            db.close().map_err(|(_, e)| e)?;
            file.sync_all()?;
            // Atomic create-if-absent in the same directory.
            fs::hard_link(&tmp, destination)?;
            Ok(report)
        })();
        fs::remove_file(tmp)?;
        result
    }
}
