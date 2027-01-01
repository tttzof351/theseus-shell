//! Exercise the real CLI against a private database with predictable UUID collisions.
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Output},
};

const FIRST: &str = "abcdef12-0000-4000-8000-000000000001";
const SECOND: &str = "abcdef12-1000-4000-8000-000000000002";
const SHELL: &str = "fedcba98-0000-4000-8000-000000000003";

struct Home(PathBuf);

impl Home {
    fn empty() -> Self {
        let path = std::env::temp_dir().join(format!("theseus-cli-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_theseus"))
            .env("HOME", &self.0)
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }

    fn fails(&self, args: &[&str], expected: &str) {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
    }

    fn seeded() -> Self {
        let home = Self::empty();
        // Use the application's own schema, then make config loading fail if attempted.
        assert!(home.run(&["/exit"]).status.success());
        fs::write(home.0.join(".theseus/config.jsonc"), "invalid").unwrap();
        let db = Connection::open(home.0.join(".theseus/logs/logs.sqlite3")).unwrap();
        db.execute_batch("DELETE FROM events; DELETE FROM trajectories; DELETE FROM sessions;")
            .unwrap();
        for (id, day, updated) in [(FIRST, 1, Some(4)), (SECOND, 2, Some(2)), (SHELL, 3, None)] {
            let date = |d| format!("2026-01-{d:02}T00:00:00Z");
            let messages = match id {
                FIRST => vec![
                    json!({"config":{"model":"test"}}),
                    json!({"reminder":{"cwd":"/tmp"}}),
                    json!({"role":"user","content":[{"type":"text","text":"Первый\nвопрос"},{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,AA"}}]}),
                    json!({"role":"user","content":"last"}),
                ],
                SECOND => vec![json!({"role":"user","content":"second\u{1b}[2J"})],
                _ => vec![],
            };
            db.execute(
                "INSERT INTO sessions(id,started,updated,question,trajectory_bytes,owner_pid)
                VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    date(day),
                    updated.map(date),
                    updated.map(|_| "last"),
                    messages.len(),
                    (id == FIRST).then(std::process::id)
                ],
            )
            .unwrap();
            for (position, message) in messages.iter().enumerate() {
                db.execute(
                    "INSERT INTO trajectories VALUES(?1,?2,?3)",
                    params![id, position, message.to_string()],
                )
                .unwrap();
            }
            if id != SECOND {
                db.execute(
                    "INSERT INTO events(session_id,created,entry,bytes) VALUES(?1,0,?2,1)",
                    params![id, json!({"event":"session_start"}).to_string()],
                )
                .unwrap();
            }
        }
        home
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn help_shows_session_examples_without_starting_a_session() {
    let home = Home::empty();
    let help = home.ok(&["--help"]);
    assert_eq!(help, home.ok(&["-h"]));
    assert!(!help.contains('\x1b'));
    for line in help
        .lines()
        .filter(|line| line.trim_start().starts_with('-'))
    {
        assert!(line.starts_with("  -"), "misaligned flag: {line}");
    }
    assert!(
        help.lines()
            .all(|line| unicode_width::UnicodeWidthStr::width(line) <= 80)
    );
    for example in [
        "theseus --list-sessions --with-trajectory --limit 10",
        "theseus --export-trajectory latest > trajectory.json",
        "theseus --export-logs a8f31c02 > events.json",
        "theseus --export-session a8f31c02 > session.json",
        "theseus --export-logs > sessions.json",
    ] {
        assert!(help.contains(example), "missing example: {example}");
    }
    assert!(!home.0.join(".theseus").exists());
}

#[test]
fn help_styles_headings_and_options_only_on_color_terminals() {
    use portable_pty::{CommandBuilder, PtySize};

    let home = Home::empty();
    let plain = home.ok(&["--help"]);
    let rows = u16::try_from(plain.lines().count() + 1).unwrap();
    for (term, no_color) in [
        ("xterm-256color", false),
        ("xterm-256color", true),
        ("dumb", false),
    ] {
        let pair = theseus::shell::open_pty(PtySize {
            rows,
            cols: 80,
            ..PtySize::default()
        })
        .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_theseus"));
        cmd.arg("--help");
        cmd.env("HOME", &home.0);
        cmd.env("TERM", term);
        cmd.env("NO_COLOR", if no_color { "1" } else { "" });
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut output = String::new();
        pair.master
            .try_clone_reader()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert!(child.wait().unwrap().success());
        if no_color || term == "dumb" {
            assert_eq!(output.replace("\r\n", "\n"), plain);
        } else {
            assert!(output.contains("\x1b[1;32mUsage\x1b[0m"));
            assert!(output.contains("\x1b[1;36m--list-sessions\x1b[0m"));
            let mut terminal = vt100::Parser::new(rows, 80, 0);
            terminal.process(output.as_bytes());
            assert_eq!(terminal.screen().contents(), plain.trim_end());
        }
    }
}

#[test]
fn list_shows_shell_only_sessions_and_unambiguous_ids_even_when_filtered() {
    let home = Home::seeded();
    let list = home.json(&["--list-sessions", "--json"]);
    assert_eq!(list.as_array().unwrap().len(), 3);
    assert_eq!(list[0]["id"], SHELL);
    assert_eq!(list[0]["messages"], 0);
    assert_eq!(list[0]["logs"], 1);
    assert!(list[0]["first_question"].is_null());
    assert_eq!(list[2]["messages"], 4);
    assert_eq!(list[2]["first_question"], "Первый\nвопрос");
    let table = home.ok(&["--list-sessions"]);
    assert!(table.contains("fedcba98 ") && table.contains("Первый вопрос"));
    assert!(!table.contains('\u{1b}'));
    let filtered = home.ok(&["--list-sessions", "--limit", "1", "--with-trajectory"]);
    assert_eq!(filtered.lines().count(), 2);
    let id = filtered
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    assert_eq!(home.json(&["--export-session", id])["id"], SECOND);
}

#[test]
fn exports_select_the_same_snapshot_by_full_short_and_latest_id() {
    let home = Home::seeded();
    let all = home.json(&["--export-logs"]);
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(all[0]["id"], FIRST);
    assert_eq!(all[0]["messages"][3]["content"], "last");
    assert_eq!(all[0]["events"][0]["event"], "session_start");
    for id in [FIRST, "ABCDEF12-0", "abcdef120", "latest"] {
        assert_eq!(home.json(&["--export-session", id]), all[0]);
        let trajectory = home.json(&["--export-trajectory", id]);
        assert_eq!(trajectory["messages"], all[0]["messages"]);
        assert!(trajectory.get("events").is_none());
        let logs = home.json(&["--export-logs", id]);
        assert_eq!(logs["events"], all[0]["events"]);
        assert!(logs.get("messages").is_none());
    }
    assert_eq!(home.json(&["--export-session", "fedcba98"]), all[2]);
    assert_eq!(home.json(&["--export-logs", SECOND])["events"], json!([]));
    home.fails(&["--export-trajectory", SHELL], "trajectory");
    home.fails(&["--export-session", "abcdef12"], "ambiguous");
    home.fails(&["--export-logs", "bad00000"], "not found");
    assert_eq!(home.json(&["--export-logs"]), all);
}

#[test]
fn empty_and_invalid_queries_do_not_start_the_application() {
    let home = Home::empty();
    for args in [&["--list-sessions", "--json"][..], &["--export-logs"]] {
        assert_eq!(home.json(args), json!([]));
    }
    home.fails(&["--export-session", "latest"], "not found");
    for args in [
        &["--export-session"][..],
        &["--export-trajectory"],
        &["--export-session", "abc", "extra"],
        &["--export-logs", "%"],
        &["--export-logs", ""],
        &["--export-logs", "--json"],
        &["--list-sessions", "--limit", "-1"],
        &["--list-sessions", "--limit"],
        &["--list-sessions", "--json", "--json"],
        &["--config", "x", "--list-sessions"],
        &["--export-session", "latest", "-p", "hello"],
    ] {
        home.fails(args, "theseus:");
    }
    assert!(!home.0.join(".theseus").exists());
}

#[test]
fn workspace_management_and_read_only_queries_do_not_open_config_or_start_sessions() {
    let home = Home::seeded();
    for args in [
        &["--workspace"][..],
        &["-w", "default", "--workspace=other"],
        &["--clone", "default"],
        &["--create-workspace", "test", "--list-workspaces"],
        &["--list-workspaces", "--config", "foo"],
        &["-w", "default", "--create-workspace", "work"],
        &["-p", "hello", "--rename-workspace", "default", "new"],
    ] {
        home.fails(args, "theseus:");
    }
    home.ok(&["--create-workspace", "work"]);
    home.fails(&["--delete-workspace", "work"], "confirmation");
    let root = home.0.join(".theseus/workspaces/work");
    fs::write(root.join("config.jsonc"), "invalid").unwrap();
    assert_eq!(home.json(&["--workspace=work", "--export-logs"]), json!([]));
    home.fails(
        &["-w", "work", "--export-trajectory", "latest"],
        "not found",
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(home.json(&["--export-session", "latest"])["id"], FIRST);
    assert_eq!(home.ok(&["--list-workspaces"]), "* default\n  work\n");
}
