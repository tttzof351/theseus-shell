use super::*;

#[test]
fn late_reasoning_and_tools_keep_order_and_execute_once_only_after_done() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let effect = ui.app.home.join("effect");
    ui.app.write("/ask ordered response\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("**CONTENT_BEFORE_TOOL**")?;
    ui.wait(|screen| screen.contents().contains("CONTENT_BEFORE_TOOL"))?;
    ui.server.delta(json!({"reasoning":"LATE_REASONING"}))?;
    let preview = ui.wait(|screen| screen.contents().contains("LATE_REASONING"))?;
    let text = preview.screen().contents();
    assert!(
        text.find("LATE_REASONING") < text.find("CONTENT_BEFORE_TOOL"),
        "{text}"
    );
    ui.server.delta(tool_delta(&format!(
        "printf x >> '{}'; printf 'TOOL_%s\\n' RESULT",
        effect.display()
    )))?;
    ui.server
        .event(json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}))?;
    // Even complete JSON arguments and finish_reason are insufficient without DONE.
    ui.app.write("TOOL_DRAFT")?;
    ui.wait(|screen| screen.contents().contains("TOOL_DRAFT"))?;
    assert!(!effect.exists());
    assert!(!ui.history().contains("arguments"));
    ui.server.bytes("data: [DONE]\n\n")?;
    ui.server.action(Action::ExpectClosed)?;
    let continuation = ui.server.request()?;
    assert_eq!(fs::read_to_string(&effect)?, "x");
    let messages = continuation["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["tool_calls"].is_array())
        .unwrap();
    assert_eq!(assistant["reasoning"], "LATE_REASONING");
    assert_eq!(assistant["content"], "**CONTENT_BEFORE_TOOL**");
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .count(),
        1
    );
    ui.wait(|screen| screen.contents().contains("TOOL_RESULT"))?;
    ui.server.headers()?;
    ui.server.content("**CONTENT_AFTER_TOOL**")?;
    ui.wait(|screen| screen.contents().contains("CONTENT_AFTER_TOOL"))?;
    ui.server.finish("stop")?;
    ui.wait(|screen| spinner(screen).is_none())?;
    let history = ui.history();
    let mut previous = 0;
    for marker in [
        "LATE_REASONING",
        "CONTENT_BEFORE_TOOL",
        "TOOL_RESULT",
        "CONTENT_AFTER_TOOL",
    ] {
        assert_eq!(history.matches(marker).count(), 1, "{history}");
        let position = history.find(marker).unwrap();
        assert!(position >= previous, "{history}");
        previous = position;
    }
    assert_eq!(fs::read_to_string(effect)?, "x");
    ui.app.write("\x03")?;
    ui.app.exit()
}

#[test]
fn tool_only_stream_never_executes_cancelled_truncated_or_invalid_calls() -> io::Result<()> {
    for outcome in ["cancel", "length", "invalid"] {
        let mut ui = Ui::start()?;
        let effect = ui.app.home.join("forbidden-effect");
        ui.app.write("/ask held tool\r")?;
        ui.server.request()?;
        ui.server.headers()?;
        let mut delta = tool_delta(&format!("printf forbidden > '{}'", effect.display()));
        if outcome == "invalid" {
            delta["tool_calls"][0]["function"]["arguments"] = json!("{\"command\":");
        }
        ui.server.delta(delta)?;
        let before = ui.wait(|screen| spinner(screen).is_some())?;
        assert_minimal_progress(before.screen());
        assert!(!effect.exists());
        assert!(!before.screen().contents().contains("forbidden-effect"));
        if outcome == "cancel" {
            ui.app.write("\x03")?;
            ui.server.action(Action::ExpectClosed)?;
        } else {
            ui.server.finish(if outcome == "length" {
                "length"
            } else {
                "tool_calls"
            })?;
        }
        ui.wait(|screen| {
            spinner(screen).is_none()
                && (screen.contents().contains("interrupted")
                    || screen.contents().contains("agent:"))
        })?;
        assert!(
            !effect.exists(),
            "{outcome} executed partial tool arguments"
        );
        assert!(!ui.history().contains("forbidden-effect"));
        ui.app.exit()?;
    }
    Ok(())
}

