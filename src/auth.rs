//! Local SQLite control state. One short transaction per check or mutation.
//! Callers never hold a connection during network I/O. There is no positive
//! credential cache: an unavailable store fails closed immediately.
mod backup;
pub mod jobs;
mod publication;
mod spaces;
pub use publication::Publication;
mod tenants;

use crate::{hex, registry::Bundle, selection::Policy};
use hmac_sha256::{HMAC, Hash};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

#[derive(Debug, PartialEq)]
pub enum Error {
    Conflict,
    SpaceConflict,
    Invalid,
    UnknownKey,
    Denied,
    Unavailable,
    AlreadyInitialized,
    StaleSidecars,
    JobHidden,
    JobConflict,
    JobLimit,
}
type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SpaceConflict => "embedding space changed",
            Self::Conflict => "configuration changed",
            Self::Invalid => "invalid input",
            Self::UnknownKey => "unknown or inactive key",
            Self::Denied => "invalid credential",
            Self::Unavailable => "control store unavailable or master key mismatch",
            Self::AlreadyInitialized => "operator already exists",
            Self::StaleSidecars => "choose a new path without existing history or journals",
            Self::JobHidden => "job not found",
            Self::JobLimit => "daily music limit",
            Self::JobConflict => "conflicting job binding",
        })
    }
}
impl std::error::Error for Error {}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    master: Arc<str>,
    master_check: [u8; 32],
    // Only immutable policy documents. No tokens, key IDs or authorization decisions.
    policies: Arc<std::sync::Mutex<Policies>>,
    // Bound SQLite workers even when clients disconnect during a write.
    workers: Arc<Semaphore>,
    // Keep handles, never identities or authorization results. Only reuse a
    // handle where the backing file can be identified across path changes.
    #[cfg(unix)]
    readers: Arc<std::sync::Mutex<Vec<Connection>>>,
    #[cfg(unix)]
    file: Arc<std::sync::OnceLock<(u64, u64)>>,
}

type Policies = BTreeMap<[u8; 32], Arc<Policy>>;

#[derive(PartialEq)]
pub struct Identity {
    pub expires_at: Option<i64>,
    pub tenant_id: String,
    pub key_id: String,
    pub policy: Arc<Policy>,
}

/// Runtime overrides travel with each audit revision, never in the certified bundle.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Activation {
    pub drained: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub credentials: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, NodeSettings>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub discovery: BTreeMap<String, DiscoveryMode>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reserve_for: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_digest: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiscoveryMode {
    #[default]
    Manual,
    Notify,
    Auto,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSettings {
    pub name: String,
    pub max_inflight: usize,
    pub timeout_secs: u64,
}

impl NodeSettings {
    pub const DEFAULT_TIMEOUT: u64 = 30;
    pub const MAX_TIMEOUT: u64 = 90;

    pub fn valid(&self, max_allowed: usize) -> bool {
        self.name.chars().count() <= 80
            && !self.name.chars().any(char::is_control)
            && (1..=max_allowed).contains(&self.max_inflight)
            && (1..=Self::MAX_TIMEOUT).contains(&self.timeout_secs)
    }
}

pub enum Mutation {
    Publish(Publication),
    Sync(Publication),
    Discovery(String),
    Credential(String),
    Activate,
    Drain(String, String),
    Settings(String, String),
    Group(String, String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    #[serde(default)]
    pub new_tenant: Option<bool>,
    pub tenant_id: String,
    pub policy: Policy,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub expires_at: Option<i64>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KeySettings {
    pub policy: Policy,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub expires_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditKey {
    pub previous: KeySettings,
    pub settings: KeySettings,
    pub reason: String,
}

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_secs() as i64)
}

fn mint(kind: &str) -> Result<(String, String)> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| Error::Unavailable)?;
    let id = format!("{kind}_{}", uuid::Uuid::new_v4().simple());
    let bearer = format!("{id}.{}", hex(&random));
    Ok((id, bearer))
}

fn audit(db: &Connection, actor: &str, action: &str, id: &str, details: Value) -> Result<i64> {
    db.execute(
        "INSERT INTO audit_events(occurred_at,actor_id,action,target_id,details_json)
        VALUES(?1,?2,?3,?4,?5)",
        params![now()?, actor, action, id, details.to_string()],
    )?;
    Ok(db.last_insert_rowid())
}

