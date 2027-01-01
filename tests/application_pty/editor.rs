use super::*;

#[test]
fn startup_and_help_show_identical_info_with_inline_suggestions() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    app.write("/help\r")?;
    app.wait_until(|bytes| {
        settled_prompt_is_visible(bytes)
            && terminal_history_rows(bytes).join("\n").matches('╯').count() >= 2
    })?;
    let history = terminal_history_rows(&app.transcript()).join("\n");
    let boxes: Vec<_> = history
        .split('╭')
        .skip(1)
        .map(|s| s.split_once('╯').unwrap().0)
        .collect();
    assert_eq!(boxes.len(), 2);
    assert_eq!(boxes[0], boxes[1]);
    assert!(
        boxes[0].contains("/history") && boxes[0].contains("browse history and output (Ctrl+R)")
    );
    assert!(boxes[0].contains("Inline autosuggestions from history"));
    assert!(boxes[0].contains("→ accept all · Alt+→ accept word · Esc dismiss"));
    app.exit()
}

#[test]
fn multiline_history_keeps_one_prompt_without_end_on_submit_or_cancel() -> io::Result<()> {
    for (command, kind, mode, text) in [
        ("/ask", "agent", "multi_line_ask", "Explain FIRST\n\nSECOND"),
        (
            "/shell",
            "shell",
            "multi_line_shell",
            "printf FIRST\n\nfalse",
        ),
    ] {
        for finish in ["\r", "\x03"] {
            let mut shell = ApplicationPty::start()?;
            let expected = serde_json::json!([{"text": text, "kind": kind, "mode": mode}]);
            shell.write(&format!("{command}\r"))?;
            shell.write(&format!("\x1b[200~{text}\n/end\x1b[201~"))?;
            shell.wait_until(|bytes| {
                screen_rows(bytes)
                    .iter()
                    .rfind(|row| !row.is_empty())
                    .is_some_and(|row| row.trim() == "· /end")
            })?;
            let history = serde_json::Value::Array(history_entries(&shell.home)?);
            assert_eq!(history, expected, "draft for {command}");

            shell.write(finish)?;
            shell.wait_until(settled_prompt_is_visible)?;
            let history = serde_json::Value::Array(history_entries(&shell.home)?);
            assert_eq!(history, expected, "finished history for {command}");

            // Up restores the prompt body; Down returns to the empty input.
            shell.write("\x1b[A")?;
            let last_line = format!("· {}", text.lines().last().unwrap());
            shell.wait_until(|bytes| {
                screen_rows(bytes)
                    .iter()
                    .rfind(|row| !row.is_empty())
                    .is_some_and(|row| row.trim() == last_line)
            })?;
            shell.write("\x1b[B")?;
            shell.wait_until(settled_prompt_is_visible)?;
            shell.exit()?;
        }
    }
    Ok(())
}

#[test]
fn ctrl_l_clears_virtual_transcript_and_preserves_current_input() -> io::Result<()> {
    const MARKER: &str = "VISIBLE_BEFORE_CTRL_L";
    const DRAFT: &str = "kept-draft";

    let mut shell = ApplicationPty::start()?;
    let marker_offset = shell.transcript_len();
    shell.write("printf 'VISIBLE_BEFORE_CTRL_L\\n'\r")?;
    let before_clear = shell.wait_until(|bytes| {
        bytes
            .get(marker_offset..)
            .is_some_and(|tail| find_bytes(tail, MARKER.as_bytes()).is_some())
            && settled_prompt_is_visible(bytes)
    })?;
    assert!(
        screen_text(&before_clear).contains(MARKER),
        "test fixture did not place its marker on screen"
    );

    shell.write(DRAFT)?;
    shell.wait_until(|bytes| {
        screen_text(bytes).contains(&format!("tester theseus-shell> {DRAFT}"))
    })?;

    let clear_offset = shell.transcript_len();
    shell.write("\x0c")?;
    let after_clear = shell.wait_until(|bytes| {
        bytes.len() > clear_offset
            && !screen_text(bytes).contains(MARKER)
            && settled_prompt_is_visible(bytes)
    })?;
    let screen = screen_text(&after_clear);

    assert!(
        !screen.contains(MARKER),
        "Ctrl+L cleared the physical terminal but the redraw restored the old VirtualScreen transcript:\n{screen}"
    );
    assert!(
        screen.contains(&format!("tester theseus-shell> {DRAFT}")),
        "Ctrl+L lost the current editor input:\n{screen}"
    );

    shell.exit()
}