#[test]
fn bash_calls_inherit_the_live_shell_and_leave_it_unchanged() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write(
        "/shell shell_var=original; export TOOL_ENV=active; \
         show_state() { printf 'STATE_%s_%s_%s\\n' \"$1\" \"$shell_var\" \"$TOOL_ENV\"; }; \
         printf 'SESSION_%s\\n' READY\r",
    )?;
    ui.wait(|s| s.contents().contains("SESSION_READY"))?;
    ui.app.write("/ask check session\r")?;
    let request = ui.server.request()?;
    assert!(!request.to_string().contains("]133;"));
    for (index, command) in [
        "show_state 0; cd /; shell_var=other; export TOOL_ENV=changed; exit 19",
        "show_state 1; test -f Cargo.toml",
    ]
    .into_iter()
    .enumerate()
    {
        ui.server.headers()?;
        let mut delta = tool_delta(command);
        delta["tool_calls"][0]["id"] = json!(format!("call_state_{index}"));
        ui.server.delta(delta)?;
        ui.server.finish("tool_calls")?;
        let request = ui.server.request()?;
        let result = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(result["role"], "tool");
        let text = result["content"].as_str().unwrap();
        let status = if index == 0 { 19 } else { 0 };
        assert!(text.starts_with(&format!("status: {status}\n")), "{text}");
        assert!(
            text.contains(&format!("Output:\nSTATE_{index}_original_active")),
            "{text}"
        );
    }
    ui.server.headers()?;
    ui.server.content("STATE_CHECKED")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("STATE_CHECKED") && spinner(s).is_none())?;
    ui.app
        .write("/shell printf 'USER_%s_%s\\n' \"$shell_var\" \"$TOOL_ENV\"\r")?;
    ui.wait(|s| s.contents().contains("USER_original_active"))?;
    let history = ui.history();
    for index in 0..2 {
        assert_eq!(
            history
                .matches(&format!("STATE_{index}_original_active"))
                .count(),
            1
        );
    }
    ui.export_xterm("agent-subshell")?;
    ui.app.exit()
}

#[test]
fn configured_prompt_tracks_git_shell_status_and_agent_edits() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let config = home.join(".theseus/config.jsonc");
    let mut settings = theseus::agent::AgentConfig::load_or_create_at(&config)?.config;
    let prompt = &mut settings.shell_settings.prompt;
    prompt.git_branch = true;
    prompt.git_dirty = true;
    prompt.exit_code = true;
    settings.save_at(&config)?;

    let cwd = home.join("theseus-shell");
    let repo = cwd.join("repo");
    fs::create_dir_all(&repo)?;
    shell::run_git(&repo, &["init", "-q", "-b", "main"])?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    let at_prompt = |s: &vt100::Screen, expected: &str| {
        let (row, col) = s.cursor_position();
        !s.hide_cursor()
            && col as usize == expected.chars().count()
            && s.rows(0, s.size().1)
                .nth(row as usize)
                .is_some_and(|line| line.trim_end() == expected.trim_end())
    };
    ui.app.write("cd repo\r")?;
    ui.wait(|s| at_prompt(s, "tester repo git:(main)> "))?;
    ui.xterm_checkpoint("clean");
    ui.app.write("false\r")?;
    let failed = "tester repo git:(main) [✗ 1]> ";
    let editor = ui.wait(|s| at_prompt(s, failed))?;
    ui.xterm_checkpoint("failed");

    ui.app.write("/ask write file")?;
    let asking = ui.wait(|s| at_prompt(s, &format!("{failed}/ask write file")))?;
    assert_eq!(
        asking
            .screen()
            .cell(
                asking.screen().cursor_position().0,
                failed.chars().count() as u16 - 2
            )
            .unwrap()
            .fgcolor(),
        vt100::Color::Idx(6)
    );
    ui.app.write("\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta("touch new_file"))?;
    ui.server.finish("tool_calls")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("FILE_CREATED")?;
    ui.server.finish("stop")?;
    let after = ui.wait(|s| {
        at_prompt(s, "tester repo git:(main*) [✗ 1]> ") && s.contents().contains("FILE_CREATED")
    })?;
    ui.xterm_checkpoint("dirty");
    // The submission retains its route. Agent tool previews use the neutral prompt.
    let screen = after.screen();
    for (command, editor) in [("/ask write file", &asking), ("touch new_file", &editor)] {
        let row = screen
            .rows(0, SIZE.cols)
            .position(|line| line.starts_with(&format!("{failed}{command}")))
            .expect("committed prompt");
        for col in 0..failed.chars().count() as u16 {
            let expected = editor
                .screen()
                .cell(editor.screen().cursor_position().0, col)
                .unwrap();
            let actual = screen.cell(row as u16, col).unwrap();
            let foreground = if command == "touch new_file" {
                tool_foreground(expected.fgcolor())
            } else {
                expected.fgcolor()
            };
            assert_eq!(actual.fgcolor(), foreground, "{command} at {col}");
            assert_eq!(actual.bold(), expected.bold(), "{command} at {col}");
        }
    }
    ui.app.write("echo hi")?;
    ui.wait(|s| at_prompt(s, "tester repo git:(main*) [✗ 1]> echo hi"))?;
    ui.resize(24, 28)?;
    ui.wait(|s| {
        at_prompt(s, "cho hi")
            && s.rows(0, 28)
                .any(|line| line == "tester repo git:(main*) …> e")
    })?;
    ui.xterm_checkpoint("narrow");
    ui.resize(24, SIZE.cols)?;
    ui.wait(|s| at_prompt(s, "tester repo git:(main*) [✗ 1]> echo hi"))?;
    ui.app.write("\x15cd ..\r")?;
    ui.wait(|s| at_prompt(s, "tester theseus-shell> "))?;
    ui.export_xterm("configured-prompt")?;
    ui.app.exit()
}