// Do not follow dangling links or treat inaccessible paths as empty.
fn sqlite_files_present(path: &Path) -> io::Result<bool> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(name) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

impl Store {
    pub fn node_path(&self) -> PathBuf {
        self.path.with_added_extension("nodes")
    }
    pub fn gateway_id(&self) -> Result<uuid::Uuid> {
        let db = self.open(false)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS gateway_identity(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1), id TEXT NOT NULL)",
        )?;
        db.execute(
            "INSERT OR IGNORE INTO gateway_identity VALUES(1,?1)",
            [uuid::Uuid::new_v4().to_string()],
        )?;
        Self::read_gateway_id(&db)
    }

    pub fn existing_gateway_id(&self) -> Result<uuid::Uuid> {
        Self::read_gateway_id(&self.open(false)?)
    }

    fn read_gateway_id(db: &Connection) -> Result<uuid::Uuid> {
        let id: String = db.query_row(
            "SELECT id FROM gateway_identity WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        id.parse().map_err(|_| Error::Unavailable)
    }

    pub async fn issued_here(&self, id: String) -> Result<bool> {
        self.run(false, move |db, _| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM api_keys WHERE key_id=?1)",
                [id],
                |r| r.get(0),
            )?)
        })
        .await
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn history_path(&self) -> PathBuf {
        self.path.with_added_extension("history.db")
    }

    // Alternative names for the control file would bypass both siblings.
    fn check_control_path(&self) -> io::Result<()> {
        let control = self.path.symlink_metadata()?;
        if !control.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "expected a regular control database",
            ));
        }
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&control) != 1 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "control database has hard links",
            ));
        }
        Ok(())
    }

    // Keep this file in place between runs. Unlinking a locked inode can let
    // another process acquire a new lock under the same name.
    pub fn lock_server(&self) -> std::result::Result<File, Box<dyn std::error::Error>> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        self.check_control_path()?;
        let path = self.path.with_added_extension("serve.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if !path.symlink_metadata()?.is_file() {
                    return Err("unsafe serve lock file".into());
                }
                options.create_new(false).open(&path)?
            }
            Err(e) => return Err(e.into()),
        };
        self.verify_lock(file)
    }

    pub fn verify_lock(&self, file: File) -> std::result::Result<File, Box<dyn std::error::Error>> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        self.check_control_path()?;
        let path = self.path.with_added_extension("serve.lock");
        match file.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => {
                return Err("another zato serve process owns this control database".into());
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != 0 {
            return Err("unsafe serve lock file".into());
        }
        #[cfg(unix)]
        {
            let opened = file.metadata()?;
            if meta.mode() & 0o077 != 0
                || meta.nlink() != 1
                || (meta.dev(), meta.ino()) != (opened.dev(), opened.ino())
            {
                return Err("unsafe serve lock file".into());
            }
        }
        Ok(file)
    }

    pub fn new(path: PathBuf, master: String) -> std::result::Result<Self, &'static str> {
        if master.len() != 64 || !master.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("ZATO_MASTER_KEY must be 32 random bytes in hex");
        }
        Ok(Self {
            path,
            master_check: HMAC::mac(b"zato/master/v1", master.as_bytes()),
            master: master.into(),
            policies: Default::default(),
            workers: Arc::new(Semaphore::new(4)),
            #[cfg(unix)]
            readers: Default::default(),
            #[cfg(unix)]
            file: Default::default(),
        })
    }

    fn mac(&self, token: &str) -> [u8; 32] {
        HMAC::mac(token.as_bytes(), self.master.as_bytes())
    }

    fn open(&self, create: bool) -> Result<Connection> {
        let db = self.connect(create)?;
        if !create {
            self.check_master(&db)?;
        }
        Ok(db)
    }

    fn connect(&self, create: bool) -> Result<Connection> {
        #[cfg(unix)]
        if !create {
            self.check_file()?;
        }
        let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        if create {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let db = Connection::open_with_flags(&self.path, flags)?;
        db.busy_timeout(Duration::from_millis(300))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
        Ok(db)
    }

    fn check_master(&self, db: &Connection) -> Result<()> {
        let check: Vec<u8> = db.query_row(
            "SELECT master_check FROM operator WHERE singleton=1",
            [],
            |r| r.get(0),
        )?;
        self.verify_master(&check)
    }

    fn verify_master(&self, check: &[u8]) -> Result<()> {
        if !bool::from(check.ct_eq(&self.master_check)) {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    #[cfg(unix)]
    fn check_file(&self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = self.path.metadata().map_err(|_| Error::Unavailable)?;
        let file = (meta.dev(), meta.ino());
        if self.file.get_or_init(|| file) != &file {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    // Only the local CLI can bootstrap or rotate the operator.
    pub fn operator_key(&self, rotate: bool) -> Result<Value> {
        if !rotate {
            let missing = match self.check_control_path() {
                Ok(()) => false,
                Err(e) if e.kind() == ErrorKind::NotFound => true,
                Err(_) => return Err(Error::Unavailable),
            };
            let present = |path: &Path| sqlite_files_present(path).map_err(|_| Error::Unavailable);
            if present(&self.history_path())? || (missing && present(&self.path)?) {
                return Err(Error::StaleSidecars);
            }
        }
        let mut db = self.open(!rotate)?;
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(Error::Unavailable);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        match version {
            0 if !rotate => tx.execute_batch(include_str!("../migrations/001-core.sql"))?,
            1 if !rotate => return Err(Error::AlreadyInitialized),
            1 => (),
            _ => return Err(Error::Unavailable),
        }
        let (id, secret) = mint("op")?;
        tx.execute(
            "INSERT INTO operator(singleton,key_id,verifier,master_check) VALUES(1,?1,?2,?3)
           ON CONFLICT(singleton) DO UPDATE SET key_id=excluded.key_id,verifier=excluded.verifier",
            params![id, self.mac(&secret), self.master_check],
        )?;
        audit(
            &tx,
            "local",
            if rotate {
                "operator.rotate"
            } else {
                "operator.bootstrap"
            },
            &id,
            json!({}),
        )?;
        tx.commit()?;
        Ok(json!({"key_id":id,"secret":secret}))
    }

    pub fn committed(&self) -> Result<Option<(String, Vec<String>)>> {
        Ok(self
            .committed_state()?
            .map(|(digest, _, state)| (digest, state.drained)))
    }

    /// Small operator-facing timeline. Never expose audit reasons or secrets.
    pub fn timeline(&self, from: i64, until: i64, node: Option<&str>) -> Result<Vec<Value>> {
        let db = self.open(false)?;
        let mut stmt=db.prepare(
            "SELECT event_id, occurred_at, action, json_extract(details_json,'$.id'),
             json_extract(details_json,'$.settings')
             FROM audit_events WHERE occurred_at>=?1 AND occurred_at<?2
             AND action IN ('config.activate','config.sync','deployment.settings','deployment.drain')
             AND (?3 IS NULL OR action LIKE 'config.%' OR json_extract(details_json,'$.id')=?3)
             ORDER BY event_id DESC LIMIT 201")?;
        let mut events = Vec::new();
        let mut rows = stmt.query(params![from / 1000, until / 1000, node])?;
        while let Some(row) = rows.next()? {
            let id = row.get::<_, Option<String>>(3)?;
            let settings = row
                .get::<_, Option<String>>(4)?
                .and_then(|v| serde_json::from_str::<Value>(&v).ok());
            let limits = id.as_ref().and_then(|key| settings.as_ref()?.get(key));
            events.push(
                json!({"revision":row.get::<_,i64>(0)?,"at":row.get::<_,i64>(1)?*1000,
                "action":row.get::<_,String>(2)?,"node":id,
                "max_inflight":limits.and_then(|v|v.get("max_inflight")),
                "timeout_secs":limits.and_then(|v|v.get("timeout_secs"))}),
            );
        }
        Ok(events)
    }

    pub fn committed_state(&self) -> Result<Option<(String, i64, Activation)>> {
        let db = self.open(false)?;
        let row: Option<(String, i64, String)> = db
            .query_row(
                "SELECT digest, activation, details_json FROM active_config
             JOIN config_revisions USING(revision_id)
             JOIN audit_events ON event_id=activation WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        row.map(|(digest, revision, details)| {
            let state = serde_json::from_str(&details).map_err(|_| Error::Unavailable)?;
            Ok((digest, revision, state))
        })
        .transpose()
    }

    /// Only bootstrap can choose a bundle without a compare-and-swap.
    pub fn startup(&self, bundle: &Bundle) -> Result<i64> {
        let mut db = self.open(false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        spaces::check(&tx, bundle)?;
        tx.execute_batch(include_str!("../migrations/002-jobs.sql"))?;
        tx.execute_batch(include_str!("../migrations/003-console.sql"))?;
        let previous = tx
            .query_row(
                "SELECT activation FROM active_config JOIN config_revisions
          USING(revision_id) WHERE digest=?1",
                [&bundle.digest],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(revision) = previous {
            tx.commit()?;
            return Ok(revision);
        }
        if tx.query_row("SELECT count(*) FROM active_config", [], |row| {
            row.get::<_, i64>(0)
        })? != 0
        {
            return Err(Error::Conflict);
        }
        let stamp = now()?;
        tx.execute(
            "INSERT INTO config_revisions(digest,document_json,created_at,created_by)
            VALUES(?1,?2,?3,'local') ON CONFLICT(digest) DO NOTHING",
            params![bundle.digest, bundle.document.to_string(), stamp],
        )?;
        let revision = audit(&tx, "local", "config.startup", &bundle.digest, json!({}))?;
        tx.execute(
            "INSERT OR REPLACE INTO active_config(singleton,revision_id,activated_at,activation)
            VALUES(1,(SELECT revision_id FROM config_revisions WHERE digest=?1),?2,?3)",
            params![bundle.digest, stamp, revision],
        )?;
        tx.commit()?;
        Ok(revision)
    }

    pub async fn activate(
        &self,
        operator: String,
        expected: i64,
        bundle: Arc<Bundle>,
        drained: Vec<String>,
        drain: Option<(String, String)>,
    ) -> Result<i64> {
        let state = Activation {
            drained,
            ..Default::default()
        };
        let change = match drain {
            Some((id, reason)) => Mutation::Drain(id, reason),
            None => Mutation::Activate,
        };
        self.activate_state(operator, expected, bundle, state, change)
            .await
    }

    pub async fn activate_state(
        &self,
        operator: String,
        expected: i64,
        bundle: Arc<Bundle>,
        state: Activation,
        change: Mutation,
    ) -> Result<i64> {
        self.run(true, move |db, s| {
            let automatic = matches!(change, Mutation::Sync(_));
            let actor = if automatic {
                publication::check_sync(db, &bundle, &state)?;
                "model-sync".to_owned()
            } else {
                s.operator(db, &operator)?
            };
            let stamp = now()?;
            spaces::check(db, &bundle)?;
            let mut details = json!(state);
            let action = match change {
                Mutation::Credential(id) => {
                    details["id"] = id.into();
                    "deployment.credential"
                }
                Mutation::Discovery(id) => {
                    details["id"] = id.into();
                    "deployment.discovery"
                }
                Mutation::Publish(plan) | Mutation::Sync(plan) => {
                    let report = plan.report(db, &bundle, expected)?;
                    if automatic && (report["required"] == true || report["changes"] != json!([])) {
                        return Err(Error::Conflict);
                    }
                    if (report["required"] == true || plan.confirmation.is_some())
                        && plan.confirmation.as_deref() != report["confirmation"].as_str()
                    {
                        return Err(Error::Conflict);
                    }
                    details["publication"] =
                        json!({"resets":plan.resets,"confirmation":report["confirmation"]});
                    if automatic {
                        "config.sync"
                    } else {
                        "config.activate"
                    }
                }
                Mutation::Activate => "config.activate",
                Mutation::Drain(id, reason) => {
                    details["id"] = id.into();
                    details["reason"] = reason.into();
                    "deployment.drain"
                }
                Mutation::Settings(id, reason) => {
                    details["id"] = id.into();
                    details["reason"] = reason.into();
                    "deployment.settings"
                }
                Mutation::Group(id, reason) => {
                    details["id"] = id.into();
                    details["reason"] = reason.into();
                    "group.settings"
                }
            };
            db.execute(
                "INSERT INTO config_revisions(digest,document_json,created_at,created_by)
                VALUES(?1,?2,?3,?4) ON CONFLICT(digest) DO NOTHING",
                params![bundle.digest, bundle.document.to_string(), stamp, actor],
            )?;
            let revision = audit(db, &actor, action, &bundle.digest, details)?;
            let changed = db.execute(
                "UPDATE active_config SET
                revision_id=(SELECT revision_id FROM config_revisions WHERE digest=?1),
                activated_at=?2, activation=?3 WHERE singleton=1 AND activation=?4",
                params![bundle.digest, stamp, revision, expected],
            )?;
            if changed != 1 {
                return Err(Error::Conflict);
            }
            Ok(revision)
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        write: bool,
        action: impl FnOnce(&Connection, &Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.worker(write, move |db, store| {
            let behavior = if write {
                TransactionBehavior::Immediate
            } else {
                TransactionBehavior::Deferred
            };
            let tx = db.transaction_with_behavior(behavior)?;
            store.check_master(&tx)?;
            let result = action(&tx, store)?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    async fn worker<T: Send + 'static>(
        &self,
        write: bool,
        action: impl FnOnce(&mut Connection, &Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.clone();
        let slot = store
            .workers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Unavailable)?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            #[cfg(unix)]
            if !write {
                let cached = store.readers.lock().unwrap().pop();
                let mut reader = match cached {
                    Some(db) => {
                        store.check_file()?;
                        db
                    }
                    None => store.connect(false)?,
                };
                let result = action(&mut reader, &store);
                if reader.is_autocommit() && !matches!(result, Err(Error::Unavailable)) {
                    store.readers.lock().unwrap().push(reader);
                }
                return result;
            }
            action(&mut store.connect(false)?, &store)
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }

    fn operator(&self, db: &Connection, token: &str) -> Result<String> {
        let row = |r: &rusqlite::Row<'_>| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?));
        let (id, mac) = if token.starts_with("zs_") {
            let (session, _) = token.split_once('.').ok_or(Error::Denied)?;
            // Rotation invalidates all sessions, including in an already running gateway.
            db.query_row(
                "SELECT o.key_id,s.verifier FROM operator o
                 JOIN console_sessions s ON o.key_id=s.operator_id
                 WHERE s.session_id=?1 AND s.expires_at>?2",
                params![session, now()?],
                row,
            )
            .optional()?
            .ok_or(Error::Denied)?
        } else {
            db.query_row(
                "SELECT key_id,verifier FROM operator WHERE singleton=1",
                [],
                row,
            )?
        };
        if !bool::from(mac.ct_eq(&self.mac(token))) {
            return Err(Error::Denied);
        }
        Ok(id)
    }

    pub async fn check_operator(&self, token: String) -> Result<()> {
        self.run(false, move |db, s| s.operator(db, &token).map(|_| ()))
            .await
    }

    pub async fn remember_operator(&self, token: String) -> Result<Value> {
        // A saved session cannot extend its own lifetime.
        if !token.starts_with("op_") {
            return Err(Error::Denied);
        }
        self.run(true, move |db, s| {
            let operator = s.operator(db, &token)?;
            let now = now()?;
            let expires_at = now + 30 * 86400;
            let (id, session) = mint("zs")?;
            db.execute(
                "DELETE FROM console_sessions WHERE expires_at<=?1 OR operator_id<>?2",
                params![now, operator],
            )?;
            db.execute(
                "INSERT INTO console_sessions(session_id,operator_id,verifier,expires_at)
                 VALUES(?1,?2,?3,?4)",
                params![id, operator, s.mac(&session), expires_at],
            )?;
            Ok(json!({"session":session,"expires_at":expires_at}))
        })
        .await
    }

    pub async fn forget_operator(&self, token: String) -> Result<()> {
        self.run(true, move |db, s| {
            s.operator(db, &token)?;
            let (id, _) = token
                .split_once('.')
                .filter(|_| token.starts_with("zs_"))
                .ok_or(Error::Invalid)?;
            db.execute("DELETE FROM console_sessions WHERE session_id=?1", [id])?;
            Ok(())
        })
        .await
    }

    /// Operator display only. Exclude verifiers and inactive grants in SQL.
    pub async fn active_grants(&self, operator: String) -> Result<Vec<Value>> {
        self.run(false, move |db, store| {
            store.operator(db, &operator)?;
            let mut query = db.prepare(
                "SELECT key_id,tenant_id,policy_json,expires_at
                 FROM api_keys JOIN tenants USING(tenant_id)
                 WHERE enabled=1 AND revoked_at IS NULL
                 AND (expires_at IS NULL OR expires_at>?1)
                 ORDER BY api_keys.rowid DESC LIMIT 101",
            )?;
            let mut rows = query.query([now()?])?;
            let mut grants = Vec::new();
            while let Some(row) = rows.next()? {
                let policy: Policy = serde_json::from_str(&row.get::<_, String>(2)?)
                    .map_err(|_| Error::Unavailable)?;
                grants.push(json!({
                    "id":row.get::<_, String>(0)?, "tenant":row.get::<_, String>(1)?,
                    "expires":row.get::<_, Option<i64>>(3)?, "policy":policy
                }));
            }
            Ok(grants)
        })
        .await
    }

    pub async fn ready(&self) -> Result<()> {
        self.run(false, |db, _| {
            db.query_row(
                "SELECT activation FROM active_config WHERE singleton=1",
                [],
                |_| Ok(()),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn issue(&self, operator: String, grant: Grant) -> Result<Value> {
        let tenant = grant.tenant_id;
        if tenant.is_empty()
            || tenant.len() > 128
            || !tenant
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !grant.policy.valid()
        {
            return Err(Error::Invalid);
        }
        self.run(true, move |db, s| {
            let actor = s.operator(db, &operator)?;
            let stamp = now()?;
            if grant.expires_at.is_some_and(|t| t <= stamp) {
                return Err(Error::Invalid);
            }
            let created = db.execute(
                "INSERT INTO tenants(tenant_id) VALUES(?1) ON CONFLICT DO NOTHING",
                [&tenant],
            )? == 1;
            if grant.new_tenant.is_some_and(|expected| expected != created) {
                return Err(Error::Conflict);
            }
            let (id, secret) = mint("zk")?;
            let rows = db.execute(
                "INSERT INTO api_keys(key_id,tenant_id,verifier,policy_json,created_at,expires_at)
              SELECT ?1,tenant_id,?3,?4,?5,?6 FROM tenants WHERE tenant_id=?2 AND enabled=1",
                params![
                    id,
                    tenant,
                    s.mac(&secret),
                    json!(grant.policy).to_string(),
                    stamp,
                    grant.expires_at
                ],
            )?;
            if rows != 1 {
                return Err(Error::Invalid);
            }
            audit(
                db,
                &actor,
                "key.issue",
                &id,
                json!({"tenant_id":tenant,"expires_at":grant.expires_at}),
            )?;
            Ok(json!({"key_id":id,"secret":secret}))
        })
        .await
    }

    pub async fn edit_key(
        &self,
        operator: String,
        id: String,
        revision: i64,
        change: EditKey,
    ) -> Result<Value> {
        let EditKey {
            previous,
            settings,
            reason,
        } = change;
        if reason.trim().is_empty() || reason.len() > 512 || !settings.policy.valid() {
            return Err(Error::Invalid);
        }
        self.run(true, move |db, s| {
            let actor = s.operator(db, &operator)?;
            // Catalog changes and other edits to this key are independent.
            // Check both under the same write lock as the update and audit.
            let active: i64 = db.query_row(
                "SELECT activation FROM active_config WHERE singleton=1",
                [],
                |row| row.get(0),
            )?;
            let current = s.lookup(db, &id, None)?;
            if active != revision
                || *current.policy != previous.policy
                || current.expires_at != previous.expires_at
            {
                return Err(Error::Conflict);
            }
            let now_stamp = now()?;
            if settings.expires_at.is_some_and(|t| t <= now_stamp) {
                return Err(Error::Invalid);
            }
            if db.execute(
                "UPDATE api_keys SET policy_json=?1, expires_at=?2 WHERE key_id=?3
                 AND (expires_at IS NULL OR expires_at>?4) AND revoked_at IS NULL",
                params![
                    json!(settings.policy).to_string(),
                    settings.expires_at,
                    id,
                    now_stamp
                ],
            )? != 1
            {
                return Err(Error::UnknownKey);
            }
            audit(
                db,
                &actor,
                "key.settings",
                &id,
                json!({"tenant_id":current.tenant_id,"reason":reason,
                       "previous":previous,"settings":settings}),
            )?;
            Ok(json!({"key_id":id}))
        })
        .await
    }

    pub async fn revoke(&self, operator: String, id: String, reason: String) -> Result<Value> {
        if reason.trim().is_empty() || reason.len() > 512 {
            return Err(Error::Invalid);
        }
        self.run(true, move |db, s| {
            let actor = s.operator(db, &operator)?;
            let stamp = now()?;
            let changed = db.execute(
                "UPDATE api_keys SET revoked_at=?1 WHERE key_id=?2 AND revoked_at IS NULL",
                params![stamp, id],
            )?;
            if changed == 1 {
                audit(db, &actor, "key.revoke", &id, json!({"reason":reason}))?;
            }
            let revoked: i64 = db
                .query_row(
                    "SELECT revoked_at FROM api_keys WHERE key_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::UnknownKey)?;
            Ok(json!({"key_id":id,"revoked_at":revoked}))
        })
        .await
    }

    fn identity(&self, db: &Connection, token: &str) -> Result<Identity> {
        let (id, _) = token.split_once('.').ok_or(Error::Denied)?;
        self.lookup(db, id, Some(self.mac(token)))
    }

    pub async fn authenticate(&self, token: String) -> Result<Identity> {
        // A single statement is its own SQLite snapshot. Repeat it immediately
        // before dispatch, including on retries and after a slow WS handshake.
        self.worker(false, move |db, s| s.identity(db, &token))
            .await
    }

    pub async fn preview_as(&self, operator: String, id: String) -> Result<Identity> {
        self.run(false, move |db, s| {
            s.operator(db, &operator)?;
            s.lookup(db, &id, None)
        })
        .await
    }

    fn lookup(&self, db: &Connection, id: &str, mac: Option<[u8; 32]>) -> Result<Identity> {
        // Keep the operator row even for revoked, expired and unknown keys.
        // A missing/wrong master is a store failure, never an invalid bearer.
        // These connections move between workers. Caching this statement
        // increased concurrent request latency on the loopback benchmark.
        let mut query = db.prepare(
            "SELECT o.master_check, t.tenant_id, k.verifier, k.policy_json, k.expires_at
             FROM operator o
             LEFT JOIN api_keys k ON k.key_id=?1 AND k.revoked_at IS NULL
                AND (k.expires_at IS NULL OR k.expires_at>?2)
             LEFT JOIN tenants t ON t.tenant_id=k.tenant_id AND t.enabled=1
             WHERE o.singleton=1",
        )?;
        let mut rows = query.query(params![id, now()?])?;
        let row = rows.next()?.ok_or(Error::Unavailable)?;
        self.verify_master(&row.get::<_, Vec<u8>>(0)?)?;
        let tenant_id = row.get::<_, Option<String>>(1)?.ok_or(if mac.is_some() {
            Error::Denied
        } else {
            Error::UnknownKey
        })?;
        if let Some(expected) = mac
            && !bool::from(expected.ct_eq(&row.get::<_, Vec<u8>>(2)?))
        {
            return Err(Error::Denied);
        }
        let raw: String = row.get(3)?;
        let expires_at = row.get(4)?;
        drop(rows);
        Ok(Identity {
            tenant_id,
            key_id: id.into(),
            expires_at,
            policy: self.validated_policy(&raw)?,
        })
    }

    fn validated_policy(&self, raw: &str) -> Result<Arc<Policy>> {
        // Bound both the entry count and the input size. Large policies stay
        // valid but bypass the cache. Never hold the lock during validation.
        let key = (raw.len() <= 65536).then(|| Hash::hash(raw.as_bytes()));
        if let Some(hash) = key
            && let Some(policy) = self.policies.lock().unwrap().get(&hash)
        {
            return Ok(policy.clone());
        }
        let policy: Policy = serde_json::from_str(raw).map_err(|_| Error::Unavailable)?;
        if !policy.valid() {
            return Err(Error::Unavailable);
        }
        let policy = Arc::new(policy);
        if let Some(hash) = key {
            let mut cache = self.policies.lock().unwrap();
            if cache.len() >= 64 {
                cache.pop_first();
            }
            cache.insert(hash, policy.clone());
        }
        Ok(policy)
    }
}
