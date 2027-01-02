//! Real HTTP → AgentWorker → terminal checks. Every response boundary is held
//! by the test until the relevant rendered state or side effect is observed.
use super::*;
use serde_json::{Value, json};

fn tool_delta(command: &str) -> Value {
    json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_fixture","type":"function","function":{"name":"bash","arguments":json!({"command":command}).to_string()}}]})
}

#[path = "streaming/server.rs"]
mod server;
#[path = "streaming/ui.rs"]
mod ui;
use server::{Action, SseServer};
use ui::{Ui, assert_bold_marker, assert_minimal_progress, normal_buffer_text, spinner};
#[path = "streaming/lifecycle.rs"]
mod lifecycle;
#[path = "streaming/plain.rs"]
mod plain;
#[path = "streaming/rendering.rs"]
mod rendering;
#[path = "streaming/routing.rs"]
mod routing;
#[path = "streaming/tools.rs"]
mod tools;

fn metric(screen: &vt100::Screen, name: &str, expected: &str) -> bool {
    screen.rows(0, screen.size().1).any(|row| {
        let mut fields = row.split('│').skip(1).map(str::trim);
        fields.next() == Some(name) && fields.next() == Some(expected)
    })
}

fn log_events(home: &Path) -> io::Result<Vec<Value>> {
    let db = rusqlite::Connection::open_with_flags(
        home.join(".theseus/logs/logs.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    let mut stmt = db
        .prepare("SELECT entry FROM events ORDER BY id")
        .map_err(io::Error::other)?;
    stmt.query_map([], |row| row.get::<_, String>(0))
        .map_err(io::Error::other)?
        .map(|row| Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?))
        .collect()
}

#[path = "streaming/skills.rs"]
mod skills;

#[path = "streaming/litellm.rs"]
mod litellm;

#[path = "streaming/followups.rs"]
mod followups;

#[path = "streaming/workspaces.rs"]
mod workspaces;
