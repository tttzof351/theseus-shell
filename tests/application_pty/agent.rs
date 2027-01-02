use super::*;

#[test]
fn managed_mcp_startup_and_discovery_keep_resize_draft_and_cancel_responsive() -> io::Result<()> {
    for phase in ["initialize", "tools/list"] {
        let home = temp_home()?;
        fs::create_dir_all(home.join(".theseus"))?;
        let marker = home.join("mcp-phase");
        fs::write(
            home.join(".theseus/config.jsonc"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "llm_request_settings": {
                "base_url": "http://127.0.0.1:1/chat", "retries": 1,
                "request_timeout_seconds": 30, "connect_timeout_seconds": 5,
                "body": {"model": "test/model"}, "header": {"Authorization": "Bearer fixture"}
            },
            "agent_settings": {"max_turns": 2, "max_tool_output_bytes": 32768, "max_tool_bash_bytes": 8192, "max_context_tokens": 200000, "max_resume_traj": 100, "build_in_tools": [], "system_prompt": ["test"]},
                "mcp_servers": {"held": {
                "command": "python3",
                    "args": [format!("{}/tests/fixtures/stalled_mcp.py", env!("CARGO_MANIFEST_DIR")), phase, marker],
                "tools": ["*"], "timeout": 60000
                }}
            }))?,
        )?;
        let mut app =
            ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
        app.write("/ask held discovery\r")?;
        app.wait_until(|bytes| {
            marker.exists() && screen_text(bytes).contains("Discovering MCP tools")
        })?;
        let pid: i32 = fs::read_to_string(&marker)?
            .parse()
            .map_err(io::Error::other)?;
        let resize_at = app.transcript_len();
        let current_screen = |bytes: &[u8]| {
            let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
            let boundary = resize_at.min(bytes.len());
            parser.process(&bytes[..boundary]);
            parser.screen_mut().set_size(18, 60);
            parser.process(&bytes[boundary..]);
            parser
        };
        let started = Instant::now();
        app.master
            .resize(PtySize {
                rows: 18,
                cols: 60,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        app.write("MCP_NEXT_DRAFT")?;
        app.wait_until(|bytes| {
            current_screen(bytes)
                .screen()
                .contents()
                .contains("MCP_NEXT_DRAFT")
        })?;
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "MCP {phase} resize/input: {:?}",
            started.elapsed()
        );
        let started = Instant::now();
        app.write("\x03")?;
        app.wait_until(|bytes| {
            let text = current_screen(bytes).screen().contents();
            text.contains("Agent request interrupted") && text.contains("MCP_NEXT_DRAFT")
        })?;
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "MCP {phase} cancellation: {:?}",
            started.elapsed()
        );
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "MCP peer survived UI acknowledgement"
        );
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        app.write(&"\x7f".repeat("MCP_NEXT_DRAFT".len()))?;
        app.write("printf 'MCP_RECOVERED\\n'\r")?;
        app.wait_until(|bytes| {
            current_screen(bytes)
                .screen()
                .rows(0, 60)
                .any(|line| line.trim() == "MCP_RECOVERED")
        })?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn managed_waiting_spinner_animates_in_place_and_does_not_enter_history() -> io::Result<()> {
    let (home, held) = held_json_fixture()?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("/ask held question\r")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    let snapshot = |bytes: &[u8]| {
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        parser.process(bytes);
        parser
            .screen()
            .rows(0, SIZE.cols)
            .enumerate()
            .find_map(|(row, text)| {
                let glyph = text.chars().next()?;
                is_waiting_spinner(&text).then_some((row, glyph, parser.screen().cursor_position()))
            })
    };
    let bytes = app.wait_until(|bytes| snapshot(bytes).is_some())?;
    let first = snapshot(&bytes).unwrap();
    let visible = screen_text(&bytes);
    assert!(
        !visible.contains("Waiting for response") && !visible.contains("attempt 1/"),
        "{visible}"
    );
    // The HTTP fixture is still held: observing another frame proves that the
    // UI animates without a backend event or completion waking it up.
    let bytes = app.wait_until(|bytes| snapshot(bytes).is_some_and(|next| next.1 != first.1))?;
    let second = snapshot(&bytes).unwrap();
    assert_eq!(second.0, first.0, "animation moved the status row");
    assert_eq!(second.2, first.2, "animation moved the editor cursor");
    held.release.send(()).map_err(io::Error::other)?;
    app.wait_until(|bytes| {
        let text = screen_text(bytes);
        text.contains("HELD_ANSWER") && waiting_spinner_row(bytes).is_none()
    })?;
    app.write("printf 'AFTER_SPINNER\\n'\r")?;
    let bytes =
        app.wait_until(|bytes| screen_rows(bytes).iter().any(|row| row == "AFTER_SPINNER"))?;
    let history = terminal_history_rows(&bytes).join("\n");
    assert!(
        !history
            .chars()
            .any(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch)),
        "{history}"
    );
    assert!(!history.contains("Waiting for response"), "{history}");
    app.exit()
}

