use super::*;

fn messages(req: &Value) -> &[Value] {
    req["messages"].as_array().unwrap()
}

fn reply(ui: &Ui, text: &str) -> io::Result<()> {
    ui.server.headers()?;
    ui.server.content(text)?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains(text))?;
    Ok(())
}

#[test]
fn reset_discards_prior_messages_followups_and_wait_handles() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask OLD_QUESTION\r")?;
    let first = ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta("");
    call["tool_calls"][0]["function"]["arguments"] = json!(
        json!({
            "command": "exec sleep 60", "background": true, "wait_seconds": 0
        })
        .to_string()
    );
    ui.server.delta(call)?;
    ui.server.finish("tool_calls")?;
    let service = ui.server.request()?;
    assert!(
        messages(&service).last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("job_id: ")
    );
    assert!(
        service["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "wait")
    );
    ui.server.headers()?;
    ui.server.content("OLD_PREFIX")?;
    ui.wait(|s| s.contents().contains("OLD_PREFIX"))?;
    ui.app.write("/ask OLD_FOLLOWUP\r")?;
    ui.server.action(Action::ExpectClosed)?;
    let followup = ui.server.request()?;
    assert_eq!(
        messages(&followup).last().unwrap()["content"],
        "OLD_FOLLOWUP"
    );
    reply(&ui, "OLD_REPLY")?;
    ui.wait(|s| spinner(s).is_none())?;

    ui.app.write("/reset\r")?;
    ui.wait(|s| s.contents().contains("Agent context has been reset") && spinner(s).is_none())?;
    ui.app.write("/ask NEW_QUESTION\r")?;
    let fresh = ui.server.request()?;
    // Keep normal startup reminders, but no history or jobs from the old agent.
    let mut expected = messages(&first).to_vec();
    expected.last_mut().unwrap()["content"] = json!("NEW_QUESTION");
    assert_eq!(messages(&fresh), expected);
    assert_eq!(fresh["tools"], first["tools"]);
    reply(&ui, "NEW_REPLY")?;
    ui.wait(|s| spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn local_commands_during_stream_do_not_interrupt_or_enter_the_conversation() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask FIRST_QUESTION\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("START_STREAM")?;
    ui.wait(|s| s.contents().contains("START_STREAM"))?;
    ui.app.write("/status\r")?;
    ui.wait(|s| metric(s, "messages", "2") && spinner(s).is_some())?;
    ui.app.write("/mcp\r")?;
    ui.wait(|s| s.contents().contains("No MCP servers configured."))?;
    ui.app.write("/help\r")?;
    ui.wait(|s| s.contents().contains("Inline autosuggestions") && s.contents().contains("/help"))?;
    ui.app.write("/history FIRST_QUESTION\r")?;
    ui.wait(|s| s.contents().contains("Search: FIRST_QUESTION"))?;
    ui.app.write("\x1b")?;
    ui.wait(|s| !s.contents().contains("Search: FIRST_QUESTION"))?;
    ui.app.write("FIRST_QUESTION\x12")?;
    ui.wait(|s| s.contents().contains("Search: FIRST_QUESTION"))?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().trim_end().ends_with("> FIRST_QUESTION") && spinner(s).is_some())?;
    ui.app.write("\x15/reset\r")?;
    ui.wait(|s| s.contents().trim_end().ends_with("/reset"))?;
    ui.server.content(" END_STREAM")?;
    ui.server.finish("stop")?;
    ui.wait(|s| {
        spinner(s).is_none()
            && s.contents().contains("END_STREAM")
            && s.contents().trim_end().ends_with("/reset")
    })?;
    let history = ui.history();
    for marker in ["START_STREAM", "END_STREAM", "No MCP servers configured."] {
        assert_eq!(history.matches(marker).count(), 1, "{history}");
    }
    ui.app.write("\x03/ask SECOND_QUESTION\r")?;
    let req = ui.server.request()?;
    let events = log_events(&ui.app.home)?;
    assert_eq!(
        events
            .iter()
            .filter(
                |e| e["event"] == "command_finish" && e["fields"]["input"] == "/ask FIRST_QUESTION"
            )
            .count(),
        1
    );
    let chat = messages(&req);
    assert!(
        chat.iter()
            .any(|m| m["content"] == "START_STREAM END_STREAM")
    );
    let questions: Vec<_> = chat
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str())
        .filter(|s| !s.starts_with("<reminder>"))
        .collect();
    assert_eq!(questions, ["FIRST_QUESTION", "SECOND_QUESTION"]);
    reply(&ui, "DONE_SECOND")?;
    ui.export_xterm("local-commands-stream")?;
    ui.app.exit()
}