#[test]
fn edit_preview_separates_the_call_from_the_colored_diff() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let config_path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path)?)?;
    config["agent_settings"]["build_in_tools"] = json!(["edit_file"]);
    config["palette"] = json!({"diff": "#DEEFFA", "answer": "#162032"});
    config["shell_settings"] = json!({"message_palette": {
        "user": "#F2EBFF", "tool_call": "#ffddcc", "tool_output": "#palette:diff", "llm_content": "#palette:answer", "llm_reasoning": "#302140"
    }});
    fs::write(config_path, serde_json::to_vec(&config)?)?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    fs::write(cwd.join("notes.txt"), "before\n")?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("/ask edit notes\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta("");
    call["tool_calls"][0]["function"] = json!({
        "name": "edit_file",
        "arguments": json!({"path":"notes.txt","oldString":"before","newString":"after"}).to_string()
    });
    ui.server.delta(call)?;
    ui.server.finish("tool_calls")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(json!({"reasoning": "EDIT_REASONING"}))?;
    ui.server.content("EDIT_COMPLETE")?;
    ui.server.finish("stop")?;
    let frame = ui.wait(|s| s.contents().contains("EDIT_COMPLETE") && spinner(s).is_none())?;
    for (line, color) in [("-before", 1), ("+after", 2)] {
        let screen = frame.screen();
        let row = screen.rows(0, SIZE.cols).position(|s| s == line).unwrap() as u16;
        let cell = screen.cell(row, 0).unwrap();
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(color));
        assert_eq!(cell.bgcolor(), vt100::Color::Rgb(222, 239, 250));
    }
    for marker in ["EDIT_REASONING", "EDIT_COMPLETE"] {
        let screen = frame.screen();
        let row = screen
            .rows(0, SIZE.cols)
            .position(|s| s.starts_with(marker))
            .unwrap() as u16;
        let cell = screen.cell(row, 0).unwrap();
        assert_eq!(cell.fgcolor(), vt100::Color::Rgb(255, 255, 255));
        assert_eq!(cell.italic(), marker == "EDIT_REASONING");
    }
    ui.export_xterm("edit-preview")?;
    ui.app.exit()
}

#[test]
fn tool_output_lines_limits_live_preview_only() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["shell_settings"] = json!({"tool_output_lines":2, "message_backgrounds":false});
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("/ask preview\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta(
        "printf 'ROW_%s\\n' one two three; while [ ! -f go ]; do sleep 0.05; done",
    ))?;
    ui.server.finish("tool_calls")?;
    let running = ui.wait(|s| {
        s.contents().contains("ROW_two") && spinner(s).is_some() && s.contents().contains('…')
    })?;
    assert!(
        running
            .screen()
            .contents()
            .contains("theseus-shell> printf")
    );
    assert!(!running.screen().contents().contains("ROW_three"));
    ui.xterm_checkpoint("running");
    fs::write(cwd.join("go"), "")?;
    let request = ui.server.request()?;
    let result = request["messages"].as_array().unwrap().last().unwrap();
    assert!(result["content"].as_str().unwrap().contains("ROW_three"));
    ui.server.headers()?;
    ui.server.content("PREVIEW_DONE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("PREVIEW_DONE") && spinner(s).is_none())?;
    ui.app.write("printf 'USER_%s\\n' one two three\r")?;
    ui.wait(|s| s.contents().contains("USER_three"))?;
    let history = ui.history();
    assert_eq!(history.matches("ROW_two").count(), 1);
    assert!(!history.contains("ROW_three"));
    ui.export_xterm("tool-output-lines")?;
    ui.app.exit()
}