/// Replay output incrementally and inspect completed editor frames, not just
/// the final screen. The renderer hides the cursor while applying a diff and
/// shows it again at frame end. A missing question at that boundary is a real
/// blank frame, rather than an intermediate UTF-8 scalar or partial row write.
fn first_question_disappearance(
    before: &[u8],
    after: &[u8],
    question: &str,
) -> Option<(usize, String)> {
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    parser.process(before);
    assert!(
        parser.screen().contents().contains(question),
        "question must be visible before Enter"
    );
    for (offset, byte) in after.iter().enumerate() {
        parser.process(std::slice::from_ref(byte));
        let contents = parser.screen().contents();
        if !parser.screen().hide_cursor() && !contents.contains(question) {
            return Some((offset, contents));
        }
    }
    None
}

fn assert_natural_language_submission_does_not_blink(
    previous_answer: Option<&str>,
) -> io::Result<()> {
    const QUESTION: &str = "Что ты умеешь?";
    let (home, held) = held_json_fixture_after_answer(previous_answer)?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    // Keep the question away from the viewport edge: no scrolling is needed
    // when the spinner and next editor appear below this short submission.
    app.write("\x0c")?;
    app.wait_until(|bytes| !screen_text(bytes).contains("Theseus shell wrapper"))?;
    if let Some(answer) = previous_answer {
        app.write("/ask prepare previous answer\r")?;
        app.wait_until(|bytes| {
            screen_text(bytes).contains(answer) && waiting_spinner_row(bytes).is_none()
        })?;
    }
    // Wait for the fully typed draft to be rendered BEFORE sending Enter.
    // Sending text and Enter together can bypass the frame which is blinking.
    app.write(QUESTION)?;
    let before = app.wait_until(|bytes| {
        screen_rows(bytes)
            .iter()
            .any(|row| row == &format!("tester theseus-shell> {QUESTION}"))
    })?;
    app.write("\r")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    app.wait_until(|bytes| {
        screen_text(bytes).contains(QUESTION) && waiting_spinner_row(bytes).is_some()
    })?;
    held.release.send(()).map_err(io::Error::other)?;
    let after = app.wait_until(|bytes| {
        screen_text(bytes).contains("HELD_ANSWER") && waiting_spinner_row(bytes).is_none()
    })?;
    assert!(after.starts_with(&before));
    assert_eq!(screen_text(&after).matches(QUESTION).count(), 1);
    // Capture the entire transition through completion, including promotion
    // of the provisional submission into the background document's snapshot.
    let disappearance = first_question_disappearance(&before, &after[before.len()..], QUESTION);
    if let Some((offset, screen)) = disappearance {
        let transition = &after[before.len()..];
        let start = offset.saturating_sub(100);
        let end = (offset + 100).min(transition.len());
        panic!(
            "submitted question disappeared in a completed frame at transition byte {offset}; previous_answer={previous_answer:?}\nscreen:\n{screen}\nANSI around disappearance: {:?}",
            String::from_utf8_lossy(&transition[start..end])
        );
    }
    // Once promoted, the input must enter native history exactly once, never
    // as both a provisional footer and a committed document line.
    app.write("seq 1 60\r")?;
    let scrolled = app.wait_until(|bytes| {
        screen_rows(bytes).iter().any(|row| row == "60") && settled_prompt_is_visible(bytes)
    })?;
    assert_eq!(
        terminal_history_rows(&scrolled)
            .join("\n")
            .matches(QUESTION)
            .count(),
        1
    );
    app.exit()
}

