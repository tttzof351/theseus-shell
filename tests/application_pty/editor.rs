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

    shell.write("\x03")?;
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

#[test]
fn ghostty_repaints_the_whole_preview_when_switching_from_paper_to_ember() -> io::Result<()> {
    let mut app = ApplicationPty::start_ghostty()?;
    app.write("/themes\rpaper\r\r")?;
    app.wait_until(|b| find_bytes(b, b"\x1b]11;?").is_some())?;
    app.write("\x1b]10;rgb:0/0/0\x07\x1b]11;rgb:f/f/f\x07\x1b]12;rgb:0/0/0\x07")?;
    app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;#FAF3E5").is_some() && settled_prompt_is_visible(b)
    })?;
    app.write("/themes\r")?;
    let menu = app.wait_until(|b| {
        let screen = screen_text(b);
        screen.contains("Current — Paper") && screen.contains("── Dark themes")
    })?;
    // Current, System, seven light presets, then Dark, Ocean and Ember.
    app.write(&"\x1b[B".repeat(11))?;
    let preview = app.wait_until(|b| {
        let frame = &b[menu.len()..];
        find_bytes(frame, b"\x1b]11;#261F1D").is_some()
            && frame.ends_with(b"\x1b[?2026l")
            && screen_text(b).contains("> Ember")
    })?;
    let frame = String::from_utf8_lossy(&preview[menu.len()..]);
    let update = frame.rsplit_once("\x1b[?2026h").unwrap().1;
    let (_, painted) = update.split_once("\x1b]11;#261F1D").unwrap();
    assert!(painted.contains("\x1b[1;1H\x1b[J"));
    assert!(painted.contains("\x1b]133;P;k=i\x07"));
    assert!(painted.contains("tester") && painted.contains("Current"));
    assert!(painted.contains("120 minutes"));
    assert!(!painted.contains("\x1b]133;A"));
    assert!(!painted.contains("\x1b[2J"));
    app.write("\x1b")?;
    app.wait_until(|b| {
        find_bytes(&b[preview.len()..], b"\x1b]11;#FAF3E5").is_some()
            && settled_prompt_is_visible(b)
    })?;
    app.exit()
}

