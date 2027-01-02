use super::*;
use std::sync::mpsc;

#[test]
fn resume_prioritizes_the_current_directory_after_cd_and_keeps_other_sessions() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let cwd = home.join("theseus-shell");
    fs::create_dir_all(cwd.join("other"))?;
    let mut ui = Ui::start_in(home, server, &cwd)?;
    for (question, answer) in [
        ("LOCAL_QUERY", "LOCAL_REPLY"),
        ("OTHER_QUERY", "OTHER_REPLY"),
    ] {
        ui.app.write(&format!("/ask {question}\r"))?;
        ui.server.request()?;
        ui.server.headers()?;
        ui.server.content(answer)?;
        ui.server.finish("stop")?;
        ui.wait(|s| s.contents().contains(answer) && spinner(s).is_none())?;
        if question == "LOCAL_QUERY" {
            ui.app.write("/reset\r")?;
            ui.wait(|s| s.contents().contains("Agent context has been reset"))?;
            ui.app.write("cd other\r")?;
            ui.wait(|s| s.contents().trim_end().ends_with("tester other>"))?;
        }
    }
    ui.app.write("cd ..\r")?;
    ui.wait(|s| s.contents().trim_end().ends_with("tester theseus-shell>"))?;
    ui.app.write("/resume\r")?;
    let snapshot = ui.wait(|s| {
        let text = s.contents();
        text.split_once("Resume session")
            .is_some_and(|(_, menu)| menu.contains("LOCAL_QUERY") && menu.contains("OTHER_QUERY"))
    })?;
    let text = snapshot.screen().contents();
    let menu = text.split_once("Resume session").unwrap().1;
    assert!(
        menu.lines()
            .any(|line| line.starts_with("> ") && line.ends_with("LOCAL_QUERY")),
        "{menu}"
    );
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("Resumed session from"))?;
    ui.app.write("/ask follow up\r")?;
    let messages = ui.server.request()?["messages"].to_string();
    assert!(messages.contains("LOCAL_REPLY") && !messages.contains("OTHER_REPLY"));
    ui.server.headers()?;
    ui.server.content("RESUME_OK")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("RESUME_OK") && spinner(s).is_none())?;
    ui.app.exit()
}

#[test]
fn cancel_provider_error_and_eof_preserve_prefix_draft_and_next_operation() -> io::Result<()> {
    for outcome in ["cancel", "provider", "eof"] {
        let mut ui = Ui::start()?;
        ui.app.write("/ask interrupted stream\r")?;
        ui.server.request()?;
        ui.server.headers()?;
        ui.server.content("**PRESERVED_PREFIX**")?;
        ui.wait(|screen| screen.contents().contains("PRESERVED_PREFIX"))?;
        ui.app.write("KEPT_DRAFT")?;
        ui.wait(|screen| screen.contents().contains("KEPT_DRAFT"))?;
        ui.xterm_checkpoint("busy");
        match outcome {
            "cancel" => {
                let started = Instant::now();
                ui.app.write("\x03")?;
                ui.wait(|screen| {
                    screen.contents().contains("Agent request interrupted")
                        && spinner(screen).is_none()
                })?;
                assert!(
                    started.elapsed() <= Duration::from_millis(250),
                    "cancel acknowledgement: {:?}",
                    started.elapsed()
                );
                ui.server.action(Action::ExpectClosed)?;
            }
            "provider" => {
                ui.server
                    .event(json!({"error":{"code":503,"message":"provider fixture failure"}}))?;
                ui.server.action(Action::ExpectClosed)?;
            }
            "eof" => {
                // Incomplete event is discarded, including its marker.
                ui.server.bytes(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"LATE_REJECTED\"}}]}",
                )?;
                ui.server.action(Action::Close)?;
            }
            _ => unreachable!(),
        }
        ui.wait(|screen| {
            let text = screen.contents();
            text.contains("PRESERVED_PREFIX")
                && text.contains("KEPT_DRAFT")
                && spinner(screen).is_none()
                && text.contains(if outcome == "cancel" {
                    "[interrupted]"
                } else {
                    "[failed:"
                })
        })?;
        ui.xterm_checkpoint("interrupted");
        assert!(
            matches!(
                ui.server.requests.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ),
            "semantic prefix was retried"
        );
        ui.app.write("\x03/ask next operation\r")?;
        let request = ui.server.request()?;
        assert!(
            !request.to_string().contains("PRESERVED_PREFIX"),
            "partial response committed to trajectory"
        );
        ui.server.headers()?;
        ui.server.content("**NEXT_RESPONSE**")?;
        ui.server.finish("stop")?;
        ui.wait(|screen| screen.contents().contains("NEXT_RESPONSE") && spinner(screen).is_none())?;
        let history = ui.history();
        assert_eq!(
            history.matches("PRESERVED_PREFIX").count(),
            1,
            "{outcome}: {history}"
        );
        assert_eq!(
            history.matches("NEXT_RESPONSE").count(),
            1,
            "{outcome}: {history}"
        );
        assert!(!history.contains("LATE_REJECTED"), "{history}");
        ui.export_xterm(&format!("interruption-{outcome}"))?;
        ui.app.exit()?;
    }
    Ok(())
}

