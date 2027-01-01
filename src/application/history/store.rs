//! One row per launch. A multiline draft is edited in place until submitted.
use super::{HistoryEntry, HistoryKind, load_history};
use crate::common::persist::{self, file_id};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{io, path::Path, time::Instant};
use uuid::Uuid;

const HISTORY_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT, command TEXT NOT NULL, kind TEXT NOT NULL, mode TEXT NOT NULL,
    cwd TEXT, started_ms INTEGER, duration_ms INTEGER, exit_code INTEGER,
    draft INTEGER NOT NULL DEFAULT 0, owner_pid INTEGER
);
CREATE INDEX IF NOT EXISTS history_drafts ON history(owner_pid) WHERE owner_pid IS NOT NULL;
CREATE TABLE IF NOT EXISTS directory_visits (
    id INTEGER PRIMARY KEY, session_id TEXT NOT NULL, path TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS history_import (
    source TEXT PRIMARY KEY, file_id TEXT
);";

const OLD_DATABASE: &str = "history.sqlite3";
const OLD_JSON: &str = "history_command_v2.json";

type MigrationResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const RETENTION: i64 = 10_000;
pub(super) const RECALL_LIMIT: usize = 1_000;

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
        let mut db = persist::open(dir)?;
        Self::initialize(&mut db, dir).map_err(io::Error::other)?;
        Ok(Self {
            db,
            session: Uuid::new_v4().to_string(),
            draft: None,
            running: None,
        })
    }

    fn initialize(db: &mut Connection, dir: &Path) -> MigrationResult<()> {
        // Serialize first launch and legacy import across concurrent terminals.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seed_visits = !tx.table_exists(None, "directory_visits")?;
        tx.execute_batch(HISTORY_SCHEMA)?;
        let attached = Self::import_history(&tx, dir)?;
        if seed_visits {
            // Existing history has the directory *before* each command. Count
            // consecutive commands in one directory as one visit per tab.
            tx.execute_batch(
                "INSERT INTO directory_visits(session_id,path)
                 SELECT session_id,cwd FROM (
                     SELECT id,session_id,cwd,
                            LAG(cwd) OVER (PARTITION BY session_id ORDER BY id) AS previous
                     FROM history WHERE session_id IS NOT NULL AND draft=0 AND cwd LIKE '/%'
                 ) WHERE cwd IS NOT previous ORDER BY id",
            )?;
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
        tx.commit()?;
        if attached {
            db.execute_batch("DETACH DATABASE old")?;
        }
        for source in [OLD_DATABASE, OLD_JSON] {
            let path = dir.join(source);
            if let Ok(Some(current)) = file_id(&path) {
                let imported: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM history_import WHERE source=?1 AND file_id=?2)",
                    params![source, current],
                    |r| r.get(0),
                )?;
                if imported {
                    persist::remove_imported(&path);
                }
            }
        }
        Ok(())
    }

    fn import_history(tx: &rusqlite::Transaction<'_>, dir: &Path) -> MigrationResult<bool> {
        let done = |source: &str| -> rusqlite::Result<bool> {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM history_import WHERE source=?1)",
                [source],
                |r| r.get(0),
            )
        };
        let mark = |source: &str, id: Option<String>| {
            tx.execute(
                "INSERT INTO history_import(source, file_id) VALUES (?1, ?2)",
                params![source, id],
            )
        };
        let legacy = dir.join(OLD_DATABASE);
        let json = dir.join(OLD_JSON);
        let mut attached = false;
        if !done(OLD_DATABASE)? {
            let id = file_id(&legacy)?;
            if id.is_some() {
                tx.execute(
                    "ATTACH DATABASE ?1 AS old",
                    [legacy
                        .to_str()
                        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?],
                )?;
                attached = true;
                let version: i64 = tx.query_row("PRAGMA old.user_version", [], |r| r.get(0))?;
                if !matches!(version, 0 | 1) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Unknown history.sqlite3 version",
                    )
                    .into());
                }
                tx.execute_batch(
                    "INSERT INTO main.history(id, session_id, command, kind, mode, cwd, started_ms,
                        duration_ms, exit_code, draft, owner_pid)
                     SELECT id, session_id, command, kind, mode, cwd, started_ms,
                        duration_ms, exit_code, draft, owner_pid FROM old.history;",
                )?;
                // The previous version marked the JSON import in its own DB.
                if version == 1 {
                    // Preserve an unreadable file even when the original import completed.
                    let id = file_id(&json)
                        .ok()
                        .flatten()
                        .filter(|_| load_history(&json).is_ok());
                    mark(OLD_JSON, id)?;
                }
            }
            mark(OLD_DATABASE, id)?;
        }
        if !done(OLD_JSON)? {
            match file_id(&json).and_then(|id| load_history(&json).map(|entries| (id, entries))) {
                Ok((id, entries)) => {
                    for entry in entries {
                        tx.execute(
                            "INSERT INTO history(command, kind, mode) VALUES (?1, ?2, ?3)",
                            params![entry.text, name(entry.kind), name(entry.mode)],
                        )?;
                    }
                    mark(OLD_JSON, id)?;
                }
                Err(err) => {
                    // Keep the DB usable and retry after the user repairs the original.
                    eprintln!("Could not import history_command_v2.json: {err}");
                }
            }
        }
        Ok(attached)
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
        let cwd = cwd.and_then(history_directory);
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
                cwd,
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

    pub fn database_path(&self) -> Option<&Path> {
        self.db.path().map(Path::new)
    }

    // A visit describes the result of a command, even if it was a function
    // or a later part of that command failed. Keep a bounded window across tabs.
    pub fn visit(&mut self, cwd: &Path) -> rusqlite::Result<()> {
        let Some(path) = cwd.to_str() else {
            return Ok(());
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO directory_visits(session_id,path) VALUES (?1,?2)",
            params![self.session, path],
        )?;
        let id = tx.last_insert_rowid();
        if id % 100 == 0 {
            tx.execute(
                "DELETE FROM directory_visits WHERE id <= ?1",
                [id - RETENTION],
            )?;
        }
        tx.commit()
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

    // Read only submitted shell input. Other tabs cannot displace the
    // previous command in this tab while the user is cycling arguments.
    pub fn argument_commands(&self) -> rusqlite::Result<Vec<String>> {
        let mut statement = self.db.prepare_cached(
            "SELECT command FROM history WHERE kind='shell' AND draft=0 AND owner_pid IS NULL
             ORDER BY (session_id IS ?1) DESC, id DESC LIMIT ?2",
        )?;
        statement
            .query_map(params![self.session, RECALL_LIMIT], |row| row.get(0))?
            .collect()
    }

    // Ctrl+R gets its own newest-first snapshot, independent of the arrow-key limit.
    pub fn search_entries(&self) -> rusqlite::Result<Vec<HistoryEntry>> {
        self.recent_entries(-1) // SQLite treats a negative LIMIT as unlimited.
    }

    fn recent_entries(&self, limit: i64) -> rusqlite::Result<Vec<HistoryEntry>> {
        let mut statement = self.db.prepare_cached(
            "SELECT command,kind,mode FROM history WHERE owner_pid IS NULL
             GROUP BY command,kind,mode ORDER BY MAX(id) DESC LIMIT ?1",
        )?;
        statement.query_map([limit], history_entry)?.collect()
    }

    pub fn snapshot(&self, cwd: Option<&Path>) -> rusqlite::Result<Snapshot> {
        let mut entries = self.recent_entries(RECALL_LIMIT as i64)?;
        entries.reverse();
        let suggestions = self.local_suggestions(cwd)?;
        Ok(Snapshot {
            entries,
            suggestions,
        })
    }

    fn local_suggestions(&self, cwd: Option<&Path>) -> rusqlite::Result<Vec<String>> {
        let Some(path) = cwd else {
            return Ok(Vec::new());
        };
        let Some(cwd) = history_directory(path) else {
            return Ok(Vec::new());
        };
        // Apply the directory filter before both ranking and the recall limit.
        let mut statement = self.db.prepare_cached(
            "SELECT command FROM (
                SELECT command, COUNT(*) AS uses, MAX(id) AS latest FROM history
                WHERE cwd IN (?1, ?2) AND kind='shell' AND mode='single_line'
                  AND draft=0 AND owner_pid IS NULL
                GROUP BY command ORDER BY latest DESC LIMIT ?3
             ) ORDER BY uses DESC, latest DESC",
        )?;
        let mut suggestions = statement
            .query_map(params![cwd, path.to_str(), RECALL_LIMIT], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        suggestions.retain(|command| !command.contains(char::is_control));
        Ok(suggestions)
    }
}