#[test]
fn natural_language_submission_does_not_blink_in_fresh_session() -> io::Result<()> {
    assert_natural_language_submission_does_not_blink(None)
}

#[test]
fn natural_language_submission_does_not_blink_after_previous_answer() -> io::Result<()> {
    assert_natural_language_submission_does_not_blink(Some("PREVIOUS_ANSWER"))
}

#[test]
fn clearing_pending_submission_does_not_restore_it_from_background_layout() -> io::Result<()> {
    const QUESTION: &str = "Что ты умеешь?";
    let (home, held) = held_json_fixture_after_answer(Some("PREVIOUS_ANSWER"))?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("\x0c/ask prepare previous answer\r")?;
    app.wait_until(|bytes| {
        screen_text(bytes).contains("PREVIOUS_ANSWER") && waiting_spinner_row(bytes).is_none()
    })?;
    app.write(QUESTION)?;
    app.wait_until(|bytes| screen_text(bytes).contains(QUESTION))?;
    // Deliver clear with Enter, while the newly committed input is still
    // awaiting its first background layout. Keep editing the next draft.
    app.write("\r\x0cKEPT_DRAFT")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    app.wait_until(|bytes| {
        let text = screen_text(bytes);
        !text.contains(QUESTION)
            && text.contains("KEPT_DRAFT")
            && waiting_spinner_row(bytes).is_some()
    })?;
    held.release.send(()).map_err(io::Error::other)?;
    let after = app.wait_until(|bytes| {
        screen_text(bytes).contains("HELD_ANSWER") && waiting_spinner_row(bytes).is_none()
    })?;
    let text = screen_text(&after);
    assert!(text.contains("KEPT_DRAFT"), "{text}");
    assert!(
        !text.contains(QUESTION),
        "cleared submission returned: {text}"
    );
    app.write(&"\x7f".repeat("KEPT_DRAFT".len()))?;
    app.exit()
}

#[test]
fn submission_blink_detector_catches_erase_and_restore_with_identical_final_screen() {
    const QUESTION: &str = "Что ты умеешь?";
    let before = format!("tester theseus-shell> {QUESTION}");
    // This is a valid incremental transition: only the two new rows change.
    let incremental = "\x1b[?25l\x1b[2;1H⠋\x1b[3;1Htester theseus-shell> \x1b[?25h";
    assert!(
        first_question_disappearance(before.as_bytes(), incremental.as_bytes(), QUESTION).is_none()
    );
    // A final-screen assertion alone cannot distinguish these outputs.
    let repaint = format!("\x1b[?25l\x1b[1;1H\x1b[2K{before}{incremental}");
    assert!(
        first_question_disappearance(before.as_bytes(), repaint.as_bytes(), QUESTION).is_none()
    );
    let blinking = format!("\x1b[?25l\x1b[1;1H\x1b[2K\x1b[?25h\x1b[?25l{before}{incremental}");
    assert_eq!(
        screen_text(format!("{before}{incremental}").as_bytes()),
        screen_text(format!("{before}{blinking}").as_bytes())
    );
    assert!(
        first_question_disappearance(before.as_bytes(), blinking.as_bytes(), QUESTION).is_some()
    );
}