#[test]
fn local_mcp_shows_discovered_servers_while_waiting_for_headers() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let mut config: Value = serde_json::from_slice(&fs::read(&path)?)?;
    config["mcp_servers"] = json!({"fixture_docs":{"command":"unused","disabled":true}});
    fs::write(path, serde_json::to_vec(&config)?)?;
    let mut ui = Ui::start_in(home, server, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    ui.app.write("/ask inspect servers\r")?;
    ui.server.request()?;
    ui.app.write("/mcp\r")?;
    ui.wait(|s| s.contents().contains("fixture_docs") && metric(s, "status", "disabled"))?;
    reply(&ui, "ORIGINAL_REPLY")?;
    ui.app.exit()
}

#[test]
fn local_status_during_tool_shows_committed_usage_without_yielding() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let gate = ui.app.home.join("release");
    ui.app.write("/ask run a command\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta(&format!(
        "printf 'TOOL_%s\\n' START; while [ ! -f '{}' ]; do sleep 0.02; done; printf 'TOOL_%s\\n' END",gate.display()
    )))?;
    ui.server
        .event(json!({"choices":[],"usage":{"prompt_tokens":87}}))?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| s.contents().contains("TOOL_START"))?;
    ui.app.write("/status\r")?;
    ui.wait(|s| metric(s, "llm calls", "1") && metric(s, "context tokens", "87"))?;
    assert!(ui.server.requests.try_recv().is_err());
    fs::write(gate, "")?;
    let req = ui.server.request()?;
    let last = messages(&req).last().unwrap();
    assert_eq!(last["tool_call_id"], "call_fixture");
    assert!(last["content"].as_str().unwrap().contains("TOOL_END"));
    assert!(!req["messages"].to_string().contains("/status"));
    reply(&ui, "DONE_TOOL")?;
    let history = ui.history();
    assert_eq!(history.matches("TOOL_START").count(), 1, "{history}");
    assert_eq!(history.matches("TOOL_END").count(), 1, "{history}");
    assert!(
        history.find("TOOL_START").unwrap() < history.find("> /status").unwrap()
            && history.find("> /status").unwrap() < history.find("TOOL_END").unwrap(),
        "{history}"
    );
    ui.export_xterm("local-commands-tool")?;
    ui.app.exit()
}

#[test]
fn interrupt_preserves_only_visible_text_and_discards_pending_calls() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let marker = ui.app.home.join("forbidden");
    ui.app.write("/ask original\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(json!({"reasoning":"PRIVATE_REASON"}))?;
    ui.server
        .delta(tool_delta(&format!("touch '{}'", marker.display())))?;
    ui.server.content("**ACCEPTED_PREFIX**")?;
    ui.wait(|s| s.contents().contains("ACCEPTED_PREFIX"))?;
    ui.app.write("/ask\rfirst line\rsecond line\r/end\r")?;
    ui.server.action(Action::ExpectClosed)?;
    let req = ui.server.request()?;
    assert!(
        messages(&req).ends_with(&[
            json!({"role":"assistant","content":"**ACCEPTED_PREFIX**"}),
            json!({"role":"user","content":"first line\nsecond line"})
        ]),
        "{req}"
    );
    assert!(!marker.exists());
    ui.app.write("echo switch to agent\x07\r")?;
    ui.server.action(Action::ExpectClosed)?;
    let req = ui.server.request()?;
    assert_eq!(
        messages(&req).last().unwrap()["content"],
        "echo switch to agent"
    );
    reply(&ui, "ANSWER_AFTER_INTERRUPT")?;
    ui.wait(|s| spinner(s).is_none())?;
    assert_eq!(ui.history().matches("ACCEPTED_PREFIX").count(), 1);
    assert!(!ui.history().contains("[cancelled]"));
    ui.app.exit()
}

fn wait_call(ui: &Ui, id: &str, job: &str) -> io::Result<()> {
    ui.server.headers()?;
    ui.server.delta(
        json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function",
        "function":{"name":"wait","arguments":json!({"job_id":job}).to_string()}}]}),
    )?;
    ui.server.finish("tool_calls")
}