#[test]
fn retry_headers_heartbeat_and_tool_only_response_show_only_one_spinner() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("\x0c/ask retry fixture\r")?;
    let first_request = ui.server.request()?;
    let first = ui.wait(|screen| spinner(screen).is_some())?;
    assert_minimal_progress(first.screen());
    ui.server
        .bytes("HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    ui.server.action(Action::ExpectClosed)?;
    assert_eq!(first_request, ui.server.request()?);
    let retry = ui.wait(|screen| spinner(screen).is_some())?;
    assert_minimal_progress(retry.screen());
    ui.server.headers()?;
    ui.server.bytes(": keep-alive\n\n")?;
    ui.server.delta(json!({"role":"assistant", "reasoning_details":[{"index":0,"type":"reasoning.encrypted","data":"DO_NOT_LOG_ENCRYPTED","signature":"DO_NOT_LOG_SIGNATURE"}]}))?;
    ui.server.delta(json!({"role":"assistant", "tool_calls":[{"index":0,"function":{"arguments":"{\"command\":"}}]}))?;
    let glyph = spinner(retry.screen()).unwrap().1;
    let held = ui.wait(|screen| spinner(screen).is_some_and(|current| current.1 != glyph))?;
    assert_minimal_progress(held.screen());
    let rows = held
        .screen()
        .rows(0, held.screen().size().1)
        .collect::<Vec<_>>();
    let question = rows
        .iter()
        .position(|row| row.contains("retry fixture"))
        .unwrap();
    assert_eq!(
        spinner(held.screen()).unwrap().0,
        question + 1,
        "empty tool-only assistant block: {rows:?}"
    );
    ui.server.delta(json!({"tool_calls":[{"index":0,"id":"tool_late_id","type":"function","function":{"name":"bash","arguments":format!("{}}}", json!("printf 'RETRY_%s\\n' TOOL"))}}]}))?;
    ui.server.finish("tool_calls")?;
    ui.server.request()?;
    ui.wait(|screen| screen.contents().contains("RETRY_TOOL"))?;
    ui.server.headers()?;
    ui.server.content("RETRY_")?;
    ui.server.content("COMPLETE")?;
    ui.server.finish("stop")?;
    ui.wait(|screen| screen.contents().contains("RETRY_COMPLETE") && spinner(screen).is_none())?;
    let history = ui.history();
    assert_eq!(history.matches("RETRY_COMPLETE").count(), 1, "{history}");
    assert!(
        !history.contains("Working")
            && !history.contains("Waiting for response")
            && !history.contains("attempt"),
        "{history}"
    );
    assert!(
        !history
            .chars()
            .any(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch)),
        "{history}"
    );
    let events = log_events(&ui.app.home)?;
    let starts = events
        .iter()
        .filter(|event| event["event"] == "llm_request_start")
        .map(|event| &event["fields"])
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[0]["request_id"], starts[1]["request_id"]);
    assert_ne!(starts[0]["attempt_id"], starts[1]["attempt_id"]);
    assert_ne!(starts[1]["request_id"], starts[2]["request_id"]);
    for name in [
        "llm_stream_started",
        "llm_first_semantic_delta",
        "llm_stream_finished",
    ] {
        assert_eq!(
            events.iter().filter(|event| event["event"] == name).count(),
            2,
            "{name}: {events:?}"
        );
    }
    // Opaque reasoning/tool fragments count as semantic receipt, but only the
    // later text response is enqueued. Multiple text deltas log this once.
    let enqueued = events
        .iter()
        .filter(|event| event["event"] == "llm_first_text_enqueued")
        .collect::<Vec<_>>();
    assert_eq!(enqueued.len(), 1);
    assert_eq!(enqueued[0]["fields"]["request_id"], starts[2]["request_id"]);
    assert_eq!(enqueued[0]["fields"]["phase"], "enqueue");
    let telemetry = serde_json::to_string(&events)?;
    for secret in [
        "DO_NOT_LOG_ENCRYPTED",
        "DO_NOT_LOG_SIGNATURE",
        "Bearer fixture",
    ] {
        assert!(
            !telemetry.contains(secret),
            "secret payload in event log: {secret}"
        );
    }
    ui.app.exit()
}