#[test]
fn submitting_short_request_keeps_status_and_draft_next_to_the_prompt() -> io::Result<()> {
    for submission in ["/ask Что ты умеешь?\r", "/ask\rЧто ты умеешь?\r/end\r"]
    {
        let (home, held) = held_json_fixture()?;
        let mut app =
            ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
        app.write("\x0c")?;
        app.wait_until(|bytes| !screen_text(bytes).contains("Theseus shell wrapper"))?;
        app.write(submission)?;
        held.ready
            .recv_timeout(WAIT_TIMEOUT)
            .map_err(io::Error::other)?;
        let bytes = app.wait_until(|bytes| waiting_spinner_row(bytes).is_some())?;
        let rows = screen_rows(&bytes);
        let question = rows
            .iter()
            .position(|line| line.contains("Что ты умеешь?"))
            .unwrap();
        let status = rows
            .iter()
            .position(|line| is_waiting_spinner(line))
            .unwrap();
        assert_eq!(
            status,
            question + 1,
            "status jumped away from submitted text: {rows:?}"
        );
        assert!(rows[status + 1].trim_end().ends_with('>'), "{rows:?}");
        assert!(
            rows[status + 2..].iter().all(|line| line.trim().is_empty()),
            "{rows:?}"
        );
        app.write("NEXT_DRAFT")?;
        let bytes = app.wait_until(|bytes| screen_text(bytes).contains("NEXT_DRAFT"))?;
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        parser.process(&bytes);
        assert_eq!(usize::from(parser.screen().cursor_position().0), status + 1);
        held.release.send(()).map_err(io::Error::other)?;
        app.wait_until(|bytes| {
            let text = screen_text(bytes);
            text.contains("HELD_ANSWER")
                && text.contains("NEXT_DRAFT")
                && waiting_spinner_row(bytes).is_none()
        })?;
        app.write("\x03")?;
        app.exit()?;
    }
    Ok(())
}

#[test]
fn managed_request_keeps_pasted_draft_and_requires_explicit_submit_after_completion()
-> io::Result<()> {
    let (home, held) = held_json_fixture()?;
    let marker = home.join("draft-executed");
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("/ask held question\r")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    app.wait_until(|bytes| waiting_spinner_row(bytes).is_some())?;
    let draft = format!("printf done > '{}'", marker.display());
    app.write(&format!("\x1b[200~{draft}\n\x1b[201~\r"))?;
    app.wait_until(|bytes| screen_text(bytes).contains("draft-executed"))?;
    assert!(!marker.exists(), "busy paste or Enter executed a command");
    held.release.send(()).map_err(io::Error::other)?;
    app.wait_until(|bytes| {
        let text = screen_text(bytes);
        text.contains("HELD_ANSWER")
            && text.contains("draft-executed")
            && waiting_spinner_row(bytes).is_none()
    })?;
    assert!(
        !marker.exists(),
        "completion executed the draft automatically"
    );
    app.write("\r")?;
    app.wait_until(|bytes| marker.exists() && settled_prompt_is_visible(bytes))?;
    assert_eq!(fs::read_to_string(marker)?, "done");
    app.exit()
}

#[test]
fn managed_cancel_keeps_next_draft_and_clear_does_not_cancel_request() -> io::Result<()> {
    let (home, held) = held_json_fixture()?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("/ask held question\r")?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    app.write("NEXT_DRAFT\x0c")?;
    app.wait_until(|bytes| {
        let text = screen_text(bytes);
        text.contains("NEXT_DRAFT")
            && waiting_spinner_row(bytes).is_some()
            && !text.contains("held question")
    })?;
    app.write("\x03")?;
    app.wait_until(|bytes| {
        let text = screen_text(bytes);
        text.contains("Agent request interrupted")
            && text.contains("NEXT_DRAFT")
            && waiting_spinner_row(bytes).is_none()
    })?;
    // Cancel the editor draft before using /exit.
    app.write("\x03")?;
    app.exit()
}

