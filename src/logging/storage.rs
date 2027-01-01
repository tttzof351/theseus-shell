use super::{default_logs_dir, stamp};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

const FILE: &str = "logs.sqlite3";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL, started TEXT NOT NULL, owner_pid INTEGER,
    question TEXT, updated TEXT, trajectory_bytes INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
    created INTEGER NOT NULL, entry TEXT NOT NULL, bytes INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS events_session ON events(session_id);
CREATE TABLE IF NOT EXISTS trajectories (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    position INTEGER NOT NULL, message TEXT NOT NULL,
    PRIMARY KEY (session_id, position)
) WITHOUT ROWID;";

pub(super) fn connect(dir: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    // macOS /var and /tmp are symlinks. Resolve only the parent, keeping
    // SQLite's no-follow check on the database itself.
    let path = dir
        .canonicalize()
        .map_err(|_| rusqlite::Error::InvalidPath(dir.to_owned()))?
        .join(FILE);
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.busy_timeout(Duration::from_secs(3))?;
    Ok(db)
}

pub(super) fn open(dir: &Path) -> io::Result<Connection> {
    fs::create_dir_all(dir)?;
    // Coordinate schema initialization without opening and closing an extra
    // descriptor for the database (that can release SQLite's POSIX locks).
    let directory = fs::File::open(dir)?;
    directory.lock()?;
    if !dir.join(FILE).try_exists()? {
        fs::OpenOptions::new()
            .create_new(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(FILE))?;
    }
    let db = connect(dir, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(io::Error::other)?;
    db.execute_batch(
        "PRAGMA auto_vacuum=FULL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
         PRAGMA journal_size_limit=4194304;",
    )
    .map_err(io::Error::other)?;
    db.execute_batch(SCHEMA).map_err(io::Error::other)?;
    Ok(db)
}

pub(super) fn append(
    db: &mut Connection,
    id: &str,
    offset: usize,
    rows: &[String],
    question: Option<&str>,
) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if offset == 0 {
        tx.execute("DELETE FROM trajectories WHERE session_id=?1", [id])?;
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO trajectories(session_id, position, message) VALUES (?1, ?2, ?3)",
        )?;
        for (i, row) in rows.iter().enumerate() {
            insert.execute(params![id, offset + i, row])?;
        }
    }
    let bytes: usize = rows.iter().map(String::len).sum();
    let preview = question.map(|q| q.chars().take(512).collect::<String>());
    tx.execute(
        "UPDATE sessions SET question=COALESCE(?2,question), updated=?3,
        trajectory_bytes=CASE WHEN ?4=0 THEN ?5 ELSE trajectory_bytes+?5 END WHERE id=?1",
        params![id, preview, stamp(), offset, bytes],
    )?;
    tx.commit()
}

pub(crate) fn list(dir: &Path, limit: usize) -> io::Result<Vec<(String, String, String)>> {
    if !dir.join(FILE).try_exists()? {
        return Ok(Vec::new());
    }
    let db = connect(dir, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)?;
    let mut stmt = db
        .prepare(
            "SELECT id,started,question FROM sessions WHERE question IS NOT NULL
        ORDER BY rowid DESC LIMIT ?1",
        )
        .map_err(io::Error::other)?;
    stmt.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(io::Error::other)?
    .collect::<rusqlite::Result<_>>()
    .map_err(io::Error::other)
}

pub(crate) fn read_messages<T>(
    dir: &Path,
    id: &str,
    mut parse: impl FnMut(&[u8]) -> io::Result<T>,
) -> io::Result<Vec<T>> {
    let db = connect(dir, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)?;
    let mut stmt = db
        .prepare("SELECT position,message FROM trajectories WHERE session_id=?1 ORDER BY position")
        .map_err(io::Error::other)?;
    let mut rows = stmt.query([id]).map_err(io::Error::other)?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        if row.get::<_, usize>(0).map_err(io::Error::other)? != messages.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete trajectory",
            ));
        }
        let bytes = row
            .get_ref(1)
            .map_err(io::Error::other)?
            .as_bytes()
            .map_err(io::Error::other)?;
        messages.push(parse(bytes)?);
    }
    if messages.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No saved messages for this session",
        ));
    }
    Ok(messages)
}

// Stream a consistent read snapshot, including sessions too large to fit in memory.
pub(crate) fn export(mut out: impl Write) -> io::Result<()> {
    let dir = default_logs_dir()?;
    if !dir.join(FILE).try_exists()? {
        return out.write_all(b"[]\n");
    }
    let mut db = connect(&dir, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)?;
    let tx = db.transaction().map_err(io::Error::other)?;
    let mut sessions = tx
        .prepare("SELECT id,started,updated FROM sessions ORDER BY rowid")
        .map_err(io::Error::other)?;
    let mut rows = sessions.query([]).map_err(io::Error::other)?;
    out.write_all(b"[")?;
    let mut first = true;
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        let id: String = row.get(0).map_err(io::Error::other)?;
        let started: String = row.get(1).map_err(io::Error::other)?;
        let updated: Option<String> = row.get(2).map_err(io::Error::other)?;
        write!(
            out,
            "{{\"id\":{},\"started\":{},\"timestamp\":{}",
            serde_json::to_string(&id)?,
            serde_json::to_string(&started)?,
            serde_json::to_string(&updated)?
        )?;
        for (field, sql) in [
            (
                "events",
                "SELECT entry FROM events WHERE session_id=?1 ORDER BY id",
            ),
            (
                "messages",
                "SELECT message FROM trajectories WHERE session_id=?1 ORDER BY position",
            ),
        ] {
            write!(out, ",\"{field}\":[")?;
            let mut stmt = tx.prepare_cached(sql).map_err(io::Error::other)?;
            let mut values = stmt.query([&id]).map_err(io::Error::other)?;
            let mut comma = false;
            while let Some(value) = values.next().map_err(io::Error::other)? {
                if comma {
                    out.write_all(b",")?;
                }
                out.write_all(
                    value
                        .get_ref(0)
                        .map_err(io::Error::other)?
                        .as_bytes()
                        .map_err(io::Error::other)?,
                )?;
                comma = true;
            }
            out.write_all(b"]")?;
        }
        out.write_all(b"}")?;
    }
    out.write_all(b"]\n")
}