#[test]
fn auto_compact_after_tools_preserves_queued_input_and_hides_summary() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask inspect the project\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.delta(tool_delta("printf 'RESULT_%s' READY"))?;
    ui.server
        .event(json!({"choices":[],"usage":{"prompt_tokens":200001}}))?;
    ui.server.finish("tool_calls")?;

    let summary = ui.server.request()?;
    assert!(summary.get("tools").is_none());
    let messages = summary["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["role"] == "tool"
        && m["tool_call_id"] == "call_fixture"
        && m["content"].to_string().contains("RESULT_READY")));
    ui.server.headers()?;
    ui.server.content("PRIVATE_AUTO_SUMMARY")?;
    ui.app.write("/ask FOLLOW_UP_AUTO\r")?;
    ui.wait(|s| {
        s.contents().contains("FOLLOW_UP_AUTO") && s.contents().contains("Compacting agent context")
    })?;
    ui.server.finish("stop")?;

    let next = ui.server.request()?;
    assert!(next.get("tools").is_some());
    let messages = next["messages"].to_string();
    assert_eq!(messages.matches("PRIVATE_AUTO_SUMMARY").count(), 1);
    assert_eq!(messages.matches("FOLLOW_UP_AUTO").count(), 1);
    assert!(messages.contains("<working_dir>"));
    assert!(!messages.contains("call_fixture"));
    ui.server.headers()?;
    ui.server.content("CONTINUED_AUTO")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("CONTINUED_AUTO") && spinner(s).is_none())?;
    assert!(!ui.history().contains("PRIVATE_AUTO_SUMMARY"));
    assert_eq!(ui.history().matches("RESULT_READY").count(), 1);
    ui.app.exit()
}

