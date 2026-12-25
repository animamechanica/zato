use super::*;
use std::fs;
use storage::MINUTE;

fn legacy(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    db.execute_batch(
        "CREATE TABLE requests(at INTEGER NOT NULL, body TEXT NOT NULL);
         CREATE INDEX requests_at ON requests(at);
         PRAGMA application_id=0x5A415448;",
    )
    .unwrap();
    db
}

fn raw_count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM requests", [], |r| r.get(0))
        .unwrap()
}

fn intervals(db: &Connection) -> Vec<(i64, i64)> {
    db.prepare("SELECT width,at FROM rollups ORDER BY at DESC")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap()
}

fn unavailable(path: &Path) {
    let history = History::open(path.to_owned(), None);
    assert_eq!(history.status()["available"], false);
    assert!(history.configure(1, true, false).is_err());
    history.record(&json!({"at":now(), "id":"n"}));
    assert_eq!(history.dropped(), 1);
    assert!(history.visit(0, i64::MAX, |_, _, _| panic!()).is_err());
}

#[test]
fn migrates_v0_once_and_discards_individual_records() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let db = legacy(&path);
    let clock = now();
    let minute = clock / MINUTE * MINUTE - MINUTE;
    let hour = clock / HOUR * HOUR - 2 * DAY;
    let day = clock / DAY * DAY - 40 * DAY;
    for at in [
        minute + 1,
        minute + 2,
        hour + 1,
        hour + MINUTE,
        day + 1,
        day + HOUR,
        clock - 731 * DAY,
    ] {
        let body = json!({"at":at, "id":format!("legacy-private-{at}"), "tenant":"test",
            "key_id":"key", "node":"a", "model":"chat", "ms":12, "outcome":"ok",
            "usage":{"prompt_tokens":10,"input_cache_read":3,"gufo":{"queue_ms":4}}});
        db.execute(
            "INSERT INTO requests VALUES(?1,?2)",
            params![at, body.to_string()],
        )
        .unwrap();
    }
    drop(db);

    for _ in 0..2 {
        let history = History::open(path.clone(), None);
        assert_eq!(history.status()["local"], false);
        assert!(history.restore().unwrap().is_empty());
        let reader = history.connect(false).unwrap();
        assert_eq!(raw_count(&reader), 0);
        assert_eq!(
            intervals(&reader),
            [(MINUTE, minute), (HOUR, hour), (DAY, day)]
        );
        assert!(reader.execute("DELETE FROM rollups", []).is_err());
        let mut times = Vec::new();
        history
            .visit(day, minute + MINUTE, |at, labels, summary| {
                times.push(at);
                assert_eq!(
                    labels,
                    ["test", "key", "a", "chat", "", "", "", "ok", "unknown", ""]
                );
                assert_eq!(summary.metrics["gufo.queue_ms"], (8.0, 2));
                let totals = summary.totals.result();
                assert_eq!(totals["requests"], 2);
                assert_eq!(totals["hit_rate"], 0.3);
                assert_eq!(totals["p95_ms"], 12);
            })
            .unwrap();
        assert_eq!(times, [minute, hour, day]);
        history.visit(day + 1, hour, |_, _, _| panic!()).unwrap();

        for file in fs::read_dir(temp.path()).unwrap() {
            let bytes = fs::read(file.unwrap().path()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("legacy-private-"));
        }
    }
}

#[test]
fn older_workers_can_read_rollups_with_extra_dimensions() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE requests(at INTEGER, body TEXT);")
        .unwrap();
    storage::initialize(&mut db, None).unwrap();
    let mut labels = crate::rollup::DIMENSIONS.to_vec();
    labels.push("future");
    db.execute(
        "INSERT INTO rollups(width,at,labels,stats) VALUES(?1,0,?2,?3)",
        params![
            MINUTE,
            json!(labels).to_string(),
            json!(crate::rollup::Summary::default()).to_string()
        ],
    )
    .unwrap();
    let mut seen = 0;
    storage::visit(&db, 0, MINUTE, |_, labels, _| {
        assert_eq!(labels, crate::rollup::DIMENSIONS);
        seen += 1;
    })
    .unwrap();
    assert_eq!(seen, 1);
}

#[test]
fn maintenance_keeps_only_the_last_730_calendar_days() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE requests(at INTEGER, body TEXT);")
        .unwrap();
    storage::initialize(&mut db, None).unwrap();
    let today = 2_000 * DAY;
    let clock = today + 3 * HOUR + MINUTE;
    let by_minute = today - DAY + 3 * HOUR;
    let by_hour = today - 30 * DAY;
    let by_day = today - 729 * DAY;
    let rows = [
        by_minute,
        by_minute - 1,
        by_hour,
        by_hour - 1,
        by_day,
        by_day - 1,
    ]
    .map(|at| crate::usage::Encoded::restored(json!({"at":at,"id":"test"})));
    storage::write(&mut db, &rows, false, clock, true).unwrap();
    assert_eq!(
        intervals(&db),
        [
            (MINUTE, by_minute),
            (HOUR, by_minute - HOUR),
            (HOUR, by_hour),
            (DAY, by_hour - DAY),
            (DAY, by_day),
        ]
    );
}

