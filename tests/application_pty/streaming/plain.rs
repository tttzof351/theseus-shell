use super::*;

#[test]
fn headless_custom_config_uses_its_endpoint_and_migrates_only_that_file() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let default = home.join(".theseus/config.jsonc");
    let custom = home.join("ci config.jsonc");
    fs::rename(&default, &custom)?;
    let original = fs::read(&custom)?;
    let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .current_dir(&home)
        .args(["--config", "ci config.jsonc", "-p", "review this"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let body = server.request()?;
    assert_eq!(body["model"], "test/model");
    assert_eq!(
        body["messages"].as_array().unwrap().last().unwrap()["content"],
        "review this"
    );
    server.headers()?;
    server.content("CUSTOM_OK")?;
    server.finish("stop")?;
    let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"CUSTOM_OK\n");
    assert!(!default.exists());
    assert_eq!(
        fs::read(custom.with_added_extension("pre-providers.bak"))?,
        original
    );
    fs::remove_dir_all(home)
}

#[test]
fn plain_sse_cli_commits_text_once_and_routes_truncation_to_stderr() -> io::Result<()> {
    for args in [vec!["-p", "plain stream"], vec!["/ask", "plain stream"]] {
        let (home, server) = SseServer::start()?;
        let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .args(args)
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        server.request()?;
        server.headers()?;
        server.content("**PLAIN_")?;
        server.delta(json!({"content":"ANSWER**", "reasoning":"PLAIN_REASONING"}))?;
        server.finish("length")?;
        let output = wait_cli_exit(child, Duration::from_secs(2))?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.ends_with("PLAIN_REASONING\n**PLAIN_ANSWER**\n"),
            "{stdout}"
        );
        assert_eq!(stdout.matches("PLAIN_REASONING").count(), 1);
        assert_eq!(stdout.matches("PLAIN_ANSWER").count(), 1);
        assert!(String::from_utf8_lossy(&output.stderr).contains("Response truncated"));
        assert!(!output.stdout.contains(&0x1b) && !output.stderr.contains(&0x1b));
        fs::remove_dir_all(home)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn plain_sse_sigint_preserves_prefix_closes_http_and_exits_130() -> io::Result<()> {
    for prefix in [false, true] {
        let (home, server) = SseServer::start()?;
        let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .args(["-p", "interrupt stream"])
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        server.request()?;
        if prefix {
            server.headers()?;
            server.content("PLAIN_PREFIX")?;
            // Plain text blocks stay buffered until completion/cancellation.
            // Receipt telemetry precedes assembly and is not an enqueue barrier.
            let started = Instant::now();
            while !log_events(&home)?
                .iter()
                .any(|event| event["event"] == "llm_first_text_enqueued")
            {
                assert!(
                    started.elapsed() < WAIT_TIMEOUT,
                    "prefix was not accepted by the output queue"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
        server.action(Action::ExpectClosed)?;
        let output = wait_cli_exit(child, Duration::from_secs(2))?;
        assert_eq!(output.status.code(), Some(130));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            if prefix { "PLAIN_PREFIX\n" } else { "" }
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("interrupted"));
        assert!(!output.stdout.contains(&0x1b) && !output.stderr.contains(&0x1b));
        fs::remove_dir_all(home)?;
    }
    Ok(())
}

#[test]
fn plain_sse_broken_pipe_cancels_live_tool_output() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .args(["-p", "tool stream"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    server.request()?;
    server.headers()?;
    server.delta(tool_delta("printf 'PIPE_%s\\n' READY; exec sleep 30"))?;
    server.finish("tool_calls")?;
    let output = wait_cli_exit(child, Duration::from_secs(2))?;
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn sqlite_cleanup_protects_live_process_and_reclaims_it_after_crash() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let exe = env!("CARGO_BIN_EXE_theseus");
    let mut child = ProcessCommand::new(exe)
        .env("HOME", &home)
        .args(["-p", "LIVE_QUESTION"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()?;
    server.request()?;
    let db = rusqlite::Connection::open(home.join(".theseus/logs/logs.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute("UPDATE events SET created=1", [])
        .map_err(io::Error::other)?;
    let path = home.join(".theseus/config.jsonc");
    let mut cfg: Value = serde_json::from_slice(&fs::read(&path)?)?;
    cfg["logging_settings"] = json!({"max_events_size_mb":0,"max_trajectories":0});
    fs::write(&path, serde_json::to_vec(&cfg)?)?;
    let cleanup = || -> io::Result<()> {
        let status = ProcessCommand::new(exe)
            .env("HOME", &home)
            .arg("/exit")
            .output()?;
        assert!(status.status.success(), "{status:?}");
        Ok(())
    };
    let export = || -> io::Result<Vec<Value>> {
        let output = ProcessCommand::new(exe)
            .env("HOME", &home)
            .arg("--export-logs")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    cleanup()?;
    let archived = export()?;
    let alive = archived
        .iter()
        .find(|s| !s["messages"].as_array().unwrap().is_empty())
        .unwrap();
    assert_eq!(alive["events"][0]["event"], "session_start");
    assert_eq!(
        alive["messages"].as_array().unwrap().last().unwrap()["content"],
        "LIVE_QUESTION"
    );
    let query = |args: &[&str]| -> io::Result<Value> {
        let output = ProcessCommand::new(exe)
            .env("HOME", &home)
            .args(args)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let listed = query(&["--list-sessions", "--with-trajectory", "--json"])?;
    assert_eq!(listed[0]["id"], alive["id"]);
    assert_eq!(listed[0]["first_question"], "LIVE_QUESTION");
    let short = &listed[0]["id"].as_str().unwrap()[..8];
    assert_eq!(
        query(&["--export-trajectory", short])?["messages"],
        alive["messages"]
    );
    assert_eq!(query(&["--export-session", "latest"])?["id"], alive["id"]);
    child.kill()?;
    child.wait()?;
    cleanup()?;
    assert!(
        export()?
            .iter()
            .all(|s| s["id"] != alive["id"] && s["messages"] == json!([]))
    );
    drop(db);
    fs::remove_dir_all(home)
}

#[test]
fn headless_zero_tool_output_lines_keeps_command_and_answer() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["shell_settings"] = json!({"tool_output_lines":0});
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .current_dir(&home)
        .args(["-p", "check"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    server.request()?;
    server.headers()?;
    let command = "printf 'HIDDEN_%s\\n' OUT; printf 'HIDDEN_%s\\n' ERR >&2";
    server.delta(tool_delta(command))?;
    server.finish("tool_calls")?;
    let messages = server.request()?["messages"].to_string();
    server.headers()?;
    server.content("FINAL_OK")?;
    server.finish("stop")?;
    let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(command) && stdout.contains("FINAL_OK"),
        "{stdout}"
    );
    for marker in ["HIDDEN_OUT", "HIDDEN_ERR"] {
        assert!(messages.contains(marker));
        assert!(!stdout.contains(marker));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(marker));
    }
    fs::remove_dir_all(home)
}

#[test]
fn headless_shell_history_respects_output_preference_across_processes() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["agent_settings"]["build_in_tools"] = json!(["bash", "shell_history"]);
    config["shell_settings"] = json!({"save_command_output":false});
    fs::write(path, serde_json::to_vec_pretty(&config)?)?;
    let start = || {
        ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .current_dir(&home)
            .args(["-p", "check"])
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
    };
    let first = start()?;
    server.request()?;
    server.headers()?;
    server.delta(tool_delta("printf 'PRIVATE_%s' OUTPUT"))?;
    server.finish("tool_calls")?;
    let reply = server.request()?;
    assert!(reply["messages"].to_string().contains("PRIVATE_OUTPUT"));
    server.headers()?;
    server.content("DONE")?;
    server.finish("stop")?;
    assert!(wait_cli_exit(first, WAIT_TIMEOUT)?.status.success());

    let second = start()?;
    server.request()?;
    server.headers()?;
    server.delta(json!({"role":"assistant","tool_calls":[{"index":0,"id":"read","type":"function",
        "function":{"name":"shell_history","arguments":json!({"action":"read","id":1}).to_string()}}]}))?;
    server.finish("tool_calls")?;
    let reply = server.request()?;
    let text = reply["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(
        text.contains("source=agent") && text.contains("Output was not saved"),
        "{text}"
    );
    assert!(!text.contains("PRIVATE_OUTPUT"));
    server.headers()?;
    server.content("DONE")?;
    server.finish("stop")?;
    assert!(wait_cli_exit(second, WAIT_TIMEOUT)?.status.success());
    fs::remove_dir_all(home)
}
