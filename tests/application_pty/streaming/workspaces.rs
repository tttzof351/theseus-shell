use super::*;

fn cli(home: &Path, args: &[&str]) -> io::Result<String> {
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", home)
        .current_dir(home)
        .args(args)
        .output()?;
    assert!(output.status.success(), "{args:?}: {output:?}");
    Ok(String::from_utf8(output.stdout).unwrap())
}

#[test]
fn workspace_switch_cancels_stream_reaps_service_and_resets_conversation() -> io::Result<()> {
    let mut ui = Ui::start()?;
    cli(
        &ui.app.home,
        &["--create-workspace", "work", "--clone", "default"],
    )?;
    ui.app.write("/ask OLD_TASK\r")?;
    let first = ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta("");
    call["tool_calls"][0]["function"]["arguments"] = json!(
        json!({
            "command":"exec sleep 60","background":true,"wait_seconds":0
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
        .find_map(|l| l.strip_prefix("Command output log: "))
        .unwrap();
    ui.server.headers()?;
    ui.server.content("OLD_STREAM")?;
    ui.wait(|s| s.contents().contains("OLD_STREAM"))?;
    ui.app.write("/workspace work\r")?;
    ui.wait(|s| s.contents().contains("Stop and switch"))?;
    ui.app.write("\x1b")?;
    ui.wait(|s| !s.contents().contains("Stop and switch") && spinner(s).is_some())?;
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    assert!(cli(&ui.app.home, &["--list-workspaces"])?.contains("* default"));
    ui.app.write("/workspace work\r")?;
    ui.wait(|s| s.contents().contains("Stop and switch"))?;
    ui.app.write("\x1b[B\r")?;
    ui.server.action(Action::ExpectClosed)?;
    ui.wait(|s| s.contents().contains("tester [work] theseus-shell>"))?;
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(!Path::new(path).exists());
    ui.app.write("/ask NEW_TASK\r")?;
    let fresh = ui.server.request()?;
    let mut expected = first["messages"].clone();
    expected.as_array_mut().unwrap().last_mut().unwrap()["content"] = json!("NEW_TASK");
    assert_eq!(fresh["messages"], expected);
    assert_eq!(fresh["tools"], first["tools"]);
    ui.server.headers()?;
    ui.server.content("WORK_ANSWER")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("WORK_ANSWER") && spinner(s).is_none())?;
    let logs = cli(&ui.app.home, &["--export-logs"])?;
    assert!(logs.contains("NEW_TASK") && !logs.contains("OLD_TASK"));
    let old = cli(&ui.app.home, &["-w", "default", "--export-logs"])?;
    assert!(old.contains("OLD_TASK") && !old.contains("NEW_TASK"));
    ui.app.exit()
}

#[test]
fn workspace_picker_clones_config_and_switch_keeps_directory_but_resets_shell() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    let home = app.home.clone();
    let root = home.join(".theseus");
    let source = fs::read(root.join("config.jsonc"))?;
    app.write("/workspace\r")?;
    app.wait_until(|b| screen_text(b).contains("Create workspace"))?;
    app.write("create\r")?;
    app.wait_until(|b| screen_text(b).contains("Name:"))?;
    app.write("work\r")?;
    app.wait_until(|b| screen_text(b).contains("Clone an existing config"))?;
    app.write("\x1b[B\r")?;
    app.wait_until(|b| screen_text(b).contains("includes credentials"))?;
    app.write("\r")?;
    app.wait_until(|b| screen_text(b).contains("Switch now?"))?;
    app.write("\r")?;
    app.wait_until(settled_prompt_is_visible)?;
    let copy = root.join("workspaces/work/config.jsonc");
    assert_eq!(fs::read(&copy)?, source);
    let mut config: Value = serde_json::from_slice(&source)?;
    config["workspace_settings"]["env"] = json!({"WS_ONLY":"company"});
    fs::write(&copy, serde_json::to_vec_pretty(&config)?)?;
    fs::create_dir(home.join("project"))?;
    app.write("cd ~/project && export PREVIOUS_SHELL=yes\r")?;
    app.wait_until(|b| screen_text(b).contains("tester project>"))?;
    app.write("/workspace work\r")?;
    let bytes = app.wait_until(|b| screen_text(b).contains("tester [work] project>"))?;
    assert!(find_bytes(&bytes, b"\x1b]0;[work]project\x1b\\").is_some());
    app.write("printf 'ENV_%s_%s\\n' \"$WS_ONLY\" \"${PREVIOUS_SHELL:-clean}\"\r")?;
    app.wait_until(|b| screen_text(b).contains("ENV_company_clean"))?;
    assert!(cli(&home, &["/status"])?.contains("Workspace: work"));
    assert!(cli(&home, &["-w", "default", "/status"])?.contains("Workspace: default"));
    assert!(cli(&home, &["--list-workspaces"])?.contains("* work"));
    let offset = app.transcript_len();
    app.write("/workspace default\r")?;
    let bytes = app.wait_until(|b| screen_text(b).trim_end().ends_with("tester project>"))?;
    assert!(find_bytes(&bytes[offset..], b"\x1b]0;project\x1b\\").is_some());
    assert_eq!(
        String::from_utf8_lossy(&bytes)
            .matches("\x1b[22;0t")
            .count(),
        1
    );
    app.write("printf 'BACK_%s\\n' \"${WS_ONLY:-empty}\"\r")?;
    app.wait_until(|b| screen_text(b).contains("BACK_empty"))?;
    let default = cli(&home, &["--export-logs"])?;
    assert!(default.contains("BACK_") && !default.contains("ENV_"));
    let work = cli(&home, &["-w", "work", "--export-logs"])?;
    assert!(!work.contains("BACK_") && work.contains("ENV_"));
    app.exit()
}

fn assert_in_use(home: &Path, args: &[&str]) -> io::Result<()> {
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", home)
        .current_dir(home)
        .args(args)
        .output()?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("in use"),
        "{output:?}"
    );
    Ok(())
}