#[test]
fn interrupted_agent_preserves_output_written_before_ctrl_c() -> io::Result<()> {
    const MARKER: &str = "AGENT_OUTPUT_BEFORE_INTERRUPT";

    let (home, server) = interrupted_agent_fixture()?;
    let mut shell =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    shell.write("\x0c")?;
    let before = shell.wait_until(|bytes| {
        !screen_text(bytes).contains("Theseus shell wrapper") && settled_prompt_is_visible(bytes)
    })?;
    let mut prompt_screen = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    prompt_screen.process(&before);
    let prompt_row = prompt_screen.screen().cursor_position().0;
    let command_offset = shell.transcript_len();
    shell.write("/ask run interruption fixture\r")?;
    let preview = shell.wait_until(|bytes| {
        bytes
            .get(command_offset..)
            .is_some_and(|tail| find_bytes(tail, MARKER.as_bytes()).is_some())
    })?;

    let assert_prompt_style = |bytes: &[u8]| {
        let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
        parser.process(bytes);
        let prefix = "tester theseus-shell> ";
        let row = parser
            .screen()
            .rows(0, SIZE.cols)
            .position(|line| line.starts_with(&format!("{prefix}printf ")))
            .expect("agent bash command preview is visible") as u16;
        for column in 0..prefix.chars().count() as u16 {
            let editor_cell = prompt_screen.screen().cell(prompt_row, column).unwrap();
            let tool_cell = parser.screen().cell(row, column).unwrap();
            assert_eq!(tool_cell.contents(), editor_cell.contents());
            assert_eq!(
                tool_cell.fgcolor(),
                tool_foreground(editor_cell.fgcolor()),
                "prompt color at column {column}"
            );
            assert_eq!(
                tool_cell.bold(),
                editor_cell.bold(),
                "prompt weight at column {column}"
            );
        }
        let marker = parser
            .screen()
            .cell(row, (prefix.chars().count() - 2) as u16)
            .unwrap();
        assert!(!marker.bold(), "prompt style leaked onto >");
        assert_eq!(marker.fgcolor(), tool_foreground(vt100::Color::Default));
    };
    assert_prompt_style(&preview);

    let interrupt_offset = shell.transcript_len();
    shell.write("\x03")?;
    let after_interrupt = shell.wait_until(|bytes| {
        let tail = bytes.get(interrupt_offset..).unwrap_or_default();
        find_bytes(tail, b"Agent tool execution interrupted.").is_some()
            && settled_prompt_is_visible(bytes)
    })?;
    let screen = screen_text(&after_interrupt);

    assert!(
        screen.contains(MARKER),
        "the recovery diff discarded Agent output that was visible before Ctrl+C:\n{screen}"
    );
    assert_prompt_style(&after_interrupt);

    server.join().unwrap();
    shell.exit()
}