#[test]
fn yield_then_wait_can_yield_again_without_replaying_the_command() -> io::Result<()> {
    for explicit in [false, true] {
        let mut ui = Ui::start()?;
        let gate = ui.app.home.join("release");
        let starts = ui.app.home.join("starts");
        ui.app.write("/ask test\r")?;
        ui.server.request()?;
        ui.server.headers()?;
        let command = format!(
            "echo x >> '{}'; printf 'JOB_%s\\n' READY; while [ ! -f '{}' ]; do sleep 0.02; done; printf '<JOB_%s>\\n' DONE; exit 17",
            starts.display(),
            gate.display()
        );
        ui.server.delta(tool_delta(&command))?;
        ui.server.finish("tool_calls")?;
        ui.wait(|s| s.contents().contains("JOB_READY"))?;
        ui.app.write("echo tests running\x07\r")?;
        let req = ui.server.request()?;
        let m = messages(&req);
        assert_eq!(m.last().unwrap()["content"], "echo tests running");
        let running = &m[m.len() - 2];
        assert_eq!(running["tool_call_id"], "call_fixture");
        let value: Value = serde_json::from_str(running["content"].as_str().unwrap())?;
        assert_eq!(value["status"], "running");
        let job = value["job_id"].as_str().unwrap();
        assert!(
            req["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["function"]["name"] == "wait")
        );
        wait_call(&ui, "wait1", job)?;
        ui.wait(|s| s.contents().contains("wait("))?;
        ui.app.write("/ask another question\r")?;
        let next = ui.server.request()?;
        let m = messages(&next);
        assert_eq!(m[m.len() - 2]["tool_call_id"], "wait1");
        assert_eq!(m[m.len() - 2]["content"], running["content"]);
        assert_eq!(m.last().unwrap()["content"], "another question");
        if explicit {
            wait_call(&ui, "wait2", job)?;
        } else {
            reply(&ui, "ANSWER_DURING_JOB")?;
        }
        assert!(ui.server.requests.try_recv().is_err());
        fs::write(gate, "")?;
        let req = ui.server.request()?;
        let last = messages(&req).last().unwrap();
        if explicit {
            assert_eq!(last["tool_call_id"], "wait2");
            assert!(last["content"].as_str().unwrap().contains("<JOB_DONE>"));
        } else {
            let text = last["content"].as_str().unwrap();
            assert!(
                text.contains("<tool_completed>")
                    && text.contains("<exit_code>17</exit_code>")
                    && text.contains("&lt;JOB_DONE&gt;")
                    && text.contains(job),
                "{text}"
            );
        }
        assert_eq!(fs::read_to_string(starts)?, "x\n");
        wait_call(&ui, "wait3", job)?;
        let req = ui.server.request()?;
        assert!(
            messages(&req).last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("already_delivered")
        );
        assert_eq!(req["messages"].to_string().matches("JOB_DONE").count(), 1);
        reply(&ui, "ALL_FINISHED")?;
        ui.wait(|s| spinner(s).is_none())?;
        if !explicit {
            ui.export_xterm("followup-notify")?;
        }
        ui.app.exit()?;
    }
    Ok(())
}

#[test]
fn background_yields_early_wait_cancel_preserves_pid_and_external_kill_completes_it()
-> io::Result<()> {
    let mut ui = Ui::start()?;
    let pidfile = ui.app.home.join("pid");
    ui.app.write("/ask service\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta("");
    call["tool_calls"][0]["function"]["arguments"] = json!(json!({
        "command":format!("echo $$ > '{}'; echo SERVICE_RUNNING; exec sleep 60",pidfile.display()),
        "background":true,"wait_seconds":30
    }).to_string());
    ui.server.delta(call)?;
    ui.server.finish("tool_calls")?;
    let start = Instant::now();
    while !fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n')) {
        assert!(start.elapsed() < WAIT_TIMEOUT);
        thread::sleep(Duration::from_millis(5));
    }
    ui.app.write("/ask is it running?\r")?;
    let req = ui.server.request()?;
    let m = messages(&req);
    let result = m[m.len() - 2]["content"].as_str().unwrap();
    let pid = fs::read_to_string(pidfile)?.trim().parse::<i32>().unwrap();
    assert!(result.starts_with(&format!("Background PID {pid} (running)")));
    let job = result
        .lines()
        .find_map(|l| l.strip_prefix("job_id: "))
        .unwrap();
    wait_call(&ui, "service_wait", job)?;
    ui.wait(|s| s.contents().contains("wait("))?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("interrupted") && spinner(s).is_none())?;
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    ui.app.write("/ask wait for shutdown\r")?;
    let req = ui.server.request()?;
    assert!(
        req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "wait")
    );
    wait_call(&ui, "service_wait_again", job)?;
    ui.wait(|s| s.contents().matches("wait(").count() >= 2)?;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let req = ui.server.request()?;
    let last = messages(&req).last().unwrap();
    assert_eq!(last["tool_call_id"], "service_wait_again");
    assert!(
        last["content"].as_str().unwrap().contains("exited 143"),
        "{last}"
    );
    assert!(!req.to_string().contains("<tool_completed>"));
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    reply(&ui, "CLEAN_EXIT")?;
    ui.wait(|s| spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn pending_calls_are_skipped_and_cancel_reaps_foreground_after_yield() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let marker = ui.app.home.join("must_not_run");
    let pidfile = ui.app.home.join("pid");
    ui.app.write("/ask start\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    let mut call = tool_delta(&format!(
        "exec sh -c 'echo $$ > \"{}\"; echo STARTED_$1; exec sleep 60' sh FIRST",
        pidfile.display()
    ));
    call["tool_calls"].as_array_mut().unwrap().push(json!({"index":1,"id":"later","type":"function","function":{"name":"bash","arguments":json!({"command":format!("touch '{}'",marker.display())}).to_string()}}));
    ui.server.delta(call)?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| s.contents().contains("STARTED_FIRST"))?;
    let pid = fs::read_to_string(pidfile)?.trim().parse::<i32>().unwrap();
    ui.app.write("what is happening\r")?;
    let req = ui.server.request()?;
    let m = messages(&req);
    assert_eq!(m[m.len() - 3]["tool_call_id"], "call_fixture");
    assert_eq!(m[m.len() - 2]["tool_call_id"], "later");
    assert!(
        m[m.len() - 2]["content"]
            .as_str()
            .unwrap()
            .contains("Skipped")
    );
    assert_eq!(m.last().unwrap()["content"], "what is happening");
    reply(&ui, "RUNNING_FIRST")?;
    ui.app.write("\x03")?;
    ui.wait(|s| spinner(s).is_none() && s.contents().contains("interrupted"))?;
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(!marker.exists());
    ui.app.write("/shell printf 'SHELL_%s\\n' OK\r")?;
    ui.wait(|s| s.contents().contains("SHELL_OK"))?;
    assert!(ui.server.requests.try_recv().is_err());
    ui.app.exit()
}