#[test]
fn tool_output_lines_counts_wrapped_rows_and_reflows_on_resize() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["shell_settings"] = json!({"tool_output_lines":2});
    fs::write(path, serde_json::to_vec(&config)?)?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("/ask wrapped preview\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta(
        "printf 'ROW_%s%0130dMID_%s%080dEND_%s\\n' START 1 WAY 2 OUTPUT; while [ ! -f go ]; do sleep 0.05; done",
    ))?;
    ui.server.finish("tool_calls")?;
    let running = ui.wait(|s| s.contents().contains("MID_WAY") && spinner(s).is_some())?;
    assert!(!running.screen().contents().contains("END_OUTPUT"));
    assert!(running.screen().contents().contains('…'));
    ui.xterm_checkpoint("running");
    ui.resize(24, 130)?;
    ui.wait(|s| {
        s.contents().contains("END_OUTPUT") && !s.contents().contains('…') && spinner(s).is_some()
    })?;
    ui.xterm_checkpoint("wide");
    ui.resize(24, 50)?;
    ui.wait(|s| {
        s.contents().contains("ROW_START")
            && !s.contents().contains("MID_WAY")
            && s.contents().contains('…')
    })?;
    fs::write(cwd.join("go"), "")?;
    let request = ui.server.request()?;
    let result = request["messages"].as_array().unwrap().last().unwrap();
    let result = result["content"].as_str().unwrap();
    assert!(result.contains("END_OUTPUT"));
    let log = result
        .lines()
        .find_map(|s| s.strip_prefix("Command output log: "))
        .unwrap();
    assert!(fs::read_to_string(log)?.contains("END_OUTPUT"));
    ui.server.headers()?;
    ui.server.content("WRAP_DONE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("WRAP_DONE") && spinner(s).is_none())?;
    ui.export_xterm("wrapped-tool-output")?;
    ui.app.exit()
}

#[test]
fn sse_bash_preview_keeps_editor_prompt_style_before_and_after_tool_cancel() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("\x0c")?;
    let editor = ui.wait(|screen| !screen.contents().contains("Theseus shell wrapper"))?;
    let editor_row = editor.screen().cursor_position().0;
    ui.app.write("/ask bash preview\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    // Explicit spaces reproduce the trailing blank cells left when the
    // renderer overwrites the longer editor prompt with this output in CI.
    ui.server.delta(tool_delta(
        "printf 'BASH_%s            \\n' READY; exec sleep 30",
    ))?;
    ui.server.finish("tool_calls")?;
    let assert_style = |screen: &vt100::Screen| {
        let prefix = "tester theseus-shell> ";
        let row = screen
            .rows(0, screen.size().1)
            .position(|line| line.starts_with(&format!("{prefix}printf ")))
            .expect("agent preview") as u16;
        for column in 0..prefix.chars().count() as u16 {
            let expected = editor.screen().cell(editor_row, column).unwrap();
            let actual = screen.cell(row, column).unwrap();
            assert_eq!(actual.contents(), expected.contents());
            assert_eq!(
                actual.fgcolor(),
                tool_foreground(expected.fgcolor()),
                "color at {column}"
            );
            assert_eq!(actual.bold(), expected.bold(), "weight at {column}");
        }
        let marker = screen
            .cell(row, (prefix.chars().count() - 2) as u16)
            .unwrap();
        assert_eq!(marker.fgcolor(), tool_foreground(vt100::Color::Default));
        assert!(!marker.bold());
    };
    let before = ui.wait(|screen| {
        screen
            .rows(0, screen.size().1)
            .any(|row| row.trim_end() == "BASH_READY")
    })?;
    assert_style(before.screen());
    ui.app.write("\x03")?;
    let after = ui.wait(|screen| {
        screen
            .contents()
            .contains("Agent tool execution interrupted")
    })?;
    assert_style(after.screen());
    assert!(after.screen().contents().contains("BASH_READY"));
    ui.app.exit()
}

