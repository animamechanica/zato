//! Bounded background aggregation and separately authorized logging.
mod catalog;
mod nodes;
mod storage;
#[cfg(test)]
mod tests;
use crate::{
    otel::Exporter,
    rollup::{Labels, Summary},
};
use rusqlite::{Connection, Error, OpenFlags, Result, params};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::OpenOptions,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use storage::{DAY, HOUR, MAX_ROWS};

const MAX_BYTES: usize = 16 * 1024;
type Entry = (i64, Value);

enum Message {
    Flush(SyncSender<()>),
    Request(Entry),
    Node(nodes::Reading),
    Settings {
        revision: i64,
        local: bool,
        otel: bool,
        reply: SyncSender<Result<bool>>,
    },
}

#[derive(Default, Clone, Copy)]
struct Settings {
    revision: i64,
    local: bool,
}

#[derive(Clone)]
pub struct History {
    path: Arc<Path>,
    queue: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
    node_dropped: Arc<AtomicU64>,
    settings: Arc<RwLock<Settings>>,
    exporter: Option<Exporter>,
    #[cfg(unix)]
    file: Arc<std::sync::OnceLock<(u64, u64)>>,
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn timestamp(row: &Value) -> Option<i64> {
    if row["id"].as_str()?.is_empty() {
        return None;
    }
    row["at"].as_i64().filter(|v| *v >= 0)
}

impl History {
    pub fn open(path: PathBuf, exporter: Option<Exporter>) -> Self {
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
            exporter,
            settings: Arc::default(),
            dropped: Arc::default(),
            node_dropped: Arc::default(),
            #[cfg(unix)]
            file: Arc::default(),
        };

        if let Ok(mut db) = history.connect(true) {
            let target = history.exporter.as_ref().map(Exporter::destination);
            if let Ok((revision, local, otel)) = storage::initialize(&mut db, target) {
                let settings = history.settings.clone();
                let dropped = history.dropped.clone();
                let node_dropped = history.node_dropped.clone();
                let exporter = history.exporter.clone();
                *settings.write().unwrap() = Settings { revision, local };
                if let Some(e) = &exporter {
                    e.set_enabled(otel);
                }
                if thread::Builder::new()
                    .name("zato-history".into())
                    .spawn(move || {
                        worker(
                            db,
                            rx,
                            &settings,
                            &dropped,
                            &node_dropped,
                            exporter.as_ref(),
                        )
                    })
                    .is_err()
                {
                    *history.settings.write().unwrap() = Settings::default();
                    if let Some(e) = &history.exporter {
                        e.set_enabled(false);
                    }
                }
            }
        }
        history
    }

    pub fn record(&self, row: &Value) {
        if let Some(at) = timestamp(row)
            && row.to_string().len() <= MAX_BYTES
        {
            if let Some(e) = &self.exporter {
                e.record(row);
            }
            if self
                .queue
                .try_send(Message::Request((at, row.clone())))
                .is_ok()
            {
                return;
            }
        }
        self.dropped.fetch_add(1, Relaxed);
    }

    /// Wait for earlier local batches only. Never wait for the remote exporter.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (reply, rx) = sync_channel(1);
        let mut msg = Message::Flush(reply);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match self.queue.try_send(msg) {
                Ok(()) => {
                    return rx
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                        .is_ok();
                }
                Err(std::sync::mpsc::TrySendError::Full(pending))
                    if std::time::Instant::now() < deadline =>
                {
                    msg = pending;
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return false,
            }
        }
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    pub fn status(&self) -> Value {
        let config = self.settings.read().unwrap();
        let e = self.exporter.as_ref();
        json!({"available":config.revision!=0,"revision":config.revision,
            "local":config.local,"otel":e.is_some_and(Exporter::enabled),
            "destination":e.map(Exporter::destination),
            "sent":e.map_or(0,Exporter::sent),"dropped":e.map_or(0,Exporter::dropped),
            "failed_batches":e.map_or(0,Exporter::failed_batches),
            "stderr":crate::usage::stderr_enabled()})
    }

