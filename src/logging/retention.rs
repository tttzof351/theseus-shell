//! Only closed sessions are eligible. A live tab can exceed a budget, but
//! cannot evict another live tab or consume the archive's entire allowance.
use super::{LoggingSettings, storage};
use rusqlite::{OpenFlags, TransactionBehavior, params};
use std::{io, path::Path};

fn budget(amount: usize, unit: usize) -> i64 {
    i64::try_from(amount.saturating_mul(unit)).unwrap_or(i64::MAX)
}

pub(super) fn run(dir: &Path, limits: LoggingSettings) -> rusqlite::Result<()> {
    let mut db = storage::connect(dir, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Never infer inactivity from age. EPERM and ambiguous errors (including
    // PID reuse) err on the side of retaining data. No signal is delivered.
    let owners = tx
        .prepare("SELECT DISTINCT owner_pid FROM sessions WHERE owner_pid IS NOT NULL")?
        .query_map([], |r| r.get::<_, i32>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for pid in owners {
        if pid > 0
            && unsafe { libc::kill(pid, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            tx.execute(
                "UPDATE sessions SET owner_pid=NULL WHERE owner_pid=?1",
                [pid],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM events WHERE created < unixepoch()-?1
        AND session_id IN (SELECT id FROM sessions WHERE owner_pid IS NULL)",
        [budget(limits.max_events_age_days, 86400)],
    )?;
    let event_limit = budget(limits.max_events_size_mb, 1024 * 1024);
    let total: i64 = tx.query_row(
        "SELECT COALESCE(SUM(bytes),0) FROM events JOIN sessions ON sessions.id=events.session_id
        WHERE owner_pid IS NULL",
        [],
        |r| r.get(0),
    )?;
    if total > event_limit {
        tx.execute(
            "DELETE FROM events WHERE id IN (
            SELECT id FROM (
                SELECT events.id, SUM(bytes) OVER (ORDER BY events.id DESC) AS size
                FROM events JOIN sessions ON sessions.id=events.session_id WHERE owner_pid IS NULL
            ) WHERE size>?1)",
            [event_limit],
        )?;
    }
    tx.execute_batch("CREATE TEMP TABLE expired(id TEXT PRIMARY KEY) WITHOUT ROWID;")?;
    tx.execute(
        "INSERT INTO expired
        SELECT id FROM (
            SELECT id, ROW_NUMBER() OVER newest AS n, SUM(trajectory_bytes) OVER newest AS size
            FROM sessions WHERE owner_pid IS NULL AND trajectory_bytes>0
            WINDOW newest AS (ORDER BY updated DESC, rowid DESC)
        ) WHERE n>?1 OR size>?2",
        params![
            budget(limits.max_trajectories, 1),
            budget(limits.max_trajectories_size_mb, 1024 * 1024)
        ],
    )?;
    tx.execute_batch(
        "DELETE FROM trajectories WHERE session_id IN expired;
        UPDATE sessions SET question=NULL, updated=NULL, trajectory_bytes=0 WHERE id IN expired;
        DELETE FROM sessions WHERE owner_pid IS NULL AND trajectory_bytes=0
            AND NOT EXISTS(SELECT 1 FROM events WHERE session_id=sessions.id);",
    )?;
    tx.commit()?;
    db.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
}