#[test]
fn compact_sse_keeps_summary_private_and_commits_context_only_on_success() -> io::Result<()> {
    for outcome in ["finish", "cancel", "provider"] {
        let mut ui = Ui::start()?;
        ui.app.write("/ask context seed\r")?;
        ui.server.request()?;
        ui.server.headers()?;
        ui.server.content("OLD_CONTEXT")?;
        ui.server.finish("stop")?;
        ui.wait(|screen| {
            !screen.hide_cursor()
                && screen.contents().contains("OLD_CONTEXT")
                && spinner(screen).is_none()
        })?;
        ui.app.write("/compact\r")?;
        let compact = ui.server.request()?;
        assert!(compact.get("tools").is_none());
        ui.server.headers()?;
        ui.server.content("PRIVATE_SUMMARY")?;
        ui.app.write("COMPACT_DRAFT")?;
        let held = ui.wait(|screen| {
            screen.contents().contains("COMPACT_DRAFT") && spinner(screen).is_some()
        })?;
        assert!(!held.screen().contents().contains("PRIVATE_SUMMARY"));
        let completion = match outcome {
            "finish" => {
                ui.server.finish("stop")?;
                "Agent context compacted"
            }
            "cancel" => {
                ui.app.write("\x03")?;
                ui.server.action(Action::ExpectClosed)?;
                "agent: interrupted by user"
            }
            "provider" => {
                ui.server
                    .event(json!({"error":{"code":503,"message":"compact fixture failure"}}))?;
                ui.server.action(Action::ExpectClosed)?;
                "agent: compact fixture failure"
            }
            _ => unreachable!(),
        };
        // The spinner-only row also disappears during "Cancelling", when
        // Enter is still handled as draft input. Wait for the actual result.
        ui.wait(|screen| {
            let text = screen.contents();
            !screen.hide_cursor()
                && text.contains(completion)
                && text.contains("COMPACT_DRAFT")
                && spinner(screen).is_none()
        })?;
        assert!(
            !ui.history().contains("PRIVATE_SUMMARY"),
            "service summary leaked into presentation"
        );
        ui.app.write("\x03/ask after compact\r")?;
        let next = ui.server.request()?;
        let messages = next["messages"].to_string();
        assert_eq!(
            messages.contains("OLD_CONTEXT"),
            outcome != "finish",
            "{outcome}: {messages}"
        );
        assert_eq!(
            messages.contains("PRIVATE_SUMMARY"),
            outcome == "finish",
            "{outcome}: {messages}"
        );
        ui.server.headers()?;
        ui.server.content("COMPACT_CONTINUATION")?;
        ui.server.finish("stop")?;
        ui.wait(|screen| {
            screen.contents().contains("COMPACT_CONTINUATION") && spinner(screen).is_none()
        })?;
        ui.app.exit()?;
    }
    Ok(())
}

#[test]
fn streaming_paste_clear_and_multiline_history_keep_draft_until_explicit_enter() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask\rExplain FIRST\r\rSECOND\r/end\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("**BEFORE_CLEAR**")?;
    ui.wait(|screen| screen.contents().contains("BEFORE_CLEAR"))?;
    let marker = ui.app.home.join("draft-executed");
    let draft = format!("printf done > '{}'", marker.display());
    ui.app.write(&format!("\x1b[200~{draft}\n\x1b[201~"))?;
    ui.wait(|screen| screen.contents().contains("draft-executed"))?;
    assert!(!marker.exists());
    ui.app.write("\x0c")?;
    ui.wait(|screen| {
        !screen.contents().contains("Explain FIRST")
            && screen.contents().contains("draft-executed")
            && spinner(screen).is_some()
    })?;
    ui.server.content("\n\n**AFTER_CLEAR**")?;
    ui.wait(|screen| {
        screen.contents().contains("AFTER_CLEAR") && !screen.contents().contains("BEFORE_CLEAR")
    })?;
    ui.server.finish("stop")?;
    ui.wait(|screen| screen.contents().contains("draft-executed") && spinner(screen).is_none())?;
    assert!(!marker.exists(), "completion submitted the pasted draft");
    ui.app.write("\r")?;
    ui.wait(|screen| {
        marker.exists()
            && screen
                .rows(0, screen.size().1)
                .nth(screen.cursor_position().0 as usize)
                .is_some_and(|row| row.trim_end().ends_with('>'))
    })?;
    assert_eq!(fs::read_to_string(marker)?, "done");
    let history = history_entries(&ui.app.home)?;
    let prompts = history
        .iter()
        .filter(|entry| entry["kind"] == "agent")
        .collect::<Vec<_>>();
    assert_eq!(
        prompts,
        vec![&json!({"text":"Explain FIRST\n\nSECOND", "kind":"agent", "mode":"multi_line_ask"})]
    );
    // First Up is the shell command, second Up restores the multiline prompt.
    ui.app.write("\x1b[A\x1b[A")?;
    ui.wait(|screen| {
        screen
            .rows(0, screen.size().1)
            .filter(|line| !line.is_empty())
            .last()
            .is_some_and(|row| row.trim() == "· SECOND")
    })?;
    ui.app.write("\x1b[B\x1b[B")?;
    ui.wait(|screen| {
        let (row, _) = screen.cursor_position();
        screen
            .rows(0, screen.size().1)
            .nth(row as usize)
            .is_some_and(|line| line.trim_end().ends_with('>'))
    })?;
    ui.app.write("/ask after clear\r")?;
    let continuation = ui.server.request()?;
    assert!(
        continuation["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["content"] == "**BEFORE_CLEAR**\n\n**AFTER_CLEAR**"),
        "clear lost the source in trajectory: {continuation}"
    );
    ui.server.headers()?;
    ui.server.content("CLEAR_CONTINUATION")?;
    ui.server.finish("stop")?;
    ui.wait(|screen| {
        spinner(screen).is_none() && screen.contents().contains("CLEAR_CONTINUATION")
    })?;
    ui.app.exit()
}