// getcwd at startup and the shell's logical pwd after cd may name the same
// directory differently. Also match the original spelling on older records.
fn history_directory(path: &Path) -> Option<String> {
    path.canonicalize()
        .as_deref()
        .unwrap_or(path)
        .to_str()
        .map(str::to_owned)
}

// Fetch on the completion worker. Release the read lock before testing
// filesystem paths, which may be slow or on a disconnected volume.
pub(in crate::application) fn ranked_directories(database: &Path) -> rusqlite::Result<Vec<String>> {
    let db = Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(100))?;
    let mut statement = db.prepare(
        "SELECT path FROM directory_visits GROUP BY path ORDER BY COUNT(*) DESC, MAX(id) DESC",
    )?;
    statement.query_map([], |row| row.get(0))?.collect()
}

fn history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        text: row.get(0)?,
        kind: parse(row, 1)?,
        mode: parse(row, 2)?,
    })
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
    use super::super::HistoryMode;
    use super::*;
    use std::{fs, path::PathBuf, sync::Barrier};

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
    fn existing_history_seeds_transitions_once_per_session() {
        let fixture = Fixture::new();
        let db = persist::open(&fixture.0).unwrap();
        db.execute_batch(HISTORY_SCHEMA).unwrap();
        db.execute_batch(
            "DROP TABLE directory_visits;
            INSERT INTO history(session_id,command,kind,mode,cwd,draft) VALUES
            ('a','ls','shell','single_line','/one',0),
            ('b','ls','shell','single_line','/two',0),
            ('a','pwd','shell','single_line','/one',0),
            ('a','ls','shell','single_line','/two',0),
            ('b','draft','shell','single_line','/draft',1),
            ('a','ls','shell','single_line','/one',0);",
        )
        .unwrap();
        drop(fixture.open());
        let store = fixture.open();
        let count: u32 = db
            .query_row("SELECT COUNT(*) FROM directory_visits", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 4);
        assert_eq!(
            ranked_directories(store.database_path().unwrap()).unwrap(),
            ["/one", "/two"]
        );
    }

    #[test]
    fn directory_ranking_is_shared_and_counts_visits_instead_of_commands() {
        let fixture = Fixture::new();
        let mut a = fixture.open();
        let mut b = fixture.open();
        let path = a.database_path().unwrap().to_owned();
        a.visit(Path::new("/z")).unwrap();
        b.visit(Path::new("/b")).unwrap();
        b.visit(Path::new("/z")).unwrap();
        a.visit(Path::new("/c")).unwrap();
        a.record(&shell("ls"), Some(Path::new("/b"))).unwrap();
        assert_eq!(ranked_directories(&path).unwrap(), ["/z", "/c", "/b"]);
        drop(a);
        drop(b);
        let _reopened = fixture.open();
        assert_eq!(ranked_directories(&path).unwrap(), ["/z", "/c", "/b"]);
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
                    assert!(snapshot.suggestions.is_empty());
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
        assert!(!path.exists());
    }

    fn legacy_database(dir: &Path, version: i64) {
        let db = Connection::open(dir.join("history.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE history (
                id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, command TEXT NOT NULL,
                kind TEXT NOT NULL, mode TEXT NOT NULL, cwd TEXT, started_ms INTEGER,
                duration_ms INTEGER, exit_code INTEGER, draft INTEGER NOT NULL DEFAULT 0, owner_pid INTEGER
            );
            INSERT INTO history VALUES
                (12,'tab','pwd','shell','single_line','/tmp',111,222,7,0,NULL),
                (19,'tab','draft','agent','multi_line_ask',NULL,NULL,NULL,NULL,1,NULL);",
        )
        .unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
    }

    #[test]
    fn concurrent_sqlite_migration_preserves_ids_metadata_and_drafts_without_reimporting_json() {
        let fixture = Fixture::new();
        legacy_database(&fixture.0, 1);
        let json = fixture.0.join("history_command_v2.json");
        fs::write(&json, serde_json::to_vec(&[shell("pwd")]).unwrap()).unwrap();
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    let store = fixture.open();
                    let count: i64 = store
                        .db
                        .query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))
                        .unwrap();
                    assert_eq!(count, 2);
                    assert_eq!(
                        store.snapshot(Some(Path::new("/tmp"))).unwrap().suggestions,
                        ["pwd"]
                    );
                });
            }
        });
        assert!(!json.exists());
        assert!(!fixture.0.join("history.sqlite3").exists());
        let mut store = fixture.open();
        store
            .db
            .query_row(
                "SELECT 1 FROM history WHERE id=12 AND session_id='tab' AND cwd='/tmp'
                AND started_ms=111 AND duration_ms=222 AND exit_code=7",
                [],
                |_| Ok(()),
            )
            .unwrap();
        store
            .db
            .query_row(
                "SELECT 1 FROM history WHERE id=19 AND draft=1 AND command='draft'",
                [],
                |_| Ok(()),
            )
            .unwrap();
        store.record(&shell("ls"), None).unwrap();
        assert_eq!(store.db.last_insert_rowid(), 20);
    }

    #[test]
    fn cleanup_after_interrupted_migration_skips_replacements_and_does_not_duplicate_rows() {
        let fixture = Fixture::new();
        legacy_database(&fixture.0, 1);
        let json = fixture.0.join(OLD_JSON);
        fs::write(&json, "[]").unwrap();
        let mut db = persist::open(&fixture.0).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch(HISTORY_SCHEMA).unwrap();
        assert!(Store::import_history(&tx, &fixture.0).unwrap());
        tx.commit().unwrap();
        drop(db);
        // Simulate a crash just after the commit and a subsequent edit.
        fs::write(&json, serde_json::to_vec(&[shell("replacement")]).unwrap()).unwrap();
        assert_eq!(fixture.open().snapshot(None).unwrap().entries.len(), 2);
        assert!(!fixture.0.join(OLD_DATABASE).exists());
        assert!(json.exists());
    }

    #[test]
    fn sqlite_migration_and_pending_json_roll_back_together() {
        let fixture = Fixture::new();
        legacy_database(&fixture.0, 0);
        let json = fixture.0.join("history_command_v2.json");
        fs::write(&json, serde_json::to_vec(&[shell("legacy")]).unwrap()).unwrap();
        let db = persist::open(&fixture.0).unwrap();
        db.execute_batch(HISTORY_SCHEMA).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON history WHEN NEW.command='legacy'
            BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
        )
        .unwrap();
        assert!(Store::open(&fixture.0).is_err());
        assert!(fixture.0.join("history.sqlite3").exists() && json.exists());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM history", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        db.execute_batch("DROP TRIGGER fail").unwrap();
        assert_eq!(fixture.open().snapshot(None).unwrap().entries.len(), 3);
        assert!(!fixture.0.join("history.sqlite3").exists() && !json.exists());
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
    fn independent_sessions_rank_suggestions_by_local_frequency_and_recency() {
        let fixture = Fixture::new();
        let mut a = fixture.open();
        let mut b = fixture.open();
        let local = Some(Path::new("/tmp/工作"));
        let other = Some(Path::new("/tmp/工作/subdir"));
        a.record(&shell("echo frequent"), local).unwrap();
        b.record(&shell("echo frequent"), local).unwrap();
        a.finish(Some(17)).unwrap();
        b.finish(Some(0)).unwrap();
        b.record(&shell("echo old"), local).unwrap();
        b.finish(Some(1)).unwrap();
        b.record(&shell("echo new"), local).unwrap();
        // More frequent and more recent elsewhere must not affect either tie-break.
        for _ in 0..3 {
            b.record(&shell("echo old"), other).unwrap();
        }
        b.record(&shell("echo elsewhere"), other).unwrap();
        b.record(&shell("echo unknown"), None).unwrap();
        let snapshot = a.snapshot(local).unwrap();
        assert_eq!(
            snapshot.suggestions,
            ["echo frequent", "echo new", "echo old"]
        );
        assert_eq!(snapshot.entries.len(), 5);
        assert_eq!(
            a.snapshot(other).unwrap().suggestions,
            ["echo old", "echo elsewhere"]
        );
        assert!(a.snapshot(None).unwrap().suggestions.is_empty());
        let (sessions, codes, duration):(i64,String,i64)=a.db.query_row(
            "SELECT count(DISTINCT session_id), group_concat(exit_code ORDER BY id), count(duration_ms)
             FROM history WHERE started_ms > 0",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(sessions, 2);
        assert_eq!(codes, "17,0,1");
        assert_eq!(duration, 3);
    }

    #[cfg(unix)]
    #[test]
    fn suggestions_share_history_across_symlink_and_physical_directory() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let project = fixture.0.join("project");
        let alias = fixture.0.join("alias");
        fs::create_dir(&project).unwrap();
        std::os::unix::fs::symlink(&project, &alias).unwrap();
        store.record(&shell("make test"), Some(&alias)).unwrap();
        assert_eq!(
            store.snapshot(Some(&project)).unwrap().suggestions,
            ["make test"]
        );
        store.record(&shell("make build"), Some(&project)).unwrap();
        assert_eq!(
            store.snapshot(Some(&alias)).unwrap().suggestions,
            ["make build", "make test"]
        );
    }

    #[test]
    fn suggestions_apply_the_recall_limit_within_the_directory() {
        let fixture = Fixture::new();
        let mut store = fixture.open();
        let local = Some(Path::new("/project"));
        store.record(&shell("make build"), local).unwrap();
        store
            .db
            .execute(
                "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<?1)
             INSERT INTO history(command,kind,mode,cwd)
             SELECT 'echo '||n,'shell','single_line','/other' FROM seq",
                [RECALL_LIMIT],
            )
            .unwrap();
        let snapshot = store.snapshot(local).unwrap();
        assert_eq!(snapshot.entries.len(), RECALL_LIMIT);
        assert!(!snapshot.entries.contains(&shell("make build")));
        assert_eq!(snapshot.suggestions, ["make build"]);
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
        let local = Some(Path::new("/project"));
        b.record(&draft("other"), local).unwrap();
        a.record(&shell("one\ntwo"), local).unwrap();
        a.record(
            &HistoryEntry {
                kind: HistoryKind::Agent,
                ..shell("echo question")
            },
            local,
        )
        .unwrap();
        a.record(
            &HistoryEntry {
                kind: HistoryKind::Special,
                ..shell("/config")
            },
            local,
        )
        .unwrap();
        let snapshot = a.snapshot(local).unwrap();
        assert_eq!(snapshot.entries.len(), 5);
        assert!(snapshot.suggestions.is_empty());
        assert_eq!(a.argument_commands().unwrap(), ["one\ntwo", "other"]);
        assert_eq!(b.argument_commands().unwrap(), ["other", "one\ntwo"]);
    }

    #[test]
    fn database_open_failure_keeps_legacy_history_in_memory() {
        let fixture = Fixture::new();
        let dir = fixture.0.join(".theseus/persist");
        fs::create_dir_all(dir.join("persist.sqlite3")).unwrap();
        fs::write(
            dir.join("history_command_v2.json"),
            serde_json::to_vec(&[shell("pwd")]).unwrap(),
        )
        .unwrap();
        let mut history = super::super::History::open(Some(fixture.0.clone()), None);
        history.remember(shell("ls"));
        history.suggestions.push("make test".into());
        assert!(!history.refresh(None));
        assert!(history.suggestions.is_empty());
        assert_eq!(history.argument_commands(), ["pwd"]);
        assert_eq!(history.entries, [shell("pwd"), shell("ls")]);
    }
}