#[test]
fn sse_shell_leases_stdin_and_real_vim_return_to_streaming_without_replay() -> io::Result<()> {
    assert!(
        ProcessCommand::new("vim")
            .arg("--version")
            .output()?
            .status
            .success(),
        "real Vim fixture requires Vim"
    );
    let mut ui = Ui::start()?;
    ui.app.write("/ask before leases\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("**SSE_BEFORE_LEASES**")?;
    ui.server.finish("stop")?;
    ui.wait(|screen| screen.contents().contains("SSE_BEFORE_LEASES") && spinner(screen).is_none())?;
    ui.app
        .write("read value; printf 'INPUT_%s\\n' \"$value\"\rIMMEDIATE\r")?;
    ui.wait(|screen| {
        screen
            .rows(0, screen.size().1)
            .any(|row| row == "INPUT_IMMEDIATE")
    })?;
    ui.app.write(&format!(
        "printf 'WRAPPED_%s {} WRAPPED_%s\\n' START END\r",
        "x".repeat(125)
    ))?;
    ui.wait(|screen| {
        screen.contents().contains("WRAPPED_START") && screen.contents().contains("WRAPPED_END")
    })?;
    ui.resize(18, 60)?;
    let file = ui.app.home.join("sse-vim.txt");
    ui.app.write(&format!(
        "vim -u NONE -U NONE -i NONE -n -N --cmd 'set t_RV= t_u7=' '{}'\r",
        file.display()
    ))?;
    ui.wait(|screen| screen.alternate_screen() && screen.contents().contains("sse-vim.txt"))?;
    ui.app.write("i\tVIM_SSE_TEXT")?;
    ui.wait(|screen| screen.contents().contains("VIM_SSE_TEXT"))?;
    ui.xterm_checkpoint("vim-edit");
    ui.resize(18, 90)?;
    ui.app.write("_RESIZED\x1b:wq\r")?;
    ui.wait(|screen| {
        !screen.alternate_screen()
            && screen
                .rows(0, screen.size().1)
                .nth(screen.cursor_position().0 as usize)
                .is_some_and(|row| row.trim_end().ends_with('>'))
    })?;
    assert_eq!(fs::read_to_string(file)?, "\tVIM_SSE_TEXT_RESIZED\n");
    ui.xterm_checkpoint("after-vim");
    ui.app.write("printf 'AFTER_%s\\n' VIM\r")?;
    ui.wait(|screen| {
        screen
            .rows(0, screen.size().1)
            .any(|row| row == "AFTER_VIM")
    })?;
    ui.app.write("/ask after leases\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("**SSE_AFTER_LEASES**")?;
    let early = ui.wait(|screen| screen.contents().contains("SSE_AFTER_LEASES"))?;
    assert_bold_marker(early.screen(), "SSE_AFTER_LEASES");
    ui.server.finish("stop")?;
    ui.wait(|screen| spinner(screen).is_none())?;
    let history = ui.history();
    for marker in [
        "SSE_BEFORE_LEASES",
        "SSE_AFTER_LEASES",
        "INPUT_IMMEDIATE",
        "WRAPPED_START",
        "WRAPPED_END",
    ] {
        assert_eq!(history.matches(marker).count(), 1, "{marker}: {history}");
    }
    assert!(
        !history.contains("VIM_SSE_TEXT"),
        "alternate buffer leaked: {history}"
    );
    ui.export_xterm("vim-handoff")?;
    ui.app.exit()
}

#[test]
fn web_search_config_updates_live_tools_without_leaking_keys_or_resetting_chat() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let config = ui.app.home.join(".theseus/config.jsonc");
    let read_key = || -> io::Result<Value> {
        Ok(
            serde_json::from_slice::<Value>(&fs::read(&config)?)?["web_search"]["tavily_api_key"]
                .clone(),
        )
    };
    assert!(read_key()?.is_null());
    for (step, enabled) in [false, true, false].into_iter().enumerate() {
        if step > 0 {
            ui.app.write("/config\r")?;
            let label = if enabled {
                "Web search providers — None"
            } else {
                "Web search providers — Tavily"
            };
            ui.wait(|s| s.contents().contains(label))?;
            ui.app.write("\x1b[B\x1b[B\r")?;
            ui.wait(|s| s.contents().contains("1. Tavily"))?;
            if enabled {
                ui.app.write("\r")?;
                ui.wait(|s| {
                    s.contents().contains("https://app.tavily.com/")
                        && s.contents().contains("Tavily API key:")
                })?;
                ui.app.write("\x1b[200~tvly-fixture-secret\n\x1b[201~")?;
                ui.wait(|s| s.contents().contains("Tavily API key: ****"))?;
                ui.xterm_checkpoint("masked-key");
                ui.app.write("\r")?;
            } else {
                ui.app.write("\x1b[B\r")?;
            }
            let confirmation = if enabled {
                "Config saved. WebSearch enabled"
            } else {
                "Config saved. WebSearch disabled"
            };
            ui.wait(|s| s.contents().contains(confirmation))?;
            assert_eq!(read_key()?, "tvly-fixture-secret");
        }
        ui.app.write("/status\r")?;
        let expected = if enabled {
            "enabled (Tavily)"
        } else {
            "disabled"
        };
        ui.wait(|s| {
            s.rows(0, s.size().1)
                .any(|row| row.contains("web search") && row.contains(expected))
        })?;
        if step > 0 {
            ui.xterm_checkpoint(if enabled {
                "status-enabled"
            } else {
                "status-disabled"
            });
        }
        ui.app.write("/ask fixture\r")?;
        let request = ui.server.request()?;
        let names: Vec<_> = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect();
        if enabled {
            assert_eq!(names, ["bash", "web_search", "web_extract"]);
        } else {
            assert_eq!(names, ["bash"]);
        }
        assert!(!request.to_string().contains("tvly-fixture-secret"));
        if step > 0 {
            assert!(request["messages"].to_string().contains("WEB_TURN_0"));
        }
        ui.server.headers()?;
        let marker = format!("WEB_TURN_{step}");
        ui.server.content(&marker)?;
        ui.server.finish("stop")?;
        ui.wait(|s| s.contents().contains(&marker) && spinner(s).is_none())?;
    }
    let transcript = String::from_utf8_lossy(&ui.app.transcript()).into_owned();
    assert!(!transcript.contains("tvly-fixture-secret"));
    assert!(!transcript.contains("mcp_discover"));
    assert!(
        !json!(history_entries(&ui.app.home)?)
            .to_string()
            .contains("tvly-fixture-secret")
    );
    assert!(
        !json!(log_events(&ui.app.home)?)
            .to_string()
            .contains("tvly-fixture-secret")
    );
    ui.export_xterm("web-search")?;
    ui.app.exit()
}

#[test]
fn shell_history_shares_execution_ids_without_polluting_editor_recall() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["agent_settings"]["build_in_tools"] =
        json!(["read_file", "write_file", "edit_file", "bash"]);
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("printf 'USER_%s\\n' OUTPUT; false\r")?;
    ui.wait(|s| {
        s.contents().contains("USER_OUTPUT")
            && s.contents().matches("tester theseus-shell>").count() >= 2
    })?;
    ui.app.write("/ask inspect\r")?;
    let first = ui.server.request()?;
    let history = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["function"]["name"] == "shell_history")
        .unwrap();
    assert!(
        history["function"]["parameters"]["properties"]["pattern"]["description"]
            .as_str()
            .unwrap()
            .contains("Search")
    );
    let messages = first["messages"].to_string();
    assert!(
        messages.contains("<history_id>1</history_id>"),
        "{messages}"
    );
    assert!(messages.contains("<exit_code>1</exit_code>"));
    ui.server.headers()?;
    ui.server.delta(tool_delta("printf 'AGENT_%s\\n' OUTPUT"))?;
    ui.server.finish("tool_calls")?;
    ui.server.request()?;
    // Row 2 is the /ask prompt. It must not be exposed, even by exact ID.
    let calls = [
        json!({"action":"list"}),
        json!({"action":"search","query":"printf","failed_only":true}),
        json!({"action":"read","id":1}),
        json!({"action":"read","id":2}),
        json!({"action":"read","id":3}),
        json!({"action":"search","pattern":"_output"}),
        json!({"action":"search","pattern":"_output","offset":1,"limit":1}),
        json!({"action":"search","query":"user_%","pattern":"_output","failed_only":true}),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, args)| {
        json!({
            "index":i,"id":format!("history{i}"),"type":"function",
            "function":{"name":"shell_history","arguments":args.to_string()}
        })
    })
    .collect::<Vec<_>>();
    ui.server.headers()?;
    ui.server
        .delta(json!({"role":"assistant","tool_calls":calls}))?;
    ui.server.finish("tool_calls")?;
    let next = ui.server.request()?;
    let results = next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .skip(1)
        .map(|m| m["content"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 8);
    assert_eq!(results[0].lines().count(), 3, "{results:?}");
    assert!(results[0].contains("\tagent\t0\t") && results[0].contains("\tuser\t1\t"));
    assert!(!results[0].contains("AGENT_OUTPUT"));
    assert!(results[1].contains("USER_") && !results[1].contains("AGENT_"));
    assert!(results[2].contains("USER_OUTPUT"));
    assert!(results[3].contains("No such command"));
    assert!(results[4].contains("AGENT_OUTPUT"));
    let hits = results[5].lines().collect::<Vec<_>>();
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert!(hits[0].ends_with("\tLine\tExcerpt"));
    assert!(
        hits[1].starts_with("3\t") && hits[1].ends_with("\tAGENT_OUTPUT"),
        "{hits:?}"
    );
    assert!(
        hits[2].starts_with("1\t") && hits[2].ends_with("\tUSER_OUTPUT"),
        "{hits:?}"
    );
    assert_eq!(results[6], format!("{}\n{}\n", hits[0], hits[2]));
    assert_eq!(results[7], results[6]);
    ui.server.headers()?;
    ui.server.content("HISTORY_OK")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("HISTORY_OK") && spinner(s).is_none())?;
    ui.app.write("\x1b[A")?;
    ui.wait(|s| s.contents().matches("/ask inspect").count() >= 2)?;
    ui.app.write("\x1b[A")?;
    ui.wait(|s| s.contents().matches("USER_%s").count() >= 2)?;
    ui.app.write("\x03")?;
    ui.app.exit()
}