#[test]
fn failed_stream_telemetry_retains_finish_usage_and_semantic_timing() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask telemetry fixture\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("TELEMETRY_PREFIX")?;
    ui.wait(|screen| screen.contents().contains("TELEMETRY_PREFIX"))?;
    ui.server.event(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":9}}))?;
    ui.server
        .event(json!({"error":{"code":503,"message":"telemetry fixture failure"}}))?;
    ui.server.action(Action::ExpectClosed)?;
    ui.wait(|screen| {
        spinner(screen).is_none() && screen.contents().contains("telemetry fixture failure")
    })?;
    let events = log_events(&ui.app.home)?;
    let failures = events
        .iter()
        .filter(|event| event["event"] == "llm_stream_failed")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    let fields = &failures[0]["fields"];
    assert_eq!(fields["finish_reason"], "stop");
    assert_eq!(fields["usage_known"], true);
    assert_eq!(fields["semantic_started"], true);
    assert_eq!(fields["retryable"], false);
    assert_eq!(fields["format"], "sse");
    assert_eq!(fields["purpose"], "chat");
    assert!(fields["bytes"].as_u64().unwrap() > 0);
    assert!(fields["chunks"].as_u64().unwrap() > 0);
    assert!(fields["last_network_ms"].as_u64() >= fields["last_semantic_ms"].as_u64());
    assert!(fields["ttft_ms"].is_number());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["event"] == "llm_first_semantic_delta")
            .count(),
        1
    );
    assert!(
        !events
            .iter()
            .any(|event| event["event"] == "llm_stream_finished"
                || event["event"] == "llm_request_retry")
    );
    ui.app.exit()
}