#[test]
fn workspace_selection_only_changes_this_tab_and_future_launches() -> io::Result<()> {
    let mut first = ApplicationPty::start()?;
    let home = first.home.clone();
    let mut second = ApplicationPty::start_with_home_and_cwd(
        home.clone(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )?;
    second.keep_home();
    for name in ["work", "personal"] {
        cli(&home, &["--create-workspace", name])?;
    }
    first.write("/workspace work\r")?;
    first.wait_until(|b| screen_text(b).contains("tester [work] theseus-shell>"))?;
    second.write("/status\r")?;
    second.wait_until(|b| screen_text(b).contains("Workspace: default"))?;
    second.write("/workspace personal\r")?;
    second.wait_until(|b| screen_text(b).contains("tester [personal] theseus-shell>"))?;
    assert!(cli(&home, &["/status"])?.contains("Workspace: personal"));
    assert_in_use(&home, &["--rename-workspace", "work", "new"])?;
    assert_in_use(&home, &["--delete-workspace", "work"])?;
    first.write("/status\r")?;
    first.wait_until(|b| screen_text(b).contains("Workspace: work"))?;
    first.write("/workspace work\r")?;
    first.wait_until(|b| screen_text(b).contains("Active workspace: work"))?;
    second.exit()?;
    assert!(cli(&home, &["--list-workspaces"])?.contains("* work"));
    cli(&home, &["--rename-workspace", "personal", "home"])?;
    first.exit()
}

#[test]
fn workspace_headless_uses_local_skills_env_and_lease_without_logging() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut cfg: Value = serde_json::from_slice(&fs::read(&path)?)?;
    cfg["logging_settings"] = json!({"enabled":false});
    cfg["agent_settings"]
        .as_object_mut()
        .unwrap()
        .remove("max_resume_traj");
    cfg["workspace_settings"] = json!({"env":{"WS_TOKEN":"company"}});
    cfg["skills"] = json!({"enabled":true,"project_dirs":[]});
    fs::write(&path, serde_json::to_vec(&cfg)?)?;
    cli(&home, &["--create-workspace", "work", "--clone", "default"])?;
    let root = home.join(".theseus/workspaces/work");
    let skill = root.join("skills/rust-review");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: rust-review\ndescription: Check local code\n---\nBODY\n",
    )?;
    let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", &home)
        .current_dir(&home)
        .args(["-w", "work", "-p", "hi"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let request = server.request()?;
    assert!(
        request["messages"].to_string().contains("rust-review"),
        "{request}"
    );
    assert_in_use(&home, &["--delete-workspace", "work"])?;
    server.headers()?;
    server.delta(tool_delta(r#"printf 'TEST_%s' "$WS_TOKEN""#))?;
    server.finish("tool_calls")?;
    let next = server.request()?;
    assert!(
        next["messages"].to_string().contains("TEST_company"),
        "{next}"
    );
    server.headers()?;
    server.content("DONE")?;
    server.finish("stop")?;
    let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("logs/logs.sqlite3").exists());
    cli(&home, &["--rename-workspace", "work", "renamed"])?;
    fs::remove_dir_all(home)
}

#[test]
fn workspace_switch_reaps_parallel_tools_and_discards_pending_calls() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir(&cwd)?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    cli(
        &ui.app.home,
        &["--create-workspace", "work", "--clone", "default"],
    )?;
    ui.app.write("/ask OLD_PARALLEL_TASK\r")?;
    let original = ui.server.request()?;
    ui.server.headers()?;
    let mut calls = vec![];
    for i in 0..3 {
        let command = if i == 2 {
            "touch must-not-start".to_owned()
        } else {
            format!("exec sh -c 'echo $$ > pid{i}; printf RUNNING_%s {i}; exec sleep 60'")
        };
        let mut call = tool_delta("")["tool_calls"][0].take();
        call["id"] = json!(format!("task_{i}"));
        call["index"] = json!(i);
        call["function"]["arguments"] =
            json!(json!({"command":command,"independent":i<2}).to_string());
        calls.push(call);
    }
    ui.server
        .delta(json!({"role":"assistant","tool_calls":calls}))?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| s.contents().contains("RUNNING_0") && s.contents().contains("RUNNING_1"))?;
    ui.app.write("/workspace work\r")?;
    ui.wait(|s| s.contents().contains("tester [work] theseus-shell>"))?;
    for i in 0..2 {
        let pid = fs::read_to_string(cwd.join(format!("pid{i}")))?
            .trim()
            .parse::<i32>()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }
    assert!(!cwd.join("must-not-start").exists());
    ui.app.write("/ask FRESH_TASK\r")?;
    let request = ui.server.request()?;
    let mut expected = original["messages"].clone();
    expected.as_array_mut().unwrap().last_mut().unwrap()["content"] = json!("FRESH_TASK");
    assert_eq!(request["messages"], expected);
    assert_eq!(request["tools"], original["tools"]);
    ui.server.headers()?;
    ui.server.content("FRESH_OK")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("FRESH_OK") && spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn workspace_rejects_invalid_target_before_teardown_and_reopens_previous_on_startup_error()
-> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    cli(&app.home, &["--create-workspace", "broken"])?;
    let root = app.home.join(".theseus/workspaces/broken");
    let path = root.join("config.jsonc");
    let original = fs::read(&path)?;
    fs::write(&path, "invalid")?;
    app.write("/shell export CHECK_SESSION=present\r")?;
    app.wait_until(|b| {
        screen_text(b).contains("CHECK_SESSION=present")
            && screen_text(b).trim_end().ends_with("theseus-shell>")
    })?;
    app.write("/workspace broken\r")?;
    app.wait_until(|b| screen_text(b).contains("Workspace: "))?;
    app.write("printf 'STATE_%s\\n' \"$CHECK_SESSION\"\r")?;
    app.wait_until(|b| screen_text(b).contains("STATE_present"))?;
    fs::write(&path, original)?;
    fs::write(root.join("logs"), "cannot open as a directory")?;
    app.write("/workspace broken\r")?;
    app.wait_until(|b| screen_text(b).contains("Workspace switch failed"))?;
    assert!(cli(&app.home, &["--list-workspaces"])?.contains("* default"));
    app.write("printf 'FALLBACK_%s\\n' OK\r")?;
    app.wait_until(|b| screen_text(b).contains("FALLBACK_OK"))?;
    app.exit()
}