#[test]
fn completion_during_generation_waits_for_the_answer_and_is_saved_once() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let gate = ui.app.home.join("release");
    ui.app.write("/ask run tests\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta(&format!(
        "printf 'CHECK_%s\\n' START; while [ ! -f '{}' ]; do sleep 0.02; done; printf 'CHECK_%s\\n' END",
        gate.display()
    )))?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| s.contents().contains("CHECK_START"))?;
    ui.app.write("/ask what tests?\r")?;
    let req = ui.server.request()?;
    assert_eq!(req["tools"].as_array().unwrap().len(), 1);
    assert_eq!(req["tools"][0]["function"]["name"], "wait");
    ui.server.headers()?;
    ui.server.content("ANSWER_START ")?;
    ui.wait(|s| s.contents().contains("ANSWER_START"))?;
    fs::write(gate, "")?;
    ui.wait(|s| s.contents().contains("CHECK_END"))?;
    ui.server.content("ANSWER_END")?;
    ui.server.finish("stop")?;
    let req = ui.server.request()?;
    let m = messages(&req);
    assert_eq!(m[m.len() - 2]["content"], "ANSWER_START ANSWER_END");
    assert!(
        m.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("CHECK_END")
    );
    reply(&ui, "TESTS_FINISHED")?;
    ui.wait(|s| spinner(s).is_none())?;
    let exported = std::process::Command::new(env!("CARGO_BIN_EXE_theseus"))
        .env("HOME", &ui.app.home)
        .args(["--export-trajectory", "latest"])
        .output()?;
    assert!(exported.status.success());
    let snapshot: Value = serde_json::from_slice(&exported.stdout)?;
    let saved = snapshot.to_string();
    for marker in [
        "tool_completed",
        "CHECK_END",
        "what tests?",
        "ANSWER_START ANSWER_END",
    ] {
        assert_eq!(saved.matches(marker).count(), 1, "{saved}");
    }
    ui.app.exit()
}

