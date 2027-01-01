use super::*;
use crate::common::tmp_files::JobDirectory;
use std::os::unix::fs::PermissionsExt;

fn session(dir: &Path, text: &str) -> AppLogger {
    let logger = AppLogger::start_in(dir, Default::default()).unwrap();
    logger
        .append(0, &[json!({"role":"user","content":text})], Some(text))
        .unwrap();
    logger
}

fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn resume_ranks_the_last_request_directory_before_limiting_and_orders_each_group_by_activity() {
    let tmp = JobDirectory::new().unwrap();
    let db = storage::open(&tmp.0).unwrap();
    let cwd = Path::new("/work/мой проект");
    let child = cwd.join("subdir");
    let local = json!({"reminder":{"kind":"working_directory","working_dir":cwd}});
    let other = json!({"reminder":{"kind":"shell_command","working_dir":child}});
    let saved = |question: &str, rows: &[Value], updated: &str| {
        let log = session(&tmp.0, question);
        log.append(1, rows, None).unwrap();
        db.execute(
            "UPDATE sessions SET updated=?1 WHERE id=?2",
            params![updated, log.id().unwrap()],
        )
        .unwrap();
    };
    saved(
        "local recent",
        &[
            other.clone(),
            local.clone(),
            json!({"reminder":{"kind":"skill","working_dir":child}}),
        ],
        "2027-01-01T00:00:00.1Z",
    );
    saved(
        "local old",
        &[json!({"reminder":{"kind":"shell_command","working_dir":cwd}})],
        "2027-01-01T00:00:00Z",
    );
    saved("other", &[local, other], "2027-01-01T00:00:02Z");
    saved("legacy", &[], "2027-01-01T00:00:01Z");

    let questions = |path, limit| {
        list(&tmp.0, limit, path)
            .unwrap()
            .into_iter()
            .map(|(_, _, question)| question)
            .collect::<Vec<_>>()
    };
    assert_eq!(questions(Some(cwd), 1), ["local recent"]);
    assert_eq!(
        questions(Some(cwd), 10),
        ["local recent", "local old", "other", "legacy"]
    );
    assert_eq!(
        questions(None, 10),
        ["other", "legacy", "local recent", "local old"]
    );
}

#[test]
fn disabled_skips_creation_and_cleanup() {
    let tmp = JobDirectory::new().unwrap();
    let dir = tmp.0.join("logs");
    let logger = AppLogger::start_in(
        &dir,
        LoggingSettings {
            enabled: false,
            ..Default::default()
        },
    )
    .unwrap();
    logger.event("info", "noop", json!({})).unwrap();
    logger.append(0, &[json!({})], Some("test")).unwrap();
    assert!(logger.id().is_none() && !dir.exists());
}

#[test]
fn simultaneous_opens_are_distinct_and_only_last_clone_releases_ownership() {
    let tmp = JobDirectory::new().unwrap();
    let mut loggers = thread::scope(|s| {
        let handles = (0..6)
            .map(|_| s.spawn(|| session(&tmp.0, "shared")))
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let db = storage::open(&tmp.0).unwrap();
    assert_eq!(
        std::fs::metadata(tmp.0.join("logs.sqlite3"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(count(&db, "sessions"), 6);
    let keep = loggers[0].clone();
    loggers.clear();
    let none = LoggingSettings {
        max_trajectories: 0,
        max_events_size_mb: 0,
        ..Default::default()
    };
    retention::run(&tmp.0, none).unwrap();
    for table in ["sessions", "events", "trajectories"] {
        assert_eq!(count(&db, table), 1);
    }
    assert_eq!(list(&tmp.0, 1, None).unwrap()[0].0, keep.id().unwrap());
    drop(keep);
    retention::run(&tmp.0, none).unwrap();
    for table in ["sessions", "events", "trajectories"] {
        assert_eq!(count(&db, table), 0);
    }
}

#[test]
fn closed_event_age_and_volume_are_independent_of_complete_snapshots() {
    let tmp = JobDirectory::new().unwrap();
    let db = storage::open(&tmp.0).unwrap();
    let first = session(&tmp.0, "first");
    first
        .event("debug", "large", json!("x".repeat(1024 * 1024)))
        .unwrap();
    drop(first);
    let second = session(&tmp.0, "second");
    second
        .append(1, &[json!({"role":"assistant","content":"answer"})], None)
        .unwrap();
    drop(second);
    retention::run(
        &tmp.0,
        LoggingSettings {
            max_events_size_mb: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "trajectories"), 3);
    db.execute("UPDATE events SET created=unixepoch()-15*86400", [])
        .unwrap();
    retention::run(
        &tmp.0,
        LoggingSettings {
            max_trajectories: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(count(&db, "trajectories"), 2);
    assert_eq!(list(&tmp.0, 10, None).unwrap()[0].2, "second");
    assert_eq!(count(&db, "sessions"), 1);
}

#[test]
fn oversized_archived_trajectory_is_removed_whole_and_space_reclaimed() {
    let tmp = JobDirectory::new().unwrap();
    let db = storage::open(&tmp.0).unwrap();
    let log = session(&tmp.0, "question");
    log.append(
        1,
        &[json!({"role":"assistant","content":"x".repeat(2*1024*1024)})],
        None,
    )
    .unwrap();
    drop(log);
    let pages = || {
        db.query_row("PRAGMA page_count", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = pages();
    retention::run(
        &tmp.0,
        LoggingSettings {
            max_trajectories_size_mb: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(pages() < before);
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "trajectories"), 0);
    assert!(list(&tmp.0, 10, None).unwrap().is_empty());
}

#[test]
fn new_rows_preserve_images_failed_replacements_roll_back_and_resume_is_ordered() {
    let tmp = JobDirectory::new().unwrap();
    let log = session(&tmp.0, "first");
    let id = log.id().unwrap();
    let db = storage::open(&tmp.0).unwrap();
    db.execute_batch("CREATE TRIGGER no_rewrite BEFORE DELETE ON trajectories BEGIN SELECT RAISE(ABORT,'rewrite'); END;").unwrap();
    let image = json!({"role":"tool","content":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,abc"}}]});
    log.append(1, std::slice::from_ref(&image), None).unwrap();
    db.execute_batch("DROP TRIGGER no_rewrite; CREATE TRIGGER fail_replacement BEFORE INSERT ON trajectories BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(
        log.append(
            0,
            &[json!({"role":"user","content":"replaced"})],
            Some("replaced")
        )
        .is_err()
    );
    assert_eq!(list(&tmp.0, 100, None).unwrap()[0].2, "first");
    let messages = read_messages(&tmp.0, id, |bytes| {
        Ok(serde_json::from_slice::<Value>(bytes)?)
    })
    .unwrap();
    assert_eq!(messages[0]["content"], "first");
    assert_eq!(messages[1], image);
}