#[test]
fn legacy_chatgpt_config_migrates_before_status_and_openrouter_key_edit() -> io::Result<()> {
    let home = temp_home()?;
    fs::create_dir_all(home.join(".theseus"))?;
    let path = home.join(".theseus/config.jsonc");
    let account = uuid::Uuid::new_v4();
    let original = serde_json::to_vec_pretty(&serde_json::json!({
        "llm_request_settings": {
            "provider":"chatgpt", "chatgpt_account":account, "chatgpt_model":"fixture-plan-model",
            "base_url":"https://openrouter.ai/api/v1/chat/completions", "retries":2, "connect_timeout_seconds":8,
            "request_timeout_seconds":30, "stream_idle_timeout_seconds":17,
            "body":{"model":"fixture-router"}, "header":{"Authorization":"Bearer old-key"}
        },
        "agent_settings":{"max_turns":2, "max_tool_output_bytes":32768,"max_context_tokens":200000,
            "max_resume_traj":100, "build_in_tools":[], "system_prompt":["test"]},
        "mcp_servers":{},
        "chatgpt_auth":{"host":uuid::Uuid::new_v4(),"accounts":[{
            "id":account,"subject":"test","client_id":"issued","credentials":{
                "access_token":"sample-access","refresh_token":"sample-refresh","id_token":"sample-id",
                "expires_at":0,"earliest_refresh_at":0,"scope":"chatgpt.tokens.use.direct"
            }
        }]}
    }))?;
    fs::write(&path, &original)?;
    let mut app =
        ApplicationPty::start_with_home_and_cwd(home, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    app.write("/status\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("fixture-plan-model"))?;
    cache_router_catalog(&app.home, "catalog-model")?;
    app.write("/config\r\x1b[B\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("ChatGPT — Active"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Update API key"))?;
    app.write("\x1b[B\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("OpenRouter API key:"))?;
    app.write("updated-router-key\r")?;
    app.wait_until(|bytes| {
        let screen = screen_text(bytes);
        screen.contains("> fixture-router (saved)") && screen.contains("Not in catalog")
    })?;
    app.write("\x03")?;
    let screen = app.wait_until(|bytes| screen_text(bytes).contains("Config cancelled"))?;
    let transcript = String::from_utf8_lossy(&screen);
    assert!(!transcript.contains("sample-refresh"));
    assert!(!transcript.contains("updated-router-key"));
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    let settings = &updated["llm_request_settings"];
    assert_eq!(settings["provider"], "chatgpt");
    assert_eq!(settings["chatgpt"]["account"], account.to_string());
    assert_eq!(settings["chatgpt"]["stream_idle_timeout_seconds"], 17);
    assert_eq!(
        settings["openrouter"]["header"]["Authorization"],
        "Bearer updated-router-key"
    );
    assert_eq!(
        updated["chatgpt_auth"],
        serde_json::from_slice::<serde_json::Value>(&original)?["chatgpt_auth"]
    );
    assert_eq!(
        fs::read(path.with_added_extension("pre-providers.bak"))?,
        original
    );
    app.exit()
}

#[test]
fn custom_config_survives_cd_edits_reset_and_account_selection() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    let custom = cwd.join("project.json");
    let default = home.join(".theseus/config.jsonc");
    fs::create_dir_all(home.join(".theseus"))?;
    fs::write(&default, "unrelated default config")?;
    fs::create_dir_all(cwd.join("other"))?;
    theseus::agent::AgentConfig::load_or_create_at(&custom)?;
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&custom)?)?;
    config["llm_request_settings"]["openrouter"]["body"]["model"] = "project-model".into();
    config["chatgpt_auth"] = serde_json::json!({
        "host": uuid::Uuid::new_v4(), "accounts": [{
            "id": uuid::Uuid::new_v4(), "client_id":"issued", "subject":"test",
            "email":"project@example.test"
        }]
    });
    fs::write(&custom, serde_json::to_vec_pretty(&config)?)?;
    let mut app = ApplicationPty::start_with_args(
        home,
        &cwd,
        Some(Path::new("/bin/sh")),
        &["--config", "project.json"],
    )?;
    let screen = screen_text(&app.transcript());
    assert!(screen.contains("~/theseus-shell/project.json"), "{screen}");
    app.write("cd other\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("tester other>"))?;
    app.write("/config\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Web search providers — None"))?;
    app.write("\x1b[B\x1b[B\r\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Tavily API key:"))?;
    app.write("tvly-project-key\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Config saved. WebSearch enabled"))?;
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&custom)?)?;
    assert_eq!(saved["web_search"]["tavily_api_key"], "tvly-project-key");
    saved["llm_request_settings"]["openrouter"]["body"]["model"] = "reloaded-model".into();
    fs::write(&custom, serde_json::to_vec_pretty(&saved)?)?;
    app.write("/reset\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Agent context has been reset"))?;
    app.write("/status\r")?;
    app.wait_until(|bytes| {
        let screen = screen_text(bytes);
        screen.contains("reloaded-model") && screen.contains("enabled (Tavily)")
    })?;
    app.write("/config\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Web search providers — Tavily"))?;
    app.write("\x1b[B\r\x1b[B\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("project@example.test"))?;
    app.write("\x03")?;
    assert_eq!(fs::read_to_string(default)?, "unrelated default config");
    assert!(!cwd.join("other/project.json").exists());
    app.exit()
}

