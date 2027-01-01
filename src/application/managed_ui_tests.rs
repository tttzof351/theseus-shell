//! End-to-end PTY tests of a replaceable backend, without a production test mode.

use super::{Application, event_loop::run_interactive_application};
use crate::{agent::AgentConfig, common};
use crate::{
    agent::worker::AgentWorker,
    common::{
        cancellation::CancellationEvent,
        events::{BlockKind, EventSink, Outcome, OutputEvent},
    },
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use std::{
    io::Read,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);

mod lifecycle_tests;
mod mixed_output_tests;

mod fixture;
mod support;
use support::{UiPty, assert_responsive, waiting_spinner_is_visible};
mod markdown_tests;
mod operation_tests;
mod responsiveness_tests;
mod shell_tests;

#[test]
#[ignore = "subprocess entry point for the managed UI PTY tests"]
fn fixture_child() {
    fixture::run_fixture();
}

fn seed_trajectory(ui: &UiPty, question: &str, answer: &str) {
    let logger = crate::logging::AppLogger::start_in(
        &ui.directory.join(".theseus/logs"),
        Default::default(),
    )
    .unwrap();
    let messages = [
        json!({"role":"system","content":"fixture system"}),
        json!({"role":"user","content":question}),
        json!({"role":"assistant","content":answer}),
    ];
    logger.append(0, &messages, Some(question)).unwrap();
}

fn logged_events(ui: &UiPty) -> Vec<Value> {
    let db = rusqlite::Connection::open_with_flags(
        ui.directory.join(".theseus/logs/logs.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut stmt = db.prepare("SELECT entry FROM events ORDER BY id").unwrap();
    stmt.query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
        .collect()
}