#[test]
fn clear_removes_existing_virtual_transcript() -> io::Result<()> {
    const MARKER: &str = "VISIBLE_BEFORE_CLEAR";

    let mut shell = ApplicationPty::start()?;
    let marker_offset = shell.transcript_len();
    shell.write("printf 'VISIBLE_BEFORE_CLEAR\\n'\r")?;
    let before_clear = shell.wait_until(|bytes| {
        bytes
            .get(marker_offset..)
            .is_some_and(|tail| find_bytes(tail, MARKER.as_bytes()).is_some())
            && settled_prompt_is_visible(bytes)
    })?;
    assert!(
        screen_text(&before_clear).contains(MARKER),
        "test fixture did not place its marker on screen"
    );

    let clear_offset = shell.transcript_len();
    shell.write("clear\r")?;
    let after_clear = shell.wait_until(|bytes| {
        bytes
            .get(clear_offset..)
            .is_some_and(|tail| find_bytes(tail, b"\x1b[2J").is_some())
            && settled_prompt_is_visible(bytes)
    })?;
    let screen = screen_text(&after_clear);

    assert!(
        !screen.contains(MARKER),
        "clear briefly cleared the physical terminal, but the next diff frame restored the old VirtualScreen transcript:\n{screen}"
    );

    shell.exit()
}

#[test]
fn startup_migrates_history_and_all_model_catalogs_before_the_first_prompt() -> io::Result<()> {
    let home = temp_home()?;
    cache_router_catalog(&home, "router/model")?;
    cache_key_catalog(&home, "fireworks", "fixture", &["fireworks/model"])?;
    cache_key_catalog(&home, "zai", "fixture", &["glm"])?;
    cache_key_catalog(&home, "zai", "other-key", &["other-glm"])?;
    let dir = home.join(".theseus/persist");
    fs::write(
        dir.join("history_command_v2.json"),
        r#"[{"text":"echo imported","kind":"shell","mode":"single_line"}]"#,
    )?;
    let mut app = ApplicationPty::start_with_home_and_cwd(
        home.clone(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )?;
    let files = fs::read_dir(&dir)?
        .map(|file| file.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(files, ["persist.sqlite3"]);
    let db = rusqlite::Connection::open(dir.join("persist.sqlite3")).unwrap();
    let count: usize = db
        .query_row("SELECT count(*) FROM model_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 4);
    assert_eq!(history_entries(&home)?[0]["text"], "echo imported");
    app.write("\x1b[A")?;
    app.wait_until(|bytes| screen_text(bytes).contains("echo imported"))?;
    app.write("\x03")?;
    drop(db);
    app.exit()
}

#[test]
fn reset_applies_history_limits_to_saved_and_future_output() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let path = app.home.join(".theseus/config.jsonc");
    let db = rusqlite::Connection::open_with_flags(
        app.home.join(".theseus/persist/persist.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(io::Error::other)?;
    let output = || {
        db.query_row(
            "SELECT output FROM history WHERE shared=1 ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .map_err(io::Error::other)
    };
    app.write("printf 'HEAD%3000s%s\\n' '' FIRST_END\r")?;
    app.wait_until(|bytes| {
        settled_prompt_is_visible(bytes) && output().is_ok_and(|s| s.contains("FIRST_END"))
    })?;
    assert!(output()?.len() > 3000);
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["history_settings"] = serde_json::json!({"max_shared_entries":1,"max_output_size_kb":1});
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    app.write("/reset\r")?;
    app.wait_until(|bytes| {
        screen_text(bytes).contains("Agent context has been reset")
            && settled_prompt_is_visible(bytes)
    })?;
    let saved = output()?;
    assert!(saved.len() <= 1024 && saved.contains("HEAD") && saved.contains("FIRST_END"));
    app.write("printf 'HEAD%3000s%s\\n' '' SECOND_END\r")?;
    app.wait_until(|bytes| {
        settled_prompt_is_visible(bytes) && output().is_ok_and(|s| s.contains("SECOND_END"))
    })?;
    assert!(output()?.len() <= 1024);
    assert_eq!(
        db.query_row("SELECT count(*) FROM history WHERE shared=1", [], |r| r
            .get::<_, i64>(0))
            .map_err(io::Error::other)?,
        1
    );
    drop(db);
    app.exit()
}
