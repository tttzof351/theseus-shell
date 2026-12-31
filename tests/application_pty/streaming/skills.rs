use super::*;

fn fixture() -> io::Result<(PathBuf, PathBuf, SseServer)> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["agent_settings"]["build_in_tools"] = json!(["read_file"]);
    config.as_object_mut().unwrap().remove("skills");
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let cwd = home.join("theseus-shell");
    for (root, name) in [
        (cwd.join(".agents/skills"), "review"),
        (home.join(".theseus/skills"), "release"),
    ] {
        fs::create_dir_all(root.join(name))?;
        fs::write(
            root.join(name).join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: Check {name}\nallowed-tools: bash\n---\nBODY_{name}\n"
            ),
        )?;
    }
    Ok((home, cwd, server))
}

fn directory_reminder(cwd: &Path) -> Value {
    let path = cwd.canonicalize().unwrap();
    json!({"role":"user", "content":format!(
        "<reminder>\n<working_dir>{}</working_dir>\n</reminder>", path.display()
    )})
}

fn read_twice(server: &SseServer, cwd: &Path) -> io::Result<()> {
    let path = ".agents/skills/review/SKILL.md";
    let mut calls = vec![];
    for (i, args) in [
        json!({"path":path,"end_line":5}),
        json!({"path":cwd.join(path),"start_line":6}),
    ]
    .into_iter()
    .enumerate()
    {
        calls.push(json!({
            "index": i, "id": format!("read{i}"), "type": "function",
            "function": {"name": "read_file", "arguments": args.to_string()}
        }));
    }
    server.headers()?;
    server.delta(json!({"role":"assistant","tool_calls":calls}))?;
    server.finish("tool_calls")?;
    let next = server.request()?;
    let results = next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert!(
        results[0]["content"]
            .as_str()
            .unwrap()
            .contains("Check review")
    );
    assert!(
        results[1]["content"]
            .as_str()
            .unwrap()
            .contains("BODY_review")
    );
    server.headers()?;
    server.content("REVIEW_DONE")?;
    server.finish("stop")
}

// The picker closes before the worker acknowledges the selection. No spinner
// appears for local commands, and selecting an active skill is silent.
fn wait_for_skills_command(ui: &Ui, count: usize) -> io::Result<()> {
    ui.app.wait_until(|_| {
        log_events(&ui.app.home).is_ok_and(|events| {
            events
                .iter()
                .filter(|e| e["event"] == "command_finish" && e["fields"]["input"] == "/skills")
                .count()
                == count
        })
    })?;
    Ok(())
}