#[test]
fn themes_preview_cancel_save_and_restore_terminal_colors() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let path = app.home.join(".theseus/config.jsonc");
    let original = fs::read(&path)?;
    assert!(find_bytes(&app.transcript(), b"\x1b]11;?").is_none());
    let trace = xterm::Trace::default();
    app.write("/themes\r")?;
    let groups = app.wait_until(|b| screen_text(b).contains("── Dark themes ─"))?;
    trace.checkpoint(groups.len(), "groups");
    app.write("dark")?;
    // Finish the preview before replying. No more keys should be necessary
    // to repaint text once the terminal actually switches its base colors.
    let before_reply = app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;?").is_some()
            && screen_text(b).contains("Search: dark")
            && b.ends_with(b"\x1b[?25l")
    })?;
    trace.checkpoint(before_reply.len(), "pending");
    app.write("\x1b]11;rgb:aaaa/bbbb/")?;
    app.write("cccc\x07\x1b]12;rgb:01/02/03\x1b\\\x1b]10;rgb:0000/1111/2222\x1b\\")?;
    let preview = app.wait_until(|b| {
        let screen = screen_text(b);
        let update = &b[before_reply.len()..];
        find_bytes(update, b"\x1b]11;#1E1E2E").is_some()
            && find_bytes(update, b"tester").is_some()
            && find_bytes(update, b"\x1b[?2026l").is_some()
            && screen.contains("Search: dark")
            && screen.contains("120 minutes")
            && !screen.contains("Light themes")
    })?;
    trace.checkpoint(preview.len(), "preview");
    app.write("\x7f\x7f\x7f\x7fember")?;
    let ember = app.wait_until(|b| {
        let screen = screen_text(b);
        find_bytes(b, b"\x1b]11;#261F1D").is_some()
            && screen.contains("Search: ember")
            && screen.contains("> Ember")
            && screen.contains("120 minutes")
    })?;
    trace.checkpoint(ember.len(), "ember");
    app.write("\x7f\x7f\x7f\x7f\x7fnebula")?;
    let nebula = app.wait_until(|b| {
        let screen = screen_text(b);
        find_bytes(&b[ember.len()..], b"\x1b]11;#211731").is_some()
            && screen.contains("Search: nebula")
            && screen.contains("> Nebula")
            && screen.contains("120 minutes")
    })?;
    trace.checkpoint(nebula.len(), "nebula");
    assert_eq!(fs::read(&path)?, original);
    app.write("\x03")?;
    let cancelled = app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;rgb:aaaa/bbbb/cccc").is_some() && settled_prompt_is_visible(b)
    })?;
    trace.checkpoint(cancelled.len(), "cancelled");
    assert_eq!(fs::read(&path)?, original);
    let offset = app.transcript_len();
    app.write("/themes\rdark\r")?;
    let saved = app.wait_until(|b| {
        find_bytes(&b[offset..], b"\x1b]11;#1E1E2E").is_some()
            && screen_text(b).contains("Message backgrounds · 2/2")
            && screen_text(b).contains("> Dark")
            && screen_text(b).contains("120 minutes")
    })?;
    assert!(find_bytes(&saved[offset..], b"\x1b]11;?").is_none());
    let config: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(config["palette"]["canvas"], "#1E1E2E");
    assert_eq!(config["shell_settings"]["background"], "#palette:canvas");
    assert!(config["shell_settings"].get("theme").is_none());
    trace.checkpoint(saved.len(), "saved");

    assert_eq!(
        config["shell_settings"]["message_palette"]["user"],
        "#palette:message-user"
    );
    assert_eq!(config["palette"]["message-user"], "#352E49");
    app.write("ocean")?;
    let messages = app.wait_until(|b| {
        let screen = screen_text(b);
        screen.contains("Message backgrounds · 2/2")
            && screen.contains("> Ocean")
            && screen.contains("120 minutes")
    })?;
    trace.checkpoint(messages.len(), "messages");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)?,
        config
    );
    app.write("\r")?;
    let applied = app.wait_until(|b| b.len() > messages.len() && settled_prompt_is_visible(b))?;
    assert!(find_bytes(&applied[saved.len()..], b"\x1b]11;").is_none());
    let themed: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(themed["palette"]["canvas"], config["palette"]["canvas"]);
    assert_eq!(
        themed["shell_settings"]["message_palette"]["user"],
        "#palette:message-user"
    );
    assert_eq!(themed["palette"]["message-user"], "#282F51");

    app.write("/themes\r\r")?;
    app.wait_until(|b| screen_text(b).contains("Current — Ocean"))?;
    app.write("off")?;
    let off = app.wait_until(|b| {
        let screen = screen_text(b);
        screen.contains("> Off") && screen.contains("120 minutes")
    })?;
    trace.checkpoint(off.len(), "off");
    app.write("\x03")?;
    app.wait_until(settled_prompt_is_visible)?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)?,
        themed
    );
    app.write("/themes\rink\r")?;
    app.wait_until(|b| {
        screen_text(b).contains("Message backgrounds · 2/2") && screen_text(b).contains("> Ink")
    })?;
    app.write("paper")?;
    let mixed = app.wait_until(|b| {
        screen_text(b).contains("> Paper") && screen_text(b).contains("120 minutes")
    })?;
    trace.checkpoint(mixed.len(), "mixed");
    app.write("\x1b")?;
    let ink = app.wait_until(|b| {
        find_bytes(&b[saved.len()..], b"\x1b]11;#07090B").is_some() && settled_prompt_is_visible(b)
    })?;
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(
        updated["shell_settings"]["message_palette"]["user"],
        "#palette:message-user"
    );
    assert_eq!(updated["palette"]["message-user"], "#281D39");
    assert_eq!(updated["shell_settings"]["message_backgrounds"], true);
    app.write("/help\r")?;
    let help = app.wait_until(|b| {
        b.len() > ink.len()
            && screen_text(b).contains("Inline autosuggestions from history")
            && settled_prompt_is_visible(b)
    })?;
    trace.checkpoint(help.len(), "ink-help");
    app.write("/themes\rsystem")?;
    let system = app.wait_until(|b| {
        find_bytes(&b[help.len()..], b"\x1b]11;rgb:aaaa/bbbb/cccc").is_some()
            && screen_text(b).contains("Search: system")
            && find_bytes(&b[help.len()..], b"\x1b[?2026l").is_some()
    })?;
    trace.checkpoint(system.len(), "system");
    trace.export("themes", &system)?;
    app.write("\x03")?;
    let restored = app.wait_until(|b| {
        find_bytes(&b[system.len()..], b"\x1b]11;#07090B").is_some() && settled_prompt_is_visible(b)
    })?;
    app.write("/exit\r")?;
    app.wait_until(|b| {
        let tail = &b[restored.len()..];
        find_bytes(tail, b"\x1b]10;rgb:0000/1111/2222\x1b\\").is_some()
            && find_bytes(tail, b"\x1b]11;rgb:aaaa/bbbb/cccc\x1b\\").is_some()
            && find_bytes(tail, b"\x1b]12;rgb:01/02/03\x1b\\").is_some()
    })?;
    app.wait_for_exit()
}

