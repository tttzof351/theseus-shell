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
