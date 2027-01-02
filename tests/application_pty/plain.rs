use super::*;

#[test]
fn headless_and_piped_commands_emit_answer_once_without_ansi() -> io::Result<()> {
    for args in [vec!["-p", "held question"], vec!["/ask", "held question"]] {
        let (home, held) = held_json_fixture()?;
        let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .args(args)
            .env("HOME", &home)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        held.ready
            .recv_timeout(WAIT_TIMEOUT)
            .map_err(io::Error::other)?;
        held.release.send(()).map_err(io::Error::other)?;
        let output = wait_cli_exit(child, Duration::from_secs(2))?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.contains(&0x1b));
        assert!(!output.stderr.contains(&0x1b));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout)
                .matches("HELD_ANSWER")
                .count(),
            1
        );
        fs::remove_dir_all(home)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn headless_sigint_cancels_waiting_http_and_exits_130() -> io::Result<()> {
    let (home, held) = held_json_fixture()?;
    let child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .args(["-p", "held question"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    held.ready
        .recv_timeout(WAIT_TIMEOUT)
        .map_err(io::Error::other)?;
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let output = wait_cli_exit(child, Duration::from_secs(2))?;
    assert_eq!(output.status.code(), Some(130));
    assert!(String::from_utf8_lossy(&output.stderr).contains("interrupted"));
    assert!(output.stdout.is_empty());
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn closing_headless_stdout_cancels_tool_producer_without_hanging() -> io::Result<()> {
    let (home, server) = interrupted_agent_fixture()?;
    let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .args(["-p", "run tool"])
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    let output = wait_cli_exit(child, Duration::from_secs(3))?;
    server.join().unwrap();
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
    fs::remove_dir_all(home)?;
    Ok(())
}

#[test]
fn explicit_invalid_config_fails_before_running_or_creating_files() -> io::Result<()> {
    let home = temp_home()?;
    fs::write(home.join("invalid.jsonc"), "broken")?;
    for path in ["~/missing.jsonc", "~/invalid.jsonc"] {
        let output = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .args(["--p", "hello", "--config", path])
            .env("HOME", &home)
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains(home.join(&path[2..]).to_str().unwrap())
        );
    }
    assert!(!home.join("missing.jsonc").exists());
    assert!(!home.join(".theseus/config.jsonc").exists());
    assert_eq!(fs::read_to_string(home.join("invalid.jsonc"))?, "broken");
    fs::remove_dir_all(home)
}

#[test]
fn headless_chatgpt_reads_credentials_from_the_selected_file() -> io::Result<()> {
    let home = temp_home()?;
    let path = home.join("plan.jsonc");
    theseus::agent::AgentConfig::load_or_create_at(&path)?;
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    let id = uuid::Uuid::new_v4();
    let settings = &mut config["llm_request_settings"];
    settings["provider"] = "chatgpt".into();
    settings["chatgpt"]["account"] = id.to_string().into();
    settings["chatgpt"]["body"]["model"] = "test-plan".into();
    // An insufficient scope gives a distinctive local error before any HTTP request.
    config["chatgpt_auth"] = serde_json::json!({
        "host": uuid::Uuid::new_v4(), "accounts": [{
            "id":id, "client_id":"issued", "subject":"test",
            "credentials":{"access_token":"fixture-access","refresh_token":"fixture-refresh",
                "id_token":"fixture-id","expires_at":0,"earliest_refresh_at":0,"scope":"openid"}
        }]
    });
    fs::write(&path, serde_json::to_vec(&config)?)?;
    let output = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
        .args(["--prompt", "hello", "--config=~/plan.jsonc"])
        .env("HOME", &home)
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Enable ChatGPT plan usage"), "{stderr}");
    assert!(!stderr.contains("fixture-"));
    assert!(!home.join(".theseus/config.jsonc").exists());
    fs::remove_dir_all(home)
}

#[test]
fn plain_config_finishes_key_setup_and_preserves_selection_on_cancel_or_removal() -> io::Result<()>
{
    use std::process::Stdio;

    let home = temp_home()?;
    let path = home.join(".theseus/config.jsonc");
    let run = |input: &str| -> io::Result<String> {
        let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_theseus"))
            .arg("/config")
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(input.as_bytes())?;
        let output = wait_cli_exit(child, WAIT_TIMEOUT)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(!text.contains("fixture-key"));
        Ok(text)
    };
    let read = || -> io::Result<serde_json::Value> {
        Ok(
            serde_json::from_slice::<serde_json::Value>(&fs::read(&path)?)?["llm_request_settings"]
                .clone(),
        )
    };
    cache_key_catalog(&home, "zai", "fixture-key", &["glm-5.3"])?;
    cache_key_catalog(
        &home,
        "zai",
        "replacement-fixture-key",
        &["different-model"],
    )?;
    cache_key_catalog(
        &home,
        "fireworks",
        "fpk_fixture-key",
        &["accounts/fireworks/routers/test-route"],
    )?;
    cache_key_catalog(
        &home,
        "fireworks",
        "fw_fixture-key",
        &["accounts/fireworks/models/glm-5p3-flash"],
    )?;
    let output = run("2\n3\nfixture-key\nglm-5.3\n1\n")?;
    assert!(output.contains("Z.ai activated · glm-5.3"));
    assert_eq!(read()?["provider"], "zai");
    assert_eq!(read()?["zai"]["image_input"], true);
    let before = read()?;
    assert!(run("1\nother/model\n")?.contains("Config cancelled"));
    assert_eq!(read()?, before);
    let output = run("2\n3\n2\nreplacement-fixture-key\n")?;
    assert!(output.contains("glm-5.3 (current)"));
    let updated = read()?;
    assert_eq!(
        updated["zai"]["header"]["Authorization"],
        "Bearer replacement-fixture-key"
    );
    assert_eq!(updated["zai"]["body"]["model"], "glm-5.3");
    assert!(run("1\n\n\n")?.contains("Z.ai activated · glm-5.3"));
    run("2\n3\n3\n1\n")?;
    assert_eq!(read()?, updated);
    run("2\n3\n3\n2\n")?;
    let mut removed = updated;
    removed["zai"]["header"]["Authorization"] = "".into();
    assert_eq!(read()?, removed);
    assert!(run("1\n")?.contains("Z.ai API key:"));
    assert_eq!(read()?, removed);

    let output = run("2\n4\nfpk_fixture-key\n\n2\n")?;
    assert!(output.contains("Fireworks AI activated · accounts/fireworks/routers/test-route"));
    assert!(!output.contains("glm-5p3-flash"));
    let active = read()?;
    assert_eq!(active["zai"], removed["zai"]);
    assert_eq!(active["provider"], "fireworks");
    assert_eq!(
        active["fireworks"]["header"]["Authorization"],
        "Bearer fpk_fixture-key"
    );
    run("2\n4\n2\nfw_fixture-key\nglm-5p3-flash\n2\n")?;
    let changed = read()?;
    assert_eq!(
        changed["fireworks"]["body"]["model"],
        "accounts/fireworks/models/glm-5p3-flash"
    );
    assert_eq!(
        changed["fireworks"]["header"]["Authorization"],
        "Bearer fw_fixture-key"
    );
    run("1\naccounts/acme/deployments/custom\n2\n")?;
    assert_eq!(
        read()?["fireworks"]["body"]["model"],
        "accounts/acme/deployments/custom"
    );
    run("2\n4\n3\n2\n")?;
    let disconnected = read()?;
    assert_eq!(disconnected["provider"], "fireworks");
    assert_eq!(disconnected["fireworks"]["header"]["Authorization"], "");
    fs::remove_dir_all(home)?;
    Ok(())
}
