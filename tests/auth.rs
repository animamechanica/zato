use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use zato::auth::{Error, Grant, Store};

fn grant() -> Grant {
    serde_json::from_value(json!({
        "tenant_id":"tenant-a","expires_at":null,
        "policy":serde_json::from_str::<Value>(include_str!("../docs/ZATO/examples/api/key-policy.json")).unwrap()
    })).unwrap()
}

#[tokio::test]
async fn local_operator_and_scoped_data_keys() {
    let root = std::env::temp_dir().join(format!("zato-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let path = root.join("auth.db");
    let store = Store::new(path.clone(), "e1".repeat(32)).unwrap();
    let first = store.operator_key(false).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(store.operator_key(false), Err(Error::AlreadyInitialized));
    assert!(matches!(
        store.authenticate(first.clone()).await,
        Err(Error::Denied)
    ));
    let operator = store.operator_key(true).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        store.check_operator(first.clone()).await,
        Err(Error::Denied)
    );
    assert_eq!(
        Store::new(path.clone(), "e2".repeat(32))
            .unwrap()
            .operator_key(true),
        Err(Error::Unavailable)
    );
    let mut expired = grant();
    expired.expires_at = Some(1);
    assert_eq!(
        store.issue(operator.clone(), expired).await,
        Err(Error::Invalid)
    );
    let mut bad = grant();
    bad.policy.providers.clear();
    assert_eq!(
        store.issue(operator.clone(), bad).await,
        Err(Error::Invalid)
    );
    let key = store.issue(operator.clone(), grant()).await.unwrap();
    let bearer = key["secret"].as_str().unwrap().to_string();
    let id = key["key_id"].as_str().unwrap().to_string();
    assert_eq!(
        store.check_operator(bearer.clone()).await,
        Err(Error::Denied)
    );
    assert_eq!(store.authenticate(bearer.clone()).await.unwrap().key_id, id);
    assert!(matches!(
        store.authenticate(format!("{id}.wrong")).await,
        Err(Error::Denied)
    ));
    let db = Connection::open(&path).unwrap();
    eprintln!("linked SQLite {}", rusqlite::version());
    db.execute("UPDATE tenants SET enabled=0", []).unwrap();
    assert!(matches!(
        store.authenticate(bearer.clone()).await,
        Err(Error::Denied)
    ));
    db.execute("UPDATE tenants SET enabled=1", []).unwrap();
    db.execute_batch(
        "CREATE TRIGGER broken_audit BEFORE INSERT ON audit_events
        BEGIN SELECT RAISE(ABORT,'test'); END;",
    )
    .unwrap();
    assert_eq!(
        store
            .revoke(operator.clone(), id.clone(), "first".into())
            .await,
        Err(Error::Unavailable)
    );
    assert!(
        store.authenticate(bearer.clone()).await.is_ok(),
        "failed audit must roll back revoke"
    );
    db.execute_batch("DROP TRIGGER broken_audit").unwrap();
    let revoke = store
        .revoke(operator.clone(), id.clone(), "testing".into())
        .await
        .unwrap();
    assert_eq!(
        store
            .revoke(operator.clone(), id.clone(), "retry".into())
            .await
            .unwrap(),
        revoke
    );
    assert!(matches!(
        store.authenticate(bearer.clone()).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.preview_as(operator.clone(), id).await,
        Err(Error::UnknownKey)
    ));
    assert_eq!(
        db.query_row("SELECT count(*) FROM audit_events", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        4
    );
    for f in fs::read_dir(&root).unwrap() {
        let bytes = fs::read(f.unwrap().path()).unwrap();
        for token in [&first, &operator, &bearer] {
            let secret = token.split_once('.').unwrap().1.as_bytes();
            assert!(!bytes.windows(secret.len()).any(|x| x == secret));
        }
    }
    drop(db);
    let valid = store.issue(operator, grant()).await.unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(store.authenticate(valid.clone()).await.is_ok());
    fs::rename(&path, root.join("offline")).unwrap();
    assert!(matches!(
        store.authenticate(valid.clone()).await,
        Err(Error::Unavailable)
    ));
    assert!(!path.exists(), "never recreate missing DB");
    #[cfg(unix)]
    {
        fs::copy(root.join("offline"), &path).unwrap();
        for _ in 0..5 {
            assert!(matches!(
                store.authenticate(valid.clone()).await,
                Err(Error::Unavailable)
            ));
        }
        assert_eq!(store.operator_key(true), Err(Error::Unavailable));
    }
    drop(store);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn validated_policies_do_not_cache_authorization() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.db");
    let store = Store::new(path.clone(), "12".repeat(32)).unwrap();
    let op = store.operator_key(false).unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    let token = store.issue(op.clone(), grant()).await.unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = store.issue(op, grant()).await.unwrap()["secret"]
        .as_str()
        .unwrap()
        .to_owned();
    let first = store.authenticate(token.clone()).await.unwrap();
    let second = store.authenticate(other.clone()).await.unwrap();
    assert_ne!(first.key_id, second.key_id);
    assert!(std::sync::Arc::ptr_eq(&first.policy, &second.policy));
    let db = Connection::open(path).unwrap();
    let master: Vec<u8> = db
        .query_row("SELECT master_check FROM operator", [], |row| row.get(0))
        .unwrap();
    db.execute("UPDATE operator SET master_check=zeroblob(32)", [])
        .unwrap();
    assert!(matches!(
        store.authenticate(token.clone()).await,
        Err(Error::Unavailable)
    ));
    db.execute("UPDATE operator SET master_check=?1", [master])
        .unwrap();
    assert!(store.authenticate(token.clone()).await.unwrap() == first);
    db.execute(
        "UPDATE api_keys SET policy_json=json_set(policy_json,'$.max_inflight',0) WHERE key_id=?1",
        [&first.key_id],
    )
    .unwrap();
    assert!(matches!(
        store.authenticate(token).await,
        Err(Error::Unavailable)
    ));
    assert!(store.authenticate(other.clone()).await.unwrap() == second);
    db.execute("UPDATE api_keys SET verifier=zeroblob(32)", [])
        .unwrap();
    assert!(matches!(
        store.authenticate(other).await,
        Err(Error::Denied)
    ));
}
