//! Read-only session inspection. Never open a logging session or run retention.
use super::storage;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::io::{self, Write};
use std::path::Path;

#[derive(Serialize)]
pub(crate) struct SessionSummary {
    pub id: String,
    pub started: String,
    pub updated: Option<String>,
    pub messages: i64,
    pub logs: i64,
    pub first_question: Option<String>,
    #[serde(skip)]
    pub unique_prefix: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Export {
    Session,
    Logs,
    Trajectory,
}

fn reader(dir: &Path) -> io::Result<Option<Connection>> {
    if !dir.join(storage::FILE).try_exists()? {
        return Ok(None);
    }
    storage::connect(dir, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map(Some)
        .map_err(io::Error::other)
}

pub(crate) fn summaries(
    dir: &Path,
    limit: Option<usize>,
    with_trajectory: bool,
) -> io::Result<Vec<SessionSummary>> {
    let Some(db) = reader(dir)? else {
        return Ok(Vec::new());
    };
    // Count prefix collisions before filtering. sessions.question is the most
    // recent question for /resume, so extract the first prompt from the snapshot.
    let mut stmt = db
        .prepare(
            "WITH ids AS (
            SELECT id, started, updated, trajectory_bytes, rowid AS seq,
                   count(*) OVER (PARTITION BY substr(id,1,8)) = 1 AS unique_prefix
            FROM sessions
        )
        SELECT id, started, updated, unique_prefix,
            (SELECT count(*) FROM events WHERE session_id=ids.id) AS logs,
            (SELECT count(*) FROM trajectories WHERE session_id=ids.id) AS messages,
            (SELECT substr(CASE json_type(message,'$.content')
                WHEN 'text' THEN json_extract(message,'$.content')
                WHEN 'array' THEN (
                    SELECT group_concat(json_extract(value,'$.text'),'')
                    FROM json_each(message,'$.content') WHERE json_extract(value,'$.type')='text'
                ) END, 1, 512)
             FROM trajectories WHERE session_id=ids.id AND json_extract(message,'$.role')='user'
             ORDER BY position LIMIT 1) AS first_question
        FROM ids WHERE NOT ?1 OR trajectory_bytes>0 ORDER BY seq DESC LIMIT ?2",
        )
        .map_err(io::Error::other)?;
    let limit = limit.and_then(|n| i64::try_from(n).ok()).unwrap_or(-1);
    stmt.query_map((with_trajectory, limit), |row| {
        Ok(SessionSummary {
            id: row.get("id")?,
            started: row.get("started")?,
            updated: row.get("updated")?,
            messages: row.get("messages")?,
            logs: row.get("logs")?,
            first_question: row.get("first_question")?,
            unique_prefix: row.get("unique_prefix")?,
        })
    })
    .map_err(io::Error::other)?
    .collect::<rusqlite::Result<_>>()
    .map_err(io::Error::other)
}

fn not_found(selector: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("session '{selector}' not found"),
    )
}

fn resolve(db: &Connection, selector: &str) -> io::Result<String> {
    if selector == "latest" {
        // UTC timestamps omit trailing fractional zeros, including the decimal
        // point for exact seconds. Strip the Z to keep lexical ordering correct.
        return db
            .query_row(
                "SELECT id FROM sessions WHERE trajectory_bytes>0
             ORDER BY rtrim(updated,'Z') DESC, rowid DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(io::Error::other)?
            .ok_or_else(|| not_found(selector));
    }
    let mut stmt = db
        .prepare("SELECT id FROM sessions WHERE replace(id,'-','') LIKE ?1 LIMIT 2")
        .map_err(io::Error::other)?;
    let mut rows = stmt
        .query([format!("{selector}%")])
        .map_err(io::Error::other)?;
    let id = rows
        .next()
        .map_err(io::Error::other)?
        .ok_or_else(|| not_found(selector))?
        .get(0)
        .map_err(io::Error::other)?;
    if rows.next().map_err(io::Error::other)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ambiguous session ID '{selector}', use a longer prefix"),
        ));
    }
    Ok(id)
}

// Stream a consistent read snapshot, including sessions too large to fit in memory.
pub(crate) fn export(
    dir: &Path,
    mut out: impl Write,
    kind: Export,
    selector: Option<&str>,
) -> io::Result<()> {
    let Some(mut db) = reader(dir)? else {
        return match selector {
            Some(s) => Err(not_found(s)),
            None => out.write_all(b"[]\n"),
        };
    };
    let tx = db.transaction().map_err(io::Error::other)?;
    let selected = selector.map(|s| resolve(&tx, s)).transpose()?;
    let mut sessions = tx
        .prepare(
            "SELECT id,started,updated,trajectory_bytes FROM sessions
                  WHERE ?1 IS NULL OR id=?1 ORDER BY rowid",
        )
        .map_err(io::Error::other)?;
    let mut rows = sessions.query([&selected]).map_err(io::Error::other)?;
    if selected.is_none() {
        out.write_all(b"[")?;
    }
    let mut first = true;
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        if !first {
            out.write_all(b",")?;
        }
        first = false;
        let id: String = row.get(0).map_err(io::Error::other)?;
        if kind == Export::Trajectory && row.get::<_, i64>(3).map_err(io::Error::other)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no saved trajectory for session '{id}'"),
            ));
        }
        let started: String = row.get(1).map_err(io::Error::other)?;
        let updated: Option<String> = row.get(2).map_err(io::Error::other)?;
        write!(
            out,
            "{{\"id\":{},\"started\":{},\"timestamp\":{}",
            serde_json::to_string(&id)?,
            serde_json::to_string(&started)?,
            serde_json::to_string(&updated)?
        )?;
        for (part, field, sql) in [
            (
                Export::Logs,
                "events",
                "SELECT entry FROM events WHERE session_id=?1 ORDER BY id",
            ),
            (
                Export::Trajectory,
                "messages",
                "SELECT message FROM trajectories WHERE session_id=?1 ORDER BY position",
            ),
        ] {
            if kind != Export::Session && kind != part {
                continue;
            }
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
    if selected.is_none() {
        out.write_all(b"]")?;
    }
    out.write_all(b"\n")
}