#[test]
fn user_shell_runs_while_agent_bash_is_waiting() -> io::Result<()> {
    let mut ui = Ui::start()?;
    fs::write(ui.app.home.join("local-listing"), "")?;
    ui.app.write("/ask run tool\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta(
        "printf 'TOOL_%s\\n' READY; while [ ! -f \"$HOME/release\" ]; do sleep 0.02; done; printf 'TOOL_%s\\n' DONE"
    ))?;
    ui.server.finish("tool_calls")?;
    ui.wait(|s| s.contents().contains("TOOL_READY"))?;
    ui.app.write("\x1b[200~ls \"$HOME\"\x1b[201~")?;
    ui.wait(|s| {
        s.contents().trim_end().ends_with("ls \"$HOME\"") && !s.contents().contains("local-listing")
    })?;
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("local-listing") && spinner(s).is_some())?;
    ui.app.write("printf 'LOCAL_%s\\n' WAIT; sleep 60\r")?;
    ui.wait(|s| s.contents().contains("LOCAL_WAIT"))?;
    ui.app.write("\x03")?;
    ui.wait(|s| spinner(s).is_some() && s.contents().trim_end().ends_with('>'))?;
    ui.app.write("/shell touch \"$HOME/release\"\r")?;
    let request = ui.server.request()?;
    let result = messages(&request).last().unwrap();
    assert_eq!(result["role"], "tool");
    assert!(result["content"].as_str().unwrap().contains("TOOL_DONE"));
    assert!(!request.to_string().contains("local-listing"));
    reply(&ui, "FINISHED_TOOL")?;
    ui.wait(|s| spinner(s).is_none())?;
    let events = log_events(&ui.app.home)?;
    for input in [
        "/ask run tool",
        "ls \"$HOME\"",
        "/shell touch \"$HOME/release\"",
    ] {
        assert_eq!(
            events
                .iter()
                .filter(|e| e["event"] == "command_finish" && e["fields"]["input"] == input)
                .count(),
            1,
            "{input}"
        );
    }
    ui.export_xterm("shell-during-tool")?;
    ui.app.exit()
}

#[test]
fn vim_owns_the_terminal_while_agent_streams_and_runs_a_tool() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let file = ui.app.home.join("during-agent.txt");
    ui.app.write("/ask keep working\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("BEFORE_VIM ")?;
    ui.wait(|s| s.contents().contains("BEFORE_VIM"))?;
    ui.app.write(&format!(
        "vim -u NONE -U NONE -i NONE -n -N --cmd 'set t_RV= t_u7=' '{}'\r",
        file.display()
    ))?;
    ui.wait(|s| s.alternate_screen() && s.contents().contains("during-agent.txt"))?;
    ui.app.write("iLIVE_EDITOR")?;
    ui.wait(|s| s.contents().contains("LIVE_EDITOR"))?;

    // More events than the backend channel can hold. The next request
    // must arrive before Vim releases the terminal.
    for _ in 0..128 {
        ui.server.content("word ")?;
    }
    ui.server.delta(tool_delta("printf 'DURING_%s\\n' VIM"))?;
    ui.server.finish("tool_calls")?;
    let request = ui.server.request()?;
    let result = messages(&request).last().unwrap();
    assert!(result["content"].as_str().unwrap().contains("DURING_VIM"));
    ui.server.headers()?;
    ui.server.content("AFTER_VIM")?;
    ui.server.finish("stop")?;
    ui.app.write("_ONLY")?;
    ui.wait(|s| {
        s.alternate_screen()
            && s.contents().contains("LIVE_EDITOR_ONLY")
            && !s.contents().contains("AFTER_VIM")
    })?;
    ui.xterm_checkpoint("editing");
    ui.app.write("\x1b:wq\r")?;
    ui.wait(|s| {
        !s.alternate_screen() && s.contents().contains("AFTER_VIM") && spinner(s).is_none()
    })?;
    assert_eq!(fs::read_to_string(file)?, "LIVE_EDITOR_ONLY\n");
    let history = ui.history();
    assert!(!history.contains("LIVE_EDITOR"));
    for marker in ["BEFORE_VIM", "DURING_VIM", "AFTER_VIM"] {
        assert_eq!(history.matches(marker).count(), 1, "{history}");
    }
    ui.export_xterm("vim-during-agent")?;
    ui.app.exit()
}