    pub fn configure(&self, revision: i64, local: bool, otel: bool) -> Result<bool> {
        if otel && self.exporter.is_none() {
            return Err(Error::InvalidQuery);
        }
        let (reply, rx) = sync_channel(1);
        self.queue
            .try_send(Message::Settings {
                revision,
                local,
                otel,
                reply,
            })
            .map_err(|_| Error::InvalidQuery)?;
        rx.recv().map_err(|_| Error::InvalidQuery)?
    }

    pub fn visit(&self, start: i64, end: i64, f: impl FnMut(i64, Labels, Summary)) -> Result<()> {
        if self.settings.read().unwrap().revision == 0 {
            return Err(Error::InvalidQuery);
        }
        storage::visit(&self.connect(false)?, start, end, f)
    }

    pub(crate) fn restore(&self) -> Result<VecDeque<Value>> {
        let mut rows_out = VecDeque::new();
        if self.settings.read().unwrap().local {
            let db = self.connect(false)?;
            let mut query = db.prepare(
                "SELECT at,body FROM requests WHERE at>=?1
                AND length(CAST(body AS BLOB))<=?2 ORDER BY rowid DESC LIMIT ?3",
            )?;
            let mut rows = query.query(params![now() - DAY, MAX_BYTES as i64, MAX_ROWS])?;
            while let Some(row) = rows.next()? {
                if let Ok(body) = serde_json::from_str::<Value>(&row.get::<_, String>(1)?)
                    && timestamp(&body) == Some(row.get(0)?)
                {
                    rows_out.push_back(body);
                }
            }
        }
        Ok(rows_out)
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
            db.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA secure_delete=ON")?;
        }
        Ok(db)
    }
}

fn worker(
    mut db: Connection,
    rx: Receiver<Message>,
    settings: &RwLock<Settings>,
    dropped: &AtomicU64,
    node_dropped: &AtomicU64,
    exporter: Option<&Exporter>,
) {
    let mut hour = now() / HOUR;
    let mut first = now();
    let mut last = first;
    let mut lost = dropped.load(Relaxed);
    let mut batch = Vec::with_capacity(128);
    loop {
        let mut change = None;
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Message::Request(row)) => batch.push(row),
            Ok(msg) => change = Some(msg),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // Consent changes are barriers. A batch cannot cross one.
        while change.is_none() && batch.len() < 128 {
            match rx.try_recv() {
                Ok(Message::Request(row)) => batch.push(row),
                Ok(msg) => change = Some(msg),
                Err(_) => break,
            }
        }
        let clock = now();
        let maintenance = clock / HOUR != hour;
        let node_only = matches!(change, Some(Message::Node(_)));
        if !batch.is_empty() || maintenance || !node_only {
            let config = *settings.read().unwrap();
            if storage::write(&mut db, &batch, config.local, clock, maintenance).is_err() {
                dropped.fetch_add(batch.len() as u64, Relaxed);
            } else {
                hour = clock / HOUR;
            }
        }
        let losses = dropped.load(Relaxed);
        if clock - last > 60_000 || clock < last || losses != lost {
            first = clock;
            lost = losses;
        }
        if (clock - last >= 20_000 || (change.is_some() && !node_only) || first > last)
            && db
                .execute(
                    "INSERT OR REPLACE INTO uptime(first,last) VALUES(?1,?2)",
                    [first, clock],
                )
                .is_ok()
        {
            last = clock;
        }
        batch.clear();
        if let Some(Message::Node(row)) = &change
            && nodes::write(&mut db, row).is_err()
        {
            node_dropped.fetch_add(1, Relaxed);
        }
        if let Some(Message::Flush(reply)) = &change {
            let _ = reply.send(());
        }
        if let Some(Message::Settings {
            revision,
            local,
            otel,
            reply,
        }) = change
        {
            let destination = exporter.filter(|_| otel).map(Exporter::destination);
            let result = storage::configure(&mut db, revision, local, destination);
            if matches!(result, Ok(true)) {
                let mut status = settings.write().unwrap();
                if let Some(e) = exporter {
                    e.set_enabled(otel);
                }
                *status = Settings {
                    revision: revision + 1,
                    local,
                };
            }
            let _ = reply.send(result);
        }
    }
}