#[test]
fn workspace_switch_requires_only_the_selected_provider() -> io::Result<()> {
    let mut app = ApplicationPty::start()?;
    cli(&app.home, &["--create-workspace", "sparse"])?;
    let path = app.home.join(".theseus/workspaces/sparse/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let settings = &mut config["llm_request_settings"];
    let zai = settings["zai"].take();
    *settings = json!({"provider": "zai"});
    fs::write(&path, serde_json::to_vec(&config)?)?;
    app.write("/workspace sparse\r")?;
    app.wait_until(|b| screen_text(b).contains("llm_request_settings.zai"))?;
    assert!(cli(&app.home, &["--list-workspaces"])?.contains("* default"));
    config["llm_request_settings"]["zai"] = zai;
    let valid = serde_json::to_vec(&config)?;
    fs::write(&path, &valid)?;
    app.write("/workspace sparse\r")?;
    app.wait_until(|b| screen_text(b).contains("tester [sparse] theseus-shell>"))?;
    app.write("/config\r\x1b[B\r")?;
    app.wait_until(|b| screen_text(b).contains("Custom — Not configured"))?;
    app.write("\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\r")?;
    app.wait_until(|b| screen_text(b).contains("Custom Chat Completions URL"))?;
    app.write("https://gateway.test/chat\r\r")?;
    app.wait_until(|b| screen_text(b).contains("Select model (Custom)"))?;
    app.write("\x03")?;
    app.wait_until(|b| screen_text(b).contains("Config cancelled"))?;
    assert_eq!(fs::read(&path)?, valid);
    app.exit()
}