#[test]
fn pasting_zai_key_preserves_the_active_conversation() -> io::Result<()> {
    let mut ui = Ui::start()?;
    ui.app.write("/ask before key change\r")?;
    ui.server.request()?;
    ui.server.headers()?;
    ui.server.content("BEFORE_KEY_CHANGE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("BEFORE_KEY_CHANGE") && spinner(s).is_none())?;

    let key = format!("{}.{}", "abcdef0123456789".repeat(2), "K9aB".repeat(16));
    ui.app.write("/config\r")?;
    ui.wait(|s| s.contents().contains("Web search providers — None"))?;
    ui.xterm_checkpoint("main");
    ui.app.write("\x1b[B\r")?;
    ui.wait(|s| s.contents().contains("3. Z.ai — Not configured"))?;
    ui.app.write("\x1b[B\x1b[B\r")?;
    ui.wait(|s| s.contents().contains("Z.ai API key:"))?;
    cache_key_catalog(
        &ui.app.home,
        "zai",
        &key,
        &["glm-from-catalog", "glm-5.3-flash"],
    )?;
    ui.app.write(&format!("\x1b[200~{key}\r\n\x1b[201~\r"))?;
    ui.wait(|s| {
        s.contents().contains("> glm-from-catalog") && s.contents().contains("glm-5.3-flash")
    })?;
    ui.xterm_checkpoint("zai-models");
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Config cancelled"))?;
    let config: Value =
        serde_json::from_slice(&fs::read(ui.app.home.join(".theseus/config.jsonc"))?)?;
    assert_eq!(
        config["llm_request_settings"]["zai"]["header"]["Authorization"],
        format!("Bearer {key}")
    );
    assert!(!String::from_utf8_lossy(&ui.app.transcript()).contains("abcdef01"));
    assert!(
        !log_events(&ui.app.home)?
            .iter()
            .any(|event| event.to_string().contains("abcdef01"))
    );

    ui.app.write("/config\r\r")?;
    ui.wait(|s| s.contents().contains("> test/model (current)"))?;
    ui.xterm_checkpoint("custom-models");
    ui.app.write("\r\r")?;
    ui.wait(|s| s.contents().contains("Custom activated · test/model"))?;
    ui.app.write("/ask after key change\r")?;
    let request = ui.server.request()?;
    assert!(!request.to_string().contains(&key));
    assert!(
        request["messages"]
            .to_string()
            .contains("BEFORE_KEY_CHANGE")
    );
    ui.server.headers()?;
    ui.server.content("AFTER_KEY_CHANGE")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("AFTER_KEY_CHANGE") && spinner(s).is_none())?;
    ui.export_xterm("model-providers")?;
    ui.app.exit()
}

#[test]
fn minimax_setup_masks_the_key_and_activates_only_after_model_confirmation() -> io::Result<()> {
    use aws_lc_rs::digest;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let mut ui = Ui::start()?;
    let path = ui.app.home.join(".theseus/config.jsonc");
    let read = || -> io::Result<Value> {
        Ok(serde_json::from_slice::<Value>(&fs::read(&path)?)?["llm_request_settings"].clone())
    };
    let original = read()?;
    assert!(original.get("minimax").is_none());
    // Seed the current SQLite cache directly. MiniMax has no legacy JSON cache.
    let key = "sk-cp-hidden-fixture";
    let hash = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, key.as_bytes()));
    let db = rusqlite::Connection::open(ui.app.home.join(".theseus/persist/persist.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO model_cache(provider,key_hash,fetched_at_unix,models)
                VALUES ('minimax',?1,unixepoch(),?2)",
        [hash, json!([{"id":"MiniMax-M4"}]).to_string()],
    )
    .map_err(io::Error::other)?;
    drop(db);
    let open = "/config\r\x1b[B\r\x1b[B\x1b[B\x1b[B\x1b[B\x1b[B\r";
    ui.app.write(open)?;
    ui.wait(|s| s.contents().contains("MiniMax M Plan API key:"))?;
    ui.app.write(&format!("\x1b[200~Bearer {key}\x1b[201~"))?;
    ui.wait(|s| s.contents().contains("MiniMax M Plan API key: ****"))?;
    ui.xterm_checkpoint("masked");
    ui.app.write("\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("Select model (MiniMax M Plan, cache)")
            && s.contents().contains("MiniMax-M4")
    })?;
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("Does this model support images?"))?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Config cancelled"))?;
    let pending = read()?;
    assert_eq!(pending["provider"], original["provider"]);
    assert_eq!(pending["minimax"]["body"]["model"], "");
    assert_eq!(
        pending["minimax"]["header"]["Authorization"],
        format!("Bearer {key}")
    );
    ui.app.write(open)?;
    ui.wait(|s| s.contents().contains("Use saved API key"))?;
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("MiniMax-M4"))?;
    ui.app.write("\r\x1b[A\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("MiniMax M Plan activated · MiniMax-M4")
    })?;
    let saved = read()?;
    assert_eq!(saved["provider"], "minimax");
    assert_eq!(saved["minimax"]["image_input"], true);
    assert_eq!(saved["minimax"]["body"]["model"], "MiniMax-M4");
    assert_eq!(saved["custom"], original["custom"]);
    ui.app.write("/status\r")?;
    ui.wait(|s| {
        s.contents().contains("MiniMax M Plan")
            && s.contents().contains("context tokens")
            && !s.hide_cursor()
    })?;
    assert!(!String::from_utf8_lossy(&ui.app.transcript()).contains(key));
    assert!(
        !log_events(&ui.app.home)?
            .iter()
            .any(|event| event.to_string().contains(key))
    );
    ui.export_xterm("minimax")?;
    ui.app.exit()
}