#[test]
fn invalid_v0_record_rolls_back_even_after_a_full_page() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let db = legacy(&path);
    let start = now() - 7 * DAY;
    db.execute_batch("BEGIN").unwrap();
    for index in 0..256 {
        let at = start + index * MINUTE;
        db.execute(
            "INSERT INTO requests VALUES(?1,?2)",
            params![at, json!({"at":at,"id":index.to_string()}).to_string()],
        )
        .unwrap();
    }
    db.execute("INSERT INTO requests VALUES(?1,'{')", [now()])
        .unwrap();
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    unavailable(&path);
    let db = Connection::open(&path).unwrap();
    assert_eq!(raw_count(&db), 257);
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 0);
    assert!(db.prepare("SELECT * FROM rollups").is_err());
    assert!(db.prepare("SELECT * FROM logging").is_err());
    db.execute("DELETE FROM requests WHERE body='{'", [])
        .unwrap();
    drop(db);
    let history = History::open(path, None);
    let mut total = 0;
    history
        .visit(0, i64::MAX, |_, _, s| total += s.totals.requests)
        .unwrap();
    assert_eq!(total, 256);
}

#[test]
fn local_capture_is_bounded_and_independent_of_rollups() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let history = History::open(path.clone(), None);
    let clock = now();
    history.record(&json!({"at":clock,"id":"before"}));
    assert!(history.configure(1, true, false).unwrap());
    assert_eq!(raw_count(&history.connect(false).unwrap()), 0);
    history.record(&json!({"at":clock-DAY-1,"id":"expired"}));
    history.record(&json!({"at":clock,"id":"valid"}));
    // A stale change waits for preceding writes without changing consent.
    assert!(!history.configure(1, false, false).unwrap());
    assert_eq!(raw_count(&history.connect(false).unwrap()), 1);
    assert_eq!(history.restore().unwrap()[0]["id"], "valid");
    for i in 0..52 {
        history.record(&json!({"at":clock,"id":i.to_string()}));
    }
    assert!(!history.configure(1, false, false).unwrap());
    assert_eq!(history.dropped(), 0);
    history.record(&json!({"at":clock,"id":"oversized","data":"x".repeat(MAX_BYTES)}));
    history.record(&json!({"at":clock,"id":""}));
    history.record(&json!({"at":-1,"id":"negative"}));
    assert_eq!(history.dropped(), 3);
    assert_eq!(raw_count(&history.connect(false).unwrap()), 50);
    drop(history);

    let history = History::open(path, None);
    let rows = history.restore().unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows[0]["id"], "51");
    assert_eq!(rows[49]["id"], "2");
    assert!(history.configure(2, false, false).unwrap());
    assert_eq!(raw_count(&history.connect(false).unwrap()), 0);
    let mut total = 0;
    history
        .visit(0, i64::MAX, |_, _, s| total += s.totals.requests)
        .unwrap();
    assert_eq!(total, 55);
}

#[test]
fn restore_skips_corrupt_records_and_prunes_expired_on_open() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let history = History::open(path.clone(), None);
    assert!(history.configure(1, true, false).unwrap());
    let db = history.connect(true).unwrap();
    let clock = now();
    let fresh = json!({"at": clock, "id":"ok"});
    let stale = json!({"at": clock-DAY-1, "id":"expired"});
    db.execute(
        "INSERT INTO requests VALUES (?1,'{'), (?1,?2), (?1,?3), (?4,?3)",
        params![clock, fresh.to_string(), stale.to_string(), clock - DAY - 1],
    )
    .unwrap();
    assert_eq!(raw_count(&db), 4);
    let expected = [fresh];
    assert_eq!(history.restore().unwrap(), expected);
    drop(db);
    drop(history);
    let history = History::open(path, None);
    assert_eq!(raw_count(&history.connect(false).unwrap()), 3);
    assert_eq!(history.restore().unwrap(), expected);
}

#[test]
fn rejects_foreign_and_broken_files_without_overwriting_them() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let db = legacy(&path);
    db.execute_batch("PRAGMA application_id=0").unwrap();
    drop(db);
    let original = fs::read(&path).unwrap();
    unavailable(&path);
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::write(&path, b"broken").unwrap();
    unavailable(&path);
    assert_eq!(fs::read(&path).unwrap(), b"broken");
}