#[test]
fn parallel_bash_ctrl_c_stops_the_group_and_preserves_next_prompt() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app
        .write("/shell local_var=original; printf 'PARENT_%s\\n' READY\r")?;
    ui.wait(|s| s.contents().contains("PARENT_READY"))?;
    ui.app.write("/ask run independent tools\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    let commands = [
        "printf 'LEFT_%s\\n' \"$local_var\"; exec sleep 30",
        "printf 'RIGHT_%s\\n' \"$local_var\" >&2; exec sleep 30",
        "touch must-not-start",
    ];
    let calls = commands
        .into_iter()
        .enumerate()
        .map(|(i, command)| {
            let mut call = tool_delta(command)["tool_calls"][0].take();
            call["index"] = json!(i);
            call["id"] = json!(format!("parallel_{i}"));
            if i < 2 {
                call["function"]["arguments"] =
                    json!(json!({"command":command,"independent":true}).to_string());
            }
            call
        })
        .collect::<Vec<_>>();
    ui.server
        .delta(json!({"role":"assistant","tool_calls":calls}))?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| {
        let text = s.contents();
        text.contains("LEFT_original") && text.contains("RIGHT_original") && spinner(s).is_some()
    })?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Agent tool execution interrupted") && spinner(s).is_none())?;
    ui.app
        .write("/shell printf 'AFTER_%s\\n' \"$local_var\"\r")?;
    ui.wait(|s| s.contents().contains("AFTER_original"))?;
    assert!(!cwd.join("must-not-start").exists());
    let history = ui.history();
    for marker in ["LEFT_original", "RIGHT_original", "AFTER_original"] {
        assert_eq!(history.matches(marker).count(), 1, "{history}");
    }
    ui.app.write("/ask continue\r")?;
    let request = ui.server.request()?;
    let replies = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|msg| msg["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 3);
    for (i, reply) in replies.iter().enumerate() {
        assert_eq!(reply["tool_call_id"], format!("parallel_{i}"));
        assert!(reply["content"].as_str().unwrap().contains("interrupted"));
    }
    ui.server.headers()?;
    ui.server.content("AFTER_CANCEL_OK")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("AFTER_CANCEL_OK") && spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn background_job_can_be_listed_and_stopped_while_agent_is_busy() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask start service\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta("");
    call["tool_calls"][0]["function"]["arguments"] = json!(
        json!({
            "command":"exec sleep 30", "background":true, "wait_seconds":0
        })
        .to_string()
    );
    ui.server.delta(call)?;
    ui.server.finish("tool_calls")?;
    let next = ui.server.request()?;
    let result = next["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    let pid = result
        .strip_prefix("Background PID ")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    let path = result
        .lines()
        .find_map(|line| line.strip_prefix("Command output log: "))
        .unwrap();
    assert!(Path::new(path).is_file());
    let frame = ui.wait(|s| s.contents().contains("Background PID"))?;
    let row = frame
        .screen()
        .rows(0, SIZE.cols)
        .position(|s| s.starts_with("Background PID"))
        .unwrap() as u16;
    assert_eq!(
        frame.screen().cell(row, 0).unwrap().bgcolor(),
        vt100::Color::Rgb(234, 243, 255)
    );
    ui.server.headers()?;
    ui.app.write("/ps\r")?;
    ui.wait(|s| {
        s.contents().contains("ELAPSED  COMMAND")
            && s.rows(0, s.size().1)
                .any(|line| line.starts_with(&format!("{pid}  ")) && line.contains("exec sleep 30"))
    })?;
    ui.app.write("/stop -1\r")?;
    ui.wait(|s| s.contents().contains("Usage: /stop [PID]"))?;
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    ui.app.write(&format!("/stop {pid}\r"))?;
    ui.wait(|s| {
        s.contents()
            .contains(&format!("Stopping background PID {pid}"))
    })?;
    let start = Instant::now();
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    ui.server.content("JOB_FINISHED")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("JOB_FINISHED") && spinner(s).is_none())?;
    ui.app.write("/stop\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("No matching running background jobs.")
    })?;
    ui.app.exit()?;
    assert!(!Path::new(path).exists());
    Ok(())
}

