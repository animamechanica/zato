//! Crash after the actual SQLite activation, before publishing any live state.
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::{self, Command},
    sync::Arc,
};
use zato::{
    auth::{Error, Store},
    registry::Bundle,
};

const CHILD: &str = "ZATO_TEST_COMMIT_ONLY";
const MASTER: &str = "e07ac91c094b0493d536c10155777ebf256be3916d9fcbb5c70b92af81ad50d6";

fn store(path: &Path) -> Store {
    Store::new(path.to_owned(), MASTER.to_owned()).unwrap()
}

fn run(operation: &str, src: &Path, dest: &Path) -> process::Output {
    Command::new(env!("CARGO_BIN_EXE_zato"))
        .env("ZATO_MASTER_KEY", MASTER)
        .arg(operation)
        .arg(src)
        .arg(dest)
        .output()
        .unwrap()
}

#[tokio::test]
async fn recover_commit_from_wal() {
    let candidate = Bundle::load(Path::new("tests/fixtures/empty"), false).unwrap();
    if let Some(path) = env::var_os(CHILD) {
        // Use the same durable boundary as Runtime::publish. This process has
        // no live router, so it cannot perform a pointer swap after the write.
        store(Path::new(&path))
            .activate(
                env::var("TEST_OP").unwrap(),
                env::var("TEST_REV").unwrap().parse().unwrap(),
                Arc::new(candidate),
                Vec::new(),
                None,
            )
            .await
            .unwrap();
        process::exit(42);
    }
    let dir = env::temp_dir().join(format!("zato-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("control.db");
    let source = store(&path);
    let op = source.operator_key(false).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    let old = Bundle::load(Path::new("docs/ZATO/examples"), true).unwrap();
    let revision = source.startup(&old).unwrap();
    // Keep an old read transaction open. Later commits cannot all be in
    // the main file, so copying just control.db would lose revocation.
    let reader = Connection::open(&path).unwrap();
    reader
        .execute_batch("BEGIN; SELECT activation FROM active_config;")
        .unwrap();
    let policy: Value =
        serde_json::from_str(include_str!("../../docs/ZATO/examples/api/key-policy.json")).unwrap();
    let grant =
        serde_json::from_value(json!({"tenant_id":"recovery","policy":policy,"expires_at":null}))
            .unwrap();
    let key = source.issue(op.clone(), grant).await.unwrap();
    source
        .revoke(
            op.clone(),
            key["key_id"].as_str().unwrap().into(),
            "test".into(),
        )
        .await
        .unwrap();
    let status = Command::new(env::current_exe().unwrap())
        .env(CHILD, &path)
        .env("TEST_OP", &op)
        .env("TEST_REV", revision.to_string())
        .arg("--exact")
        .arg("recover_commit_from_wal")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    assert!(dir.join("control.db-wal").metadata().unwrap().len() > 32);
    let snapshot = dir.join("backup.db");
    let backup = run("backup", &path, &snapshot);
    assert!(backup.status.success(), "{:?}", backup.stderr);
    let report: Value = serde_json::from_slice(&backup.stdout).unwrap();
    assert_eq!(report["digest"], candidate.digest);
    assert_eq!(report["revoked"], 1);
    let bytes = fs::read(&snapshot).unwrap();
    assert!(!run("backup", &path, &snapshot).status.success());
    assert_eq!(bytes, fs::read(&snapshot).unwrap());
    assert!(!bytes.windows(op.len()).any(|x| x == op.as_bytes()));
    #[cfg(unix)]
    assert_eq!(
        std::os::unix::fs::MetadataExt::mode(&snapshot.metadata().unwrap()) & 0o777,
        0o600
    );
    drop(reader);
    let new = dir.join("new.db");
    let wrong = Store::new(snapshot.clone(), "01".repeat(32)).unwrap();
    assert!(wrong.snapshot(&new).is_err());
    assert!(!new.exists());
    fs::write(dir.join("stale.db-wal"), b"old").unwrap();
    assert!(
        !run("restore", &snapshot, &dir.join("stale.db"))
            .status
            .success()
    );
    let restored = run("restore", &snapshot, &new);
    assert!(restored.status.success());
    assert_eq!(restored.stdout, backup.stdout);
    let fresh = store(&new);
    assert_eq!(fresh.startup(&old), Err(Error::Conflict));
    assert_eq!(
        fresh.startup(&candidate).unwrap(),
        report["revision"].as_i64().unwrap()
    );
    assert!(matches!(
        fresh
            .authenticate(key["secret"].as_str().unwrap().into())
            .await,
        Err(Error::Denied)
    ));
    fresh.check_operator(op).await.unwrap();
    fs::remove_dir_all(dir).unwrap();
}