#[test]
fn skills_picker_activates_once_and_reads_publish_one_notice_across_resize() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    let path = cwd.join(".agents/skills/review/SKILL.md");
    let description =
        "Check review comments for missing tests and edge cases before merging the pull request.";
    fs::write(
        &path,
        fs::read_to_string(&path)?.replace("Check review", description),
    )?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.wait(|s| s.contents().contains("◆ Skills available: review, release") && !s.hide_cursor())?;
    ui.xterm_checkpoint("startup");
    ui.app.write("printf 'SHELL_%s\\n' MARKER\r")?;
    ui.wait(|s| s.contents().contains("SHELL_MARKER"))?;
    ui.app.write("/skills\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("> review [project]\n    Check review comments")
            && s.contents()
                .contains("    pull request.\n  release [global]\n    Check release\nEnter: select")
    })?;
    ui.xterm_checkpoint("picker");
    ui.app.write("missing")?;
    ui.wait(|s| {
        let text = s.contents();
        text.contains("Search: missing")
            && text.contains("    pull request.\nEnter: select")
            && !text.contains("release [global]")
            && text.matches("Enter: select").count() == 1
    })?;
    ui.xterm_checkpoint("filtered");
    ui.app.write("xyz")?;
    ui.wait(|s| {
        let text = s
            .contents()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        text.contains("Search: missingxyz\n  No matches\nEnter: select")
            && !text.contains("review [project]")
            && text.matches("Enter: select").count() == 1
    })?;
    ui.xterm_checkpoint("empty");
    ui.app.write("\x03")?;
    ui.wait(|s| !s.contents().contains("Available skills") && !s.hide_cursor())?;
    ui.app.write("/skills\r")?;
    ui.wait(|s| s.contents().contains("release [global]"))?;
    ui.app.write("release\r")?;
    wait_for_skills_command(&ui, 2)?;
    ui.wait(|s| s.contents().contains("Skill activated: release") && !s.hide_cursor())?;
    ui.app.write("/skills\r")?;
    ui.wait(|s| s.contents().contains("release [global] [active]"))?;
    ui.app.write("release\r")?;
    wait_for_skills_command(&ui, 3)?;
    ui.wait(|s| !s.contents().contains("Available skills") && !s.hide_cursor())?;
    ui.app.write("/ask review changes\r")?;
    let first = ui.server.request()?;
    let messages = first["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5, "{messages:?}");
    assert!(
        messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("BODY_release")
    );
    assert!(
        messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("<available_skills>")
    );
    assert!(
        !messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("BODY_review")
    );
    let shell = messages[3]["content"].as_str().unwrap();
    assert_eq!(messages[3]["role"], "user");
    assert!(shell.starts_with("<reminder>\n"));
    assert!(shell.contains("<command>printf 'SHELL_%s\\n' MARKER</command>"));
    assert!(shell.contains("<output>SHELL_MARKER"));
    assert!(shell.ends_with("</output>\n</shell_command>\n</reminder>"));
    assert_eq!(messages[4]["content"], "review changes");
    assert_eq!(first["tools"].as_array().unwrap().len(), 1);
    assert_eq!(first["tools"][0]["function"]["name"], "read_file");
    read_twice(&ui.server, &cwd)?;
    ui.wait(|s| s.contents().contains("REVIEW_DONE") && spinner(s).is_none())?;
    ui.resize(26, 78)?;
    ui.app.write("/ask continue\r")?;
    let next = ui.server.request()?;
    assert_eq!(next["messages"][3], messages[3]);
    let turns = next["messages"].as_array().unwrap();
    assert_eq!(turns[turns.len() - 2], directory_reminder(&cwd));
    assert_eq!(turns.last().unwrap()["content"], "continue");
    assert_eq!(
        next["messages"]
            .to_string()
            .matches("<shell_command>")
            .count(),
        1
    );
    assert_eq!(
        next["messages"]
            .to_string()
            .matches("<available_skills>")
            .count(),
        1
    );
    ui.server.headers()?;
    ui.server.content("SKILLS_FINISHED")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("SKILLS_FINISHED") && spinner(s).is_none())?;
    let history = ui.history();
    for msg in [
        "Skill activated: release",
        "Skills available: review, release",
        "Skill read: review",
    ] {
        assert_eq!(history.matches(msg).count(), 1, "{history}");
    }
    assert!(
        !history.contains("read_file") && !history.contains("BODY_"),
        "{history}"
    );
    ui.export_xterm("skills")?;
    ui.app.exit()
}

#[test]
fn skills_headless_notices_only_go_to_stderr() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .current_dir(&cwd)
        .args(["-p", "review changes"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let request = server.request()?;
    assert_eq!(request["messages"][2], directory_reminder(&cwd));
    assert_eq!(request["messages"][3]["content"], "review changes");
    assert!(
        request["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Check review")
    );
    read_twice(&server, &cwd)?;
    let result = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"REVIEW_DONE\n");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr),
        "◆ Skills available: review, release\n◆ Skill read: review\n"
    );
    fs::remove_dir_all(home)
}