#[cfg(unix)]
#[test]
fn private_file_only_no_symbolic_or_hard_links() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history.db");
    let history = History::open(path.clone(), None);
    assert_eq!(history.status()["available"], true);
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    let link = temp.path().join("symbolic.db");
    symlink(&path, &link).unwrap();
    unavailable(&link);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    unavailable(&path);
    assert!(history.connect(false).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let hard = temp.path().join("hard.db");
    fs::hard_link(&path, &hard).unwrap();
    unavailable(&hard);
    assert!(history.connect(false).is_err());
}

#[test]
fn saturated_queue_accounts_for_every_request_after_flush() {
    let temp = tempfile::tempdir().unwrap();
    let history = History::open(temp.path().join("history.db"), None);
    // Pause the writer before its next batch without changing SQLite timeouts.
    let paused = history.settings.write().unwrap();
    let clock = now();
    for id in 0..2048 {
        history.record(&json!({"at":clock,"id":id.to_string()}));
    }
    assert!(history.dropped() > 0);
    assert!(!history.flush(Duration::from_millis(10)));
    drop(paused);
    assert!(history.flush(Duration::from_secs(3)));
    let mut saved = 0;
    history
        .visit(0, i64::MAX, |_, _, summary| {
            saved += summary.totals.requests
        })
        .unwrap();
    assert!(saved > 0);
    assert_eq!(saved as u64 + history.dropped(), 2048);
}

#[test]
fn node_gauges_keep_gaps_peaks_and_weighted_means_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let history = History::open(path.clone(), None);
    assert_eq!(history.status()["node_history"], false);
    assert!(
        history
            .configure_history(1, false, false, Some(true))
            .unwrap()
    );
    let at = now() / DAY * DAY - 42 * DAY;
    let scopes = [("demo".to_owned(), "scope".to_owned())];
    {
        let mut db = history.connect(true).unwrap();
        // Uneven observation counts: the true mean is 4, not 6.
        for (minute, readings) in [(0, vec![0.0, 0.0]), (61, vec![12.0])] {
            for value in readings {
                history.record_node("scope".into(), "demo", [("busy".to_owned(), value)].into());
            }
            assert!(history.flush(Duration::from_secs(2)));
            db.execute(
                "UPDATE node_history SET at=?1 WHERE at>=?2",
                params![at + minute * MINUTE, at + DAY],
            )
            .unwrap();
        }
        history.record_node("other".into(), "demo", [("busy".to_owned(), 999.0)].into());
        assert!(history.flush(Duration::from_secs(2)));
        let v = history
            .node_series(&scopes, at, at + 3 * HOUR, HOUR)
            .unwrap();
        assert_eq!(
            v["demo"]["metrics"]["busy"],
            json!([[0.0, 0.0, 2], [12.0, 12.0, 1], null])
        );
        storage::write(&mut db, &[], false, now(), true).unwrap();
    }
    drop(history);
    let history = History::open(path, None);
    assert_eq!(history.status()["node_history"], true);
    let v = history.node_series(&scopes, at, at + 2 * DAY, DAY).unwrap();
    assert_eq!(v["demo"]["metrics"]["busy"], json!([[4.0, 12.0, 3], null]));
    assert_eq!(history.node_dropped(), 0);
    let mut total = 0;
    history
        .visit(0, i64::MAX, |_, _, summary| {
            total += summary.totals.requests
        })
        .unwrap();
    assert_eq!(total, 0);
    assert_eq!(raw_count(&history.connect(false).unwrap()), 0);
    let mut db = history.connect(true).unwrap();
    storage::write(&mut db, &[], false, at + 730 * DAY, true).unwrap();
    assert_eq!(
        history.node_series(&scopes, at, at + 2 * DAY, DAY).unwrap(),
        json!({})
    );
}

#[test]
fn losses_survive_restart_and_legacy_uptime_never_certifies_an_empty_hour() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let start = now() / HOUR * HOUR - 4 * HOUR;
    let history = History::open(path.clone(), None);
    let db = history.connect(true).unwrap();
    db.execute(
        "INSERT INTO uptime VALUES(?1,?2)",
        [start, start + 4 * HOUR],
    )
    .unwrap();
    db.execute(
        "INSERT INTO collector VALUES(?1,?2,2)",
        [start + HOUR, start + 2 * HOUR],
    )
    .unwrap();
    db.execute(
        "INSERT INTO collector VALUES(?1,?2,2)",
        [start + 2 * HOUR + MINUTE, start + 4 * HOUR],
    )
    .unwrap();
    history.record(&json!({"id":"too-large","at":start+3*HOUR,"text":"x".repeat(MAX_BYTES)}));
    assert!(history.flush(Duration::from_secs(2)));
    drop(history);
    drop(db);
    let history = History::open(path, None);
    assert_eq!(history.dropped(), 0);
    let (seen, lost) = history.coverage(start, start + 4 * HOUR, HOUR).unwrap();
    assert_eq!(seen, [0, HOUR, HOUR - MINUTE, HOUR]);
    assert_eq!(lost, [0, 0, 0, 1]);
}