#[test]
fn fireworks_key_and_model_selection_preserve_other_providers() -> io::Result<()> {
    let mut ui = Ui::start()?;
    let path = ui.app.home.join(".theseus/config.jsonc");
    let read = || -> io::Result<Value> {
        Ok(serde_json::from_slice::<Value>(&fs::read(&path)?)?["llm_request_settings"].clone())
    };
    let original = read()?;
    cache_key_catalog(
        &ui.app.home,
        "fireworks",
        "fw_fixture_hidden",
        &[
            "accounts/fireworks/models/glm-5p3-flash",
            "accounts/fireworks/models/kimi-k3p2-flash",
            "accounts/fireworks/models/new-model",
        ],
    )?;
    assert!(original.get("fireworks").is_none());
    let open = "/config\r\x1b[B\r\x1b[B\x1b[B\x1b[B\r";
    ui.app.write(open)?;
    ui.wait(|s| s.contents().contains("Fireworks AI API key:"))?;
    ui.app.write("\x1b[200~Bearer fw_fixture_hidden\x1b[201~")?;
    ui.wait(|s| s.contents().contains("Fireworks AI API key: ****"))?;
    ui.xterm_checkpoint("masked");
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("new-model") && s.contents().contains("kimi-k3p2-flash"))?;
    ui.xterm_checkpoint("models");
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Config cancelled"))?;
    let mut saved = read()?;
    assert_eq!(saved["fireworks"]["body"]["model"], "");
    assert_eq!(
        saved["fireworks"]["header"]["Authorization"],
        "Bearer fw_fixture_hidden"
    );
    assert_eq!(saved["provider"], "custom");
    ui.app.write(open)?;
    ui.wait(|s| s.contents().contains("Use saved API key"))?;
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("Select model (Fireworks AI, cache)"))?;
    ui.app.write("kimi-k3p2\r\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("Fireworks AI activated · accounts/fireworks/models/kimi-k3p2-flash")
    })?;
    ui.app.write("/status\r")?;
    ui.wait(|s| {
        s.contents().contains("provider")
            && s.contents().contains("context tokens")
            && !s.hide_cursor()
    })?;
    ui.xterm_checkpoint("status");
    assert_eq!(read()?["provider"], "fireworks");
    ui.app.write("/config\r\r")?;
    ui.wait(|s| s.contents().contains("kimi-k3p2-flash (current)"))?;
    ui.app.write("glm-5p3-flash\r\r")?;
    ui.wait(|s| {
        s.contents()
            .contains("Fireworks AI activated · accounts/fireworks/models/glm-5p3-flash")
    })?;
    ui.app.write("/config\r\x1b[B\r\x1b[F\r")?;
    ui.wait(|s| s.contents().contains("Use saved endpoint"))?;
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("test/model (saved)"))?;
    ui.app.write("\r\r")?;
    ui.wait(|s| s.contents().contains("Custom activated · test/model"))?;
    saved["fireworks"]["body"]["model"] = "accounts/fireworks/models/glm-5p3-flash".into();
    let mut restored = read()?;
    assert_eq!(
        restored
            .as_object_mut()
            .unwrap()
            .remove("fireworks")
            .unwrap(),
        saved["fireworks"]
    );
    assert_eq!(original, restored);
    assert!(!String::from_utf8_lossy(&ui.app.transcript()).contains("fw_fixture_hidden"));
    assert!(
        !log_events(&ui.app.home)?
            .iter()
            .any(|e| e.to_string().contains("fw_fixture_hidden"))
    );
    ui.export_xterm("fireworks")?;
    ui.app.exit()
}