#[test]
fn image_input_controls_read_file_attachments_and_status_after_model_selection() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["agent_settings"]["build_in_tools"] = json!(["read_file"]);
    config["agent_settings"]["image_input"] = json!({"enable":true, "max_width":2, "max_height":2});
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(&cwd)?;
    image::RgbImage::new(4, 2)
        .save(cwd.join("sample.png"))
        .map_err(io::Error::other)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    for (enabled, expected, answer) in [
        (true, "enabled (2×2)", "IMAGE_OK"),
        (false, "disabled", "TEXT_ONLY_OK"),
    ] {
        if !enabled {
            ui.app.write("/config\r\r\r")?;
            ui.wait(|s| s.contents().contains("> 1. Yes — Enable image input"))?;
            ui.app.write("\x1b[B\r")?;
            ui.wait(|s| s.contents().contains("Config saved") && !s.hide_cursor())?;
        }
        ui.app.write("/status\r")?;
        ui.wait(|s| {
            s.contents()
                .lines()
                .any(|l| l.contains("image input") && l.contains(expected))
        })?;
        ui.app.write("/ask read sample.png\r")?;
        let request = ui.server.request()?;
        assert_eq!(
            request["tools"].to_string().contains("local image"),
            enabled
        );
        assert!(request.get("image_input").is_none());
        ui.server.headers()?;
        ui.server.delta(json!({"role":"assistant","tool_calls":[{
            "index":0,"id":"read","type":"function",
            "function":{"name":"read_file","arguments":json!({"path":"sample.png"}).to_string()}
        }]}))?;
        ui.server.finish("tool_calls")?;
        let next = ui.server.request()?;
        let tool = next["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .unwrap();
        assert_eq!(tool["tool_call_id"], "read");
        if enabled {
            assert!(
                tool["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("image/jpeg, 2x1")
            );
            assert!(
                tool["content"][1]["image_url"]["url"]
                    .as_str()
                    .unwrap()
                    .starts_with("data:image/jpeg;base64,")
            );
        } else {
            assert!(
                tool["content"]
                    .as_str()
                    .unwrap()
                    .contains("image input is disabled")
            );
        }
        ui.server.headers()?;
        ui.server.content(answer)?;
        ui.server.finish("stop")?;
        ui.wait(|s| s.contents().contains(answer) && spinner(s).is_none())?;
    }
    ui.app.exit()
}