#[test]
fn themes_respect_no_color_and_dumb_terminals() -> io::Result<()> {
    for start in [
        ApplicationPty::start_without_color,
        ApplicationPty::start_dumb,
    ] {
        let mut app = start()?;
        app.write("/themes\rocean")?;
        let preview = app.wait_until(|b| screen_text(b).contains("120 minutes"))?;
        for code in 10..=12 {
            assert!(find_bytes(&preview, format!("\x1b]{code};").as_bytes()).is_none());
        }
        app.write("\x1b")?;
        app.wait_until(settled_prompt_is_visible)?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn themes_confirm_concurrent_edits_and_avoid_overwriting_other_settings() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let path = app.home.join(".theseus/config.jsonc");
    app.write("/themes\rpaper")?;
    app.wait_until(|b| screen_text(b).contains("120 minutes"))?;
    let mut changed: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    changed["shell_settings"]["cursor"] = serde_json::json!("#123456");
    changed["shell_settings"]["tool_output_lines"] = serde_json::json!(42);
    let bytes = serde_json::to_vec_pretty(&changed)?;
    fs::write(&path, &bytes)?;
    app.write("\r")?;
    app.wait_until(|b| screen_text(b).contains("Colors changed on disk"))?;
    assert_eq!(fs::read(&path)?, bytes);
    app.write("\r\r")?;
    app.wait_until(settled_prompt_is_visible)?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["shell_settings"]["tool_output_lines"], 42);
    assert_eq!(saved["palette"]["canvas"], "#FAF3E5");
    assert!(find_bytes(&app.transcript(), b"\x1b]11;#").is_none());
    app.exit()
}

#[test]
fn themes_follow_workspace_without_reprobing_or_leaking_styles() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let created = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", &app.home)
        .args(["--create-workspace", "work"])
        .output()?;
    assert!(created.status.success());
    app.write("/themes\rink\r\r")?;
    app.wait_until(|b| find_bytes(b, b"\x1b]11;?").is_some())?;
    app.write("\x1b]10;rgb:0/1/2\x07\x1b]11;rgb:3/4/5\x07\x1b]12;rgb:6/7/8\x07")?;
    app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;#07090B").is_some() && settled_prompt_is_visible(b)
    })?;
    let offset = app.transcript_len();
    app.write("/workspace work\r")?;
    app.wait_until(|b| {
        find_bytes(&b[offset..], b"\x1b]11;rgb:3/4/5").is_some()
            && screen_text(b).contains("tester [work] theseus-shell>")
    })?;
    let start = app.transcript_len();
    app.write("/workspace default\r")?;
    let b = app.wait_until(|b| {
        find_bytes(&b[start..], b"\x1b]11;#07090B").is_some() && settled_prompt_is_visible(b)
    })?;
    assert!(find_bytes(&b[offset..], b"\x1b]11;?").is_none());
    app.exit()
}

#[test]
fn themes_manual_background_survives_restart_preview_and_system_reset() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let home = app.home.clone();
    let path = home.join(".theseus/config.jsonc");
    app.write("/themes\rdark\r\r")?;
    app.wait_until(|b| find_bytes(b, b"\x1b]11;?").is_some() && settled_prompt_is_visible(b))?;
    app.keep_home();
    app.exit()?;
    let text = fs::read_to_string(&path)?.replace("#palette:canvas", "#18202A");
    fs::write(&path, &text)?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("\x1b]10;rgb:0/1/2\x07\x1b]11;rgb:3/4/5\x07\x1b]12;rgb:6/7/8\x07")?;
    app.wait_until(|b| find_bytes(b, b"\x1b]11;#18202A").is_some())?;
    app.write("/themes\r")?;
    app.wait_until(|b| screen_text(b).contains("Current — Custom"))?;
    app.write("light\r")?;
    let b = app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;#FFFFFF").is_some() && screen_text(b).contains("Replace custom")
    })?;
    app.write("\x1b")?;
    app.wait_until(|next| {
        find_bytes(&next[b.len()..], b"\x1b]11;#18202A").is_some()
            && settled_prompt_is_visible(next)
    })?;
    assert_eq!(fs::read_to_string(&path)?, text);
    app.write("/themes\rsystem\r\r\r")?;
    app.wait_until(|b| {
        find_bytes(b, b"\x1b]11;rgb:3/4/5").is_some() && settled_prompt_is_visible(b)
    })?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    for field in ["foreground", "background", "cursor"] {
        assert!(saved["shell_settings"].get(field).unwrap().is_null());
    }
    app.exit()
}
