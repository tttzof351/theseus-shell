//! One row per launch. A multiline draft is edited in place until submitted.
use super::{HistoryEntry, HistoryKind, HistoryMode, load_history};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

const RETENTION: i64 = 10_000;
const RECALL_LIMIT: usize = 1_000;

pub(super) struct Store {
    db: Connection,
    session: String,
    draft: Option<i64>,
    running: Option<(i64, Instant)>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub entries: Vec<HistoryEntry>,
    pub suggestions: Vec<String>,
}

impl Store {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join("history.sqlite3");
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&path)?;
        }
        let mut db = Connection::open(path).map_err(io::Error::other)?;
        db.busy_timeout(Duration::from_secs(2))
            .map_err(io::Error::other)?;
        Self::initialize(&mut db, dir).map_err(io::Error::other)?;
        Ok(Self {
            db,
            session: Uuid::new_v4().to_string(),
            draft: None,
            running: None,
        })
    }

    fn initialize(db: &mut Connection, dir: &Path) -> rusqlite::Result<()> {
        // Serialize first launch and legacy import across concurrent terminals.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT, command TEXT NOT NULL, kind TEXT NOT NULL, mode TEXT NOT NULL,
                cwd TEXT, started_ms INTEGER, duration_ms INTEGER, exit_code INTEGER,
                draft INTEGER NOT NULL DEFAULT 0, owner_pid INTEGER
            );
            CREATE INDEX IF NOT EXISTS history_drafts ON history(owner_pid) WHERE owner_pid IS NOT NULL;"
        )?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            match load_history(&dir.join("history_command_v2.json")) {
                Ok(entries) => {
                    for entry in entries {
                        tx.execute(
                            "INSERT INTO history(command, kind, mode) VALUES (?1, ?2, ?3)",
                            params![entry.text, name(entry.kind), name(entry.mode)],
                        )?;
                    }
                    tx.execute_batch("PRAGMA user_version = 1")?;
                }
                Err(err) => {
                    // Keep the DB usable and retry after the user repairs the original.
                    eprintln!("Could not import history_command_v2.json: {err}");
                }
            }
        }
        #[cfg(unix)]
        {
            let mut owners =
                tx.prepare("SELECT DISTINCT owner_pid FROM history WHERE owner_pid IS NOT NULL")?;
            for pid in owners
                .query_map([], |row| row.get::<_, i32>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
            {
                // Signal zero only checks liveness. Recover drafts after an unclean exit.
                if pid > 0
                    && unsafe { libc::kill(pid, 0) } == -1
                    && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    tx.execute(
                        "UPDATE history SET owner_pid=NULL WHERE owner_pid=?1",
                        [pid],
                    )?;
                }
            }
        }
        tx.commit()
    }

    pub fn edit(&mut self, entry: &HistoryEntry) -> rusqlite::Result<()> {
        if let Some(id) = self.draft {
            if entry.text.is_empty() {
                self.db.execute("DELETE FROM history WHERE id=?1", [id])?;
                self.draft = None;
            } else {
                self.db.execute(
                    "UPDATE history SET command=?1 WHERE id=?2",
                    params![entry.text, id],
                )?;
            }
        } else if !entry.text.is_empty() {
            self.db.execute(
                "INSERT INTO history(session_id,command,kind,mode,draft,owner_pid)
                 VALUES (?1,?2,?3,?4,1,?5)",
                params![
                    self.session,
                    entry.text,
                    name(entry.kind),
                    name(entry.mode),
                    std::process::id()
                ],
            )?;
            self.draft = Some(self.db.last_insert_rowid());
        }
        Ok(())
    }

    pub fn cancel(&mut self) -> rusqlite::Result<()> {
        if let Some(id) = self.draft.take() {
            self.db
                .execute("UPDATE history SET owner_pid=NULL WHERE id=?1", [id])?;
        }
        Ok(())
    }

    pub fn record(&mut self, entry: &HistoryEntry, cwd: Option<&Path>) -> rusqlite::Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = self.draft {
            tx.execute("DELETE FROM history WHERE id=?1", [id])?;
        }
        tx.execute(
            "INSERT INTO history(session_id, command, kind, mode, cwd, started_ms)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                self.session,
                entry.text,
                name(entry.kind),
                name(entry.mode),
                cwd.and_then(Path::to_str),
                (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
            ],
        )?;
        let id = tx.last_insert_rowid();
        if id % 100 == 0 {
            tx.execute(
                "DELETE FROM history WHERE owner_pid IS NULL AND id <=
                (SELECT id FROM history ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                [RETENTION],
            )?;
        }
        tx.commit()?;
        self.draft = None;
        if entry.kind != HistoryKind::Special {
            self.running = Some((id, Instant::now()));
        }
        Ok(())
    }

    pub fn finish(&mut self, code: Option<i32>) -> rusqlite::Result<()> {
        if let Some((id, started)) = self.running.take() {
            self.db.execute(
                "UPDATE history SET duration_ms=?1, exit_code=?2 WHERE id=?3",
                params![started.elapsed().as_millis() as i64, code, id],
            )?;
        }
        Ok(())
    }

    pub fn snapshot(&self, cwd: Option<&Path>) -> rusqlite::Result<Snapshot> {
        let mut statement = self.db.prepare_cached(
            "SELECT command,kind,mode,MAX(id), MAX(CASE WHEN draft=0 AND cwd=?1 THEN 1 ELSE 0 END),
                    SUM(1-draft)
             FROM history WHERE owner_pid IS NULL
             GROUP BY command,kind,mode ORDER BY MAX(id) DESC LIMIT ?2",
        )?;
        let mut rows = statement.query(params![cwd.and_then(Path::to_str), RECALL_LIMIT])?;
        let mut entries = Vec::new();
        let mut ranked = Vec::new();
        while let Some(row) = rows.next()? {
            let entry = HistoryEntry {
                text: row.get(0)?,
                kind: parse(row, 1)?,
                mode: parse(row, 2)?,
            };
            if entry.kind == HistoryKind::Shell
                && entry.mode == HistoryMode::SingleLine
                && !entry.text.contains(char::is_control)
                && row.get::<_, i64>(5)? > 0
            {
                ranked.push((
                    row.get::<_, bool>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(3)?,
                    entry.text.clone(),
                ));
            }
            entries.push(entry);
        }
        entries.reverse();
        ranked.sort_unstable_by(|a, b| b.cmp(a));
        Ok(Snapshot {
            entries,
            suggestions: ranked.into_iter().map(|(_, _, _, text)| text).collect(),
        })
    }
}