#[test]
fn skills_compact_keeps_selected_instructions_out_of_the_summary() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("/skills\r")?;
    ui.wait(|s| s.contents().contains("review [project]"))?;
    ui.app.write("\r")?;
    wait_for_skills_command(&ui, 1)?;
    ui.wait(|s| s.contents().contains("Skill activated: review") && !s.hide_cursor())?;
    ui.app.write("printf 'COMPACT_%s\\n' MARKER\r")?;
    ui.wait(|s| s.contents().contains("COMPACT_MARKER"))?;
    ui.app.write("/ask first\r")?;
    let first = ui.server.request()?;
    assert!(first["messages"].to_string().contains("BODY_review"));
    assert!(first["messages"].to_string().contains("COMPACT_MARKER"));
    ui.server.headers()?;
    ui.server.content("FIRST_ANSWER")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("FIRST_ANSWER") && spinner(s).is_none())?;
    ui.app.write("/compact\r")?;
    let compact = ui.server.request()?;
    assert!(!compact["messages"].to_string().contains("<reminder>"));
    assert!(!compact["messages"].to_string().contains("COMPACT_MARKER"));
    ui.server.headers()?;
    ui.server.content("SUMMARY")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("Agent context compacted") && spinner(s).is_none())?;
    ui.app.write("/ask second\r")?;
    let next = ui.server.request()?;
    let turns = next["messages"].as_array().unwrap();
    assert_eq!(turns[turns.len() - 2], directory_reminder(&cwd));
    let messages = next["messages"].to_string();
    assert!(!messages.contains("COMPACT_MARKER"));
    assert_eq!(messages.matches("BODY_review").count(), 1);
    assert_eq!(messages.matches("<available_skills>").count(), 1);
    ui.server.headers()?;
    ui.server.content("SECOND_ANSWER")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("SECOND_ANSWER") && spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn skills_empty_directory_stays_silent_and_normal_files_keep_previews() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    fs::remove_dir_all(cwd.join(".agents"))?;
    fs::remove_dir_all(home.join(".theseus/skills"))?;
    fs::write(cwd.join("SKILL.md"), "unregistered")?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("/ask read\r")?;
    let first = ui.server.request()?;
    assert_eq!(first["messages"].as_array().unwrap().len(), 3);
    assert_eq!(first["messages"][1], directory_reminder(&cwd));
    assert_eq!(first["messages"][2]["content"], "read");
    ui.server.headers()?;
    ui.server.delta(json!({"role":"assistant","tool_calls":[{
        "index": 0, "id": "other", "type": "function",
        "function": {"name": "read_file", "arguments": json!({"path":"SKILL.md"}).to_string()}
    }]}))?;
    ui.server.finish("tool_calls")?;
    let next = ui.server.request()?;
    assert!(next["messages"].to_string().contains("unregistered"));
    assert_eq!(
        next["messages"].to_string().matches("<reminder>").count(),
        1
    );
    ui.server.headers()?;
    ui.server.content("ORDINARY_FILE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("ORDINARY_FILE") && spinner(s).is_none())?;
    let transcript = ui.history();
    assert!(transcript.contains("read_file SKILL.md"), "{transcript}");
    assert!(
        !transcript.contains("◆") && !transcript.contains("No skills found"),
        "{transcript}"
    );
    ui.app.write("/skills\r")?;
    ui.wait(|s| s.contents().contains("No skills found"))?;
    wait_for_skills_command(&ui, 1)?;
    ui.app.exit()
}

#[test]
fn skills_follow_shell_cd_and_restore_only_current_manual_selection() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    fs::remove_dir_all(home.join(".theseus/skills"))?;
    let other = cwd.join("other/.agents/skills/review");
    fs::create_dir_all(&other)?;
    fs::write(
        other.join("SKILL.md"),
        "---\nname: review\ndescription: OTHER_PROJECT\n---\nOTHER_BODY\n",
    )?;
    fs::create_dir(cwd.join("empty"))?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.wait(|s| s.contents().contains("◆ Skills available: review"))?;
    ui.app.write("/skills\r")?;
    ui.wait(|s| s.contents().contains("review [project]"))?;
    ui.app.write("\r")?;
    wait_for_skills_command(&ui, 1)?;
    for (index, (dir, command)) in [
        ("theseus-shell", ""),
        ("other", "cd other"),
        ("empty", "cd ../empty"),
        ("theseus-shell", "cd .."),
    ]
    .into_iter()
    .enumerate()
    {
        if !command.is_empty() {
            ui.app.write(&format!("{command}\r"))?;
            ui.wait(|s| {
                !s.hide_cursor()
                    && s.rows(0, s.size().1)
                        .nth(usize::from(s.cursor_position().0))
                        .is_some_and(|row| row.trim_end() == format!("tester {dir}>"))
            })?;
        }
        let expected = [1, 2, 2, 3][index];
        ui.app.wait_until(|bytes| {
            terminal_history_rows(bytes)
                .join("\n")
                .matches("◆ Skills available: review")
                .count()
                == expected
        })?;
        ui.app.write("/ask review\r")?;
        let messages = ui.server.request()?["messages"].to_string();
        assert_eq!(
            messages.matches("<available_skills>").count(),
            usize::from(dir != "empty")
        );
        assert_eq!(messages.contains("OTHER_PROJECT"), dir == "other");
        assert!(!messages.contains("OTHER_BODY"));
        assert_eq!(messages.contains("Check review"), dir == "theseus-shell");
        assert_eq!(
            messages.matches("BODY_review").count(),
            usize::from(dir == "theseus-shell")
        );
        let answer = format!("DONE_{index}");
        ui.server.headers()?;
        ui.server.content(&answer)?;
        ui.server.finish("stop")?;
        ui.wait(|s| s.contents().contains(&answer) && spinner(s).is_none())?;
    }
    assert_eq!(ui.history().matches("Skills available: review").count(), 3);
    ui.app.exit()
}