#[test]
fn zai_config_masks_key_and_switches_only_on_model_selection() -> io::Result<()> {
    let home = temp_home()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    let path = cwd.join("plan.jsonc");
    theseus::agent::AgentConfig::load_or_create_at(&path)?;
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    old["llm_request_settings"]
        .as_object_mut()
        .unwrap()
        .remove("zai");
    cache_key_catalog(
        &home,
        "zai",
        "zai-secret-fixture",
        &["glm-5.3", "glm-5.3-flash", "new-model"],
    )?;
    old["llm_request_settings"]["openrouter"]["body"]["model"] = "openrouter/free".into();
    old["llm_request_settings"]["openrouter"]["header"]["Authorization"] =
        "Bearer saved-router".into();
    old["chatgpt_auth"] = serde_json::json!({"host":uuid::Uuid::new_v4(),"accounts":[]});
    let original = format!("// keep this comment\n{old}");
    fs::write(&path, &original)?;
    let mut app = ApplicationPty::start_with_args(
        home,
        &cwd,
        Some(Path::new("/bin/sh")),
        &["--config", "plan.jsonc"],
    )?;
    assert_eq!(fs::read_to_string(&path)?, original);
    let read = || -> io::Result<serde_json::Value> {
        let text = fs::read_to_string(&path)?;
        Ok(serde_json::from_str(
            text.strip_prefix("// keep this comment\n").unwrap(),
        )?)
    };
    let open_zai = |app: &mut ApplicationPty| -> io::Result<()> {
        app.write("/config\r\x1b[B\r")?;
        app.wait_until(|bytes| screen_text(bytes).contains("3. Z.ai"))?;
        app.write("\x1b[B\x1b[B\r")?;
        Ok(())
    };
    app.write("echo NOT_A_KEY\r")?;
    app.wait_until(|b| {
        settled_prompt_is_visible(b) && screen_rows(b).iter().any(|line| line == "NOT_A_KEY")
    })?;
    open_zai(&mut app)?;
    app.wait_until(|bytes| screen_text(bytes).contains("Z.ai API key:"))?;
    app.write("zai-secret-\x12\x1b.\x18\x05fixture")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Z.ai API key: ****"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("new-model"))?;
    let saved = read()?;
    assert_eq!(saved["llm_request_settings"]["provider"], "openrouter");
    assert_eq!(
        saved["llm_request_settings"]["zai"]["header"]["Authorization"],
        "Bearer zai-secret-fixture"
    );
    app.write("\x03")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Config cancelled"))?;
    assert_eq!(read()?, saved);
    open_zai(&mut app)?;
    app.wait_until(|bytes| screen_text(bytes).contains("Use saved API key"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("glm-5.3-flash"))?;
    app.write("flash\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("> 2. No — Text only"))?;
    assert_eq!(read()?, saved);
    app.write("\x1b[A\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Z.ai activated · glm-5.3-flash"))?;
    app.write("/status\r")?;
    app.wait_until(|bytes| {
        let screen = screen_text(bytes);
        screen.contains("Z.ai GLM Coding Plan")
            && screen.contains("glm-5.3-flash")
            && screen.contains("image input")
            && screen.contains("enabled (640×640)")
    })?;
    let selected = read()?;
    assert_eq!(selected["llm_request_settings"]["provider"], "zai");
    assert_eq!(selected["llm_request_settings"]["zai"]["image_input"], true);
    assert_eq!(
        selected["llm_request_settings"]["zai"]["body"]["model"],
        "glm-5.3-flash"
    );
    app.write("/config\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Select model — glm-5.3-flash"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("> glm-5.3-flash (current)"))?;
    app.write("\x1b[A\r\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Z.ai activated · glm-5.3\n"))?;
    let selected = read()?;
    assert_eq!(
        selected["llm_request_settings"]["zai"]["body"]["model"],
        "glm-5.3"
    );
    assert_eq!(
        selected["llm_request_settings"]["zai"]["image_input"],
        false
    );
    cache_router_catalog(&app.home, "openrouter/free")?;
    app.write("/config\r\x1b[B\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Z.ai — Active"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("Use saved API key"))?;
    app.write("\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("> openrouter/free (saved)"))?;
    assert_eq!(read()?, selected);
    app.write("\r\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("OpenRouter activated · openrouter/free"))?;
    let mut restored = read()?;
    assert_eq!(
        restored["llm_request_settings"]
            .as_object_mut()
            .unwrap()
            .remove("zai")
            .unwrap(),
        selected["llm_request_settings"]["zai"]
    );
    assert_eq!(restored, old);
    app.write("/config\r\r")?;
    app.wait_until(|bytes| screen_text(bytes).contains("> openrouter/free (current)"))?;
    app.write("\x1b[200~custom/private-deployment\x1b[201~")?;
    app.wait_until(|bytes| screen_text(bytes).contains("> Use custom model ID"))?;
    app.write("\r\r")?;
    app.wait_until(|bytes| {
        screen_text(bytes).contains("OpenRouter activated · custom/private-deployment")
    })?;
    assert_eq!(
        read()?["llm_request_settings"]["openrouter"]["body"]["model"],
        "custom/private-deployment"
    );
    assert!(!String::from_utf8_lossy(&app.transcript()).contains("zai-secret-fixture"));
    assert!(!app.home.join(".theseus/config.jsonc").exists());
    app.exit()
}