// Keep enum names identical to the legacy serde representation.
fn name(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .expect("history enum")
        .as_str()
        .expect("unit variant")
        .to_owned()
}

fn parse<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(row.get(i)?)).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, sync::Barrier};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("theseus-history-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn open(&self) -> Store {
            Store::open(&self.0).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn shell(text: &str) -> HistoryEntry {
        HistoryEntry {
            text: text.into(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::SingleLine,
        }
    }

    #[test]
    fn concurrent_import_preserves_file_order_and_modes_once() {
        let fixture = Fixture::new();
        let path = fixture.0.join("history_command_v2.json");
        let original = r#"[
            {"text":"pwd","kind":"shell","mode":"single_line"},
            {"text":"explain\n/end","kind":"agent","mode":"multi_line_ask"},
            {"text":"explain","kind":"agent","mode":"multi_line_ask"}
        ]"#;
        fs::write(&path, original).unwrap();
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    let store = fixture.open();
                    let snapshot = store.snapshot(None).unwrap();
                    assert_eq!(
                        snapshot.entries,
                        vec![
                            shell("pwd"),
                            HistoryEntry {
                                kind: HistoryKind::Agent,
                                mode: HistoryMode::MultiLineAsk,
                                text: "explain".into()
                            }
                        ]
                    );
                    assert_eq!(snapshot.suggestions, ["pwd"]);
                });
            }
        });
        let store = fixture.open();
        let count: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM history WHERE started_ms IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn malformed_and_interrupted_import_can_be_retried() {
        let fixture = Fixture::new();
        let path = fixture.0.join("history_command_v2.json");
        fs::write(&path, "[").unwrap();
        let store = fixture.open();
        assert_eq!(fs::read_to_string(&path).unwrap(), "[");
        fs::write(
            &path,
            serde_json::to_vec(&[shell("one"), shell("two")]).unwrap(),
        )
        .unwrap();
        store
            .db
            .execute_batch(
                "CREATE TRIGGER fail BEFORE INSERT ON history WHEN NEW.command='two'
            BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
            )
            .unwrap();
        assert!(Store::open(&fixture.0).is_err());
        assert!(store.snapshot(None).unwrap().entries.is_empty());
        store.db.execute_batch("DROP TRIGGER fail").unwrap();
        assert_eq!(
            fixture.open().snapshot(None).unwrap().entries,
            [shell("one"), shell("two")]
        );
    }

    #[test]
    fn independent_sessions_record_results_and_rank_local_then_frequent_then_recent() {
        let fixture = Fixture::new();
        let mut a = fixture.open();
        let mut b = fixture.open();
        let local = Some(Path::new("/tmp/工作"));
        a.record(&shell("echo local"), local).unwrap();
        b.record(&shell("echo frequent"), None).unwrap();
        a.finish(Some(17)).unwrap();
        b.finish(Some(0)).unwrap();
        b.record(&shell("echo frequent"), None).unwrap();
        b.finish(Some(1)).unwrap();
        b.record(&shell("echo old"), None).unwrap();
        b.record(&shell("echo new"), None).unwrap();
        let snapshot = a.snapshot(local).unwrap();
        assert_eq!(
            snapshot.suggestions,
            ["echo local", "echo frequent", "echo new", "echo old"]
        );
        assert_eq!(snapshot.entries.len(), 4);
        assert_eq!(a.snapshot(None).unwrap().suggestions[0], "echo frequent");
        let (sessions, codes, duration):(i64,String,i64)=a.db.query_row(
            "SELECT count(DISTINCT session_id), group_concat(exit_code ORDER BY id), count(duration_ms)
             FROM history WHERE started_ms > 0",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(sessions, 2);
        assert_eq!(codes, "17,0,1");
        assert_eq!(duration, 3);
    }

    #[test]
    fn drafts_are_private_until_cancelled_or_submitted_and_never_suggested() {
        let fixture = Fixture::new();
        let mut a = fixture.open();
        let mut b = fixture.open();
        let draft = |text: &str| HistoryEntry {
            mode: HistoryMode::MultiLineShell,
            ..shell(text)
        };
        a.edit(&draft("private")).unwrap();
        b.edit(&draft("other")).unwrap();
        a.edit(&draft("edited")).unwrap();
        assert!(b.snapshot(None).unwrap().entries.is_empty());
        a.cancel().unwrap();
        assert_eq!(b.snapshot(None).unwrap().entries, [draft("edited")]);
        b.record(&draft("other"), None).unwrap();
        a.record(&shell("one\ntwo"), None).unwrap();
        a.record(
            &HistoryEntry {
                kind: HistoryKind::Agent,
                ..shell("echo question")
            },
            None,
        )
        .unwrap();
        a.record(
            &HistoryEntry {
                kind: HistoryKind::Special,
                ..shell("/config")
            },
            None,
        )
        .unwrap();
        let snapshot = a.snapshot(None).unwrap();
        assert_eq!(snapshot.entries.len(), 5);
        assert!(snapshot.suggestions.is_empty());
    }

    #[test]
    fn database_open_failure_keeps_legacy_history_in_memory() {
        let fixture = Fixture::new();
        let dir = fixture.0.join(".theseus/persist");
        fs::create_dir_all(dir.join("history.sqlite3")).unwrap();
        fs::write(
            dir.join("history_command_v2.json"),
            serde_json::to_vec(&[shell("pwd")]).unwrap(),
        )
        .unwrap();
        let mut history = super::super::History::open(Some(fixture.0.clone()), None);
        history.remember(shell("ls"));
        assert!(!history.refresh(None));
        assert_eq!(history.entries, [shell("pwd"), shell("ls")]);
    }
}
