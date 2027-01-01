//! Session ownership and incremental storage. Diagnostics and resumable
//! conversations have separate retention budgets in the same database.
mod legacy;
mod query;
mod retention;
mod storage;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingSettings {
    pub enabled: bool,
    pub max_events_size_mb: usize,
    pub max_events_age_days: usize,
    pub max_trajectories_size_mb: usize,
    pub max_trajectories: usize,
}

impl Default for LoggingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_events_size_mb: 100,
            max_events_age_days: 14,
            max_trajectories_size_mb: 500,
            max_trajectories: 100,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppLogger {
    inner: Option<Arc<Session>>,
}

#[derive(Debug)]
struct Session {
    id: String,
    settings: LoggingSettings,
    db: Mutex<Connection>,
    cleanup: Option<thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // The last clone, including agent and MCP workers, has been released.
        let db = self.db.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute("UPDATE sessions SET owner_pid=NULL WHERE id=?1", [&self.id]);
        if let Some(cleanup) = self.cleanup.take() {
            let _ = cleanup.join();
        }
    }
}

impl AppLogger {
    pub fn start_session() -> io::Result<Self> {
        Self::configured(LoggingSettings::default())
    }

    pub(crate) fn configured(settings: LoggingSettings) -> io::Result<Self> {
        Self::start_in(&default_logs_dir()?, settings)
    }

    pub(crate) fn start_in(dir: &Path, settings: LoggingSettings) -> io::Result<Self> {
        if !settings.enabled {
            return Ok(Self { inner: None });
        }
        let db = storage::open(dir)?;
        let id = uuid::Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO sessions(id,started,owner_pid) VALUES (?1,?2,?3)",
            params![id, stamp(), std::process::id()],
        )
        .map_err(io::Error::other)?;
        let directory = dir.to_owned();
        let cleanup = thread::Builder::new()
            .name("log-retention".into())
            .spawn(move || {
                let _ = legacy::cleanup(&directory, legacy::other_session);
                if let Err(error) = retention::run(&directory, settings) {
                    eprintln!("Log cleanup failed: {error}");
                }
            })
            .ok();
        let logger = Self {
            inner: Some(Arc::new(Session {
                id,
                settings,
                db: Mutex::new(db),
                cleanup,
            })),
        };
        logger.event("info", "session_start", json!({}))?;
        Ok(logger)
    }

    pub(crate) fn next_session(&self) -> io::Result<Self> {
        match &self.inner {
            Some(s) => Self::configured(s.settings),
            None => Ok(self.clone()),
        }
    }

    pub(crate) fn id(&self) -> Option<&str> {
        self.inner.as_ref().map(|s| s.id.as_str())
    }

    pub fn event(&self, level: &str, event: &str, fields: Value) -> io::Result<()> {
        let Some(session) = &self.inner else {
            return Ok(());
        };
        let entry = serde_json::to_string(&json!({
            "timestamp": stamp(), "level": level, "event": event, "fields": fields,
        }))?;
        let db = session.db.lock().unwrap_or_else(|e| e.into_inner());
        db.execute(
            "INSERT INTO events(session_id,created,entry,bytes) VALUES (?1,unixepoch(),?2,?3)",
            params![session.id, entry, entry.len()],
        )
        .map_err(io::Error::other)?;
        Ok(())
    }

    // A zero offset replaces the snapshot atomically (resume/reset). Normal
    // tool turns only serialize and insert the newly appended messages.
    pub(crate) fn append<T: Serialize>(
        &self,
        offset: usize,
        messages: &[T],
        question: Option<&str>,
    ) -> io::Result<()> {
        let Some(session) = &self.inner else {
            return Ok(());
        };
        if messages.is_empty() {
            return Ok(());
        }
        let rows = messages
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()?;
        let mut db = session.db.lock().unwrap_or_else(|e| e.into_inner());
        storage::append(&mut db, &session.id, offset, &rows, question).map_err(io::Error::other)
    }
}

pub fn default_logs_dir() -> io::Result<PathBuf> {
    env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".theseus/logs"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))
}

fn stamp() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("UTC timestamp")
}

pub(crate) use query::{Export, export, summaries};
pub(crate) use storage::{list, read_messages};
#[cfg(test)]
mod tests;