#[test]
fn custom_setup_is_atomic_and_allows_local_models_without_a_key() -> io::Result<()> {
    let (home, server) = SseServer::start()?;
    let path = home.join(".theseus/config.jsonc");
    let legacy: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let endpoint = legacy["llm_request_settings"]["base_url"].as_str().unwrap();
    fs::remove_file(&path)?;
    let mut ui = Ui::start_in(home, server, Path::new(env!("CARGO_MANIFEST_DIR")))?;
    let original = fs::read(&path)?;
    // End must select Custom even when new providers are added.
    let open = "/config\r\x1b[B\r\x1b[F\r";
    ui.app.write(open)?;
    ui.wait(|s| s.contents().contains("Custom Chat Completions URL"))?;
    ui.app.write("file:///invalid\r")?;
    ui.wait(|s| s.contents().contains("Invalid Custom URL"))?;
    ui.app.write(&format!("{endpoint}\r"))?;
    ui.wait(|s| s.contents().contains("Custom Bearer token"))?;
    ui.app.write("hidden-custom-key")?;
    ui.wait(|s| s.contents().contains("****"))?;
    ui.xterm_checkpoint("masked");
    ui.app.write("\r")?;
    ui.wait(|s| s.contents().contains("Select model (Custom)"))?;
    ui.app.write("cancelled/model\r")?;
    ui.wait(|s| s.contents().contains("Does this model support images?"))?;
    ui.app.write("\x03")?;
    ui.wait(|s| s.contents().contains("Config cancelled"))?;
    assert_eq!(fs::read(&path)?, original);
    ui.app.write(&format!("{open}{endpoint}\r\r"))?;
    ui.wait(|s| s.contents().contains("Select model (Custom)"))?;
    ui.app.write("local/model\r")?;
    ui.wait(|s| s.contents().contains("> 2. No — Text only"))?;
    ui.xterm_checkpoint("images");
    assert_eq!(fs::read(&path)?, original);
    ui.app.write("\x1b[A\r")?;
    ui.wait(|s| s.contents().contains("Custom activated · local/model") && !s.hide_cursor())?;
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let settings = &saved["llm_request_settings"];
    assert_eq!(settings["provider"], "custom");
    assert_eq!(settings["custom"]["base_url"], endpoint);
    assert_eq!(settings["custom"]["image_input"], true);
    assert_eq!(settings["custom"]["header"], json!({}));
    assert_eq!(
        settings["custom"]["body"]["stream_options"],
        json!({"include_usage": null})
    );
    assert_eq!(
        settings["openrouter"],
        serde_json::from_slice::<Value>(&original)?["llm_request_settings"]["openrouter"]
    );
    ui.app.write("/ask local question\r")?;
    let request = ui.server.request()?;
    assert_eq!(request["model"], "local/model");
    assert!(request.get("stream_options").is_none());
    assert!(request.get("image_input").is_none());
    assert!(request["tools"].to_string().contains("local image"));
    assert!(request.get("include_reasoning").is_none());
    ui.server.headers()?;
    ui.server.content("CUSTOM_LOCAL_OK")?;
    ui.server.finish("stop")?;
    ui.wait(|s| s.contents().contains("CUSTOM_LOCAL_OK") && spinner(s).is_none())?;
    assert!(!String::from_utf8_lossy(&ui.app.transcript()).contains("hidden-custom-key"));
    assert!(
        !log_events(&ui.app.home)?
            .iter()
            .any(|ev| ev.to_string().contains("hidden-custom-key"))
    );
    ui.export_xterm("custom-provider")?;
    ui.app.exit()
}
