use super::stamp;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{fs, io, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};

pub(super) const FILE: &str = "logs.sqlite3";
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

pub(crate) fn list(
    dir: &Path,
    limit: usize,
    cwd: Option<&Path>,
) -> io::Result<Vec<(String, String, String)>> {
    if !dir.join(FILE).try_exists()? {
        return Ok(Vec::new());
    }
    let db = connect(dir, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)?;
    // Walk each trajectory backwards to the last request reminder. A later
    // skill activation does not change the directory of the last question.
    // Rank before LIMIT, keeping missing paths in the non-local group.
    let mut stmt = db
        .prepare(
            "SELECT id, COALESCE(updated, started) AS activity, question
             FROM sessions WHERE question IS NOT NULL
             ORDER BY CASE WHEN ?1 IS NOT NULL AND ?1 = (
                 SELECT json_extract(message, '$.reminder.working_dir')
                 FROM trajectories WHERE session_id = sessions.id
                   AND json_extract(message, '$.reminder.kind') IN ('working_directory', 'shell_command')
                 ORDER BY position DESC LIMIT 1
             ) THEN 0 ELSE 1 END,
             rtrim(activity, 'Z') DESC, rowid DESC LIMIT ?2",
        )
        .map_err(io::Error::other)?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    stmt.query_map((cwd.and_then(Path::to_str), limit), |row| {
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