// Stop at the first appearance of the prompt so a later redraw cannot hide a late notice.
fn assert_notice_before_prompt(bytes: &[u8], prompt: &str, notice: &str) {
    let mut parser = vt100::Parser::new(SIZE.rows, SIZE.cols, 0);
    for chunk in bytes.split_inclusive(|&b| b == b'>') {
        parser.process(chunk);
        let screen = parser.screen().contents();
        if screen.contains(prompt) {
            assert!(
                screen.contains(notice),
                "missing {notice} before {prompt}: {screen}"
            );
            return;
        }
    }
    panic!("missing prompt {prompt}");
}

#[test]
fn skills_directory_notices_skip_unchanged_globals_and_intermediate_reminders() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    fs::create_dir_all(cwd.join("one/two"))?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    assert_notice_before_prompt(
        &ui.app.transcript(),
        "tester theseus-shell>",
        "◆ Skills available: review, release",
    );
    ui.app.write("/shell go() { cd one; }; go\r")?;
    ui.wait(|s| s.contents().contains("tester one>"))?;
    assert_notice_before_prompt(
        &ui.app.transcript(),
        "tester one>",
        "◆ Skills available: release",
    );
    ui.app.write("cd two && false\r")?;
    ui.wait(|s| s.contents().contains("tester two>") && !s.hide_cursor())?;
    ui.app.write("/ask check\r")?;
    let request = ui.server.request()?;
    let messages = request["messages"].to_string();
    assert_eq!(messages.matches("<available_skills>").count(), 1);
    let catalog = request["messages"][1]["content"].as_str().unwrap();
    let shell = request["messages"][2]["content"].as_str().unwrap();
    assert!(catalog.contains("one/two</working_dir>"));
    assert!(shell.contains("one/two</working_dir>"));
    assert!(!messages.contains("Check review"));
    assert!(shell.contains("<command>cd two &amp;&amp; false</command>"));
    assert_eq!(messages.matches("<shell_command>").count(), 1);
    assert!(!messages.contains("go()"));
    ui.server.headers()?;
    ui.server.content("READY_IN_TWO")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("READY_IN_TWO") && spinner(s).is_none())?;
    let history = ui.history();
    assert_eq!(
        history.matches("◆ Skills available:").count(),
        2,
        "{history}"
    );
    assert_eq!(history.matches("◆ Skills available: release").count(), 1);
    ui.app.exit()
}

#[test]
fn disabled_skills_are_silent_at_start_after_cd_and_on_file_reads() -> io::Result<()> {
    let (home, cwd, server) = fixture()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["skills"] = json!({"enabled":false});
    fs::write(path, serde_json::to_vec(&config)?)?;
    fs::create_dir(cwd.join("sub"))?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    ui.app.write("cd sub\r")?;
    ui.wait(|s| s.contents().contains("tester sub>") && !s.hide_cursor())?;
    ui.app.write("/skills\r")?;
    wait_for_skills_command(&ui, 1)?;
    ui.app.write("/ask read\r")?;
    let first = ui.server.request()?;
    let messages = first["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    let shell = messages[1]["content"].as_str().unwrap();
    assert!(shell.starts_with("<reminder>\n"));
    assert!(shell.contains("<command>cd sub</command>"));
    assert!(shell.contains("theseus-shell/sub</working_dir>"));
    assert_eq!(messages[2]["content"], "read");
    ui.server.headers()?;
    ui.server.delta(json!({"role":"assistant","tool_calls":[{
        "index": 0, "id": "read", "type": "function",
        "function": {"name":"read_file","arguments":json!({"path":"~/.theseus/skills/release/SKILL.md"}).to_string()}
    }]}))?;
    ui.server.finish("tool_calls")?;
    let next = ui.server.request()?;
    assert!(next["messages"].to_string().contains("BODY_release"));
    ui.server.headers()?;
    ui.server.content("DISABLED_DONE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("DISABLED_DONE") && spinner(s).is_none())?;
    let history = ui.history();
    assert!(history.contains("read_file"), "{history}");
    assert!(
        !history.contains('◆') && !history.contains("Available skills"),
        "{history}"
    );
    ui.app.exit()
}
