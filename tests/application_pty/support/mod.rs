mod http;
mod pty;
mod screen;

pub(crate) use http::{
    held_json_fixture, held_json_fixture_after_answer, interrupted_agent_fixture,
};
pub(crate) use pty::{ApplicationPty, SIZE, WAIT_TIMEOUT, temp_home};
pub(crate) use screen::{
    find_bytes, is_waiting_spinner, output_marker_column, screen_rows, screen_text,
    settled_prompt_is_visible, terminal_history_rows, waiting_spinner_row,
};

use std::{
    io, thread,
    time::{Duration, Instant},
};

// Tool rows have a light background. Only the terminal default foreground
// is replaced for contrast, including the unstyled prompt separator.
pub(crate) fn tool_foreground(color: vt100::Color) -> vt100::Color {
    match color {
        vt100::Color::Default => vt100::Color::Rgb(32, 42, 52),
        other => other,
    }
}

pub(crate) fn wait_cli_exit(
    mut child: std::process::Child,
    deadline: Duration,
) -> io::Result<std::process::Output> {
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output();
        }
        if started.elapsed() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "CLI failed to stop: {}",
                    String::from_utf8_lossy(&output.stderr)
                ),
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn cache_router_catalog(home: &std::path::Path, model: &str) -> io::Result<()> {
    use std::fs;
    let dir = home.join(".theseus/persist");
    fs::create_dir_all(&dir)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    fs::write(
        dir.join("openrouter_models.json"),
        serde_json::to_vec(&serde_json::json!({
            "fetched_at_unix": now.as_secs(),
            "models": [{"id":"other/model"}, {"id":model}]
        }))?,
    )
}

pub(crate) fn cache_key_catalog(
    home: &std::path::Path,
    provider: &str,
    key: &str,
    ids: &[&str],
) -> io::Result<()> {
    use aws_lc_rs::digest;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let dir = home.join(".theseus/persist");
    std::fs::create_dir_all(&dir)?;
    let hash = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, key.as_bytes()));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let models: Vec<_> = ids.iter().map(|id| serde_json::json!({"id":id})).collect();
    std::fs::write(
        dir.join(format!("{provider}_models_{hash}.json")),
        serde_json::to_vec(&serde_json::json!({
            "fetched_at_unix":now.as_secs(), "models":models,
        }))?,
    )
}

pub(crate) fn history_entries(home: &std::path::Path) -> io::Result<Vec<serde_json::Value>> {
    let db = rusqlite::Connection::open_with_flags(
        home.join(".theseus/persist/persist.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    let mut statement = db
        .prepare("SELECT command,kind,mode FROM history ORDER BY id")
        .map_err(io::Error::other)?;
    statement
        .query_map([], |row| {
            Ok(serde_json::json!({
                "text": row.get::<_,String>(0)?,
                "kind": row.get::<_,String>(1)?,
                "mode": row.get::<_,String>(2)?,
            }))
        })
        .map_err(io::Error::other)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(io::Error::other)
}
