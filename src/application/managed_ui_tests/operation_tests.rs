use super::*;

#[test]
fn caught_worker_panic_finishes_block_without_independent_terminal_output() {
    let mut ui = UiPty::start();
    ui.command("append", "**PANIC_PREFIX**");
    ui.wait(|screen| screen.contents().contains("PANIC_PREFIX"));
    ui.command("panic", "");
    ui.wait(|screen| {
        screen.contents().contains("agent worker panicked")
            && !screen.contents().contains("Fixture waiting")
    });
    let history = ui.history().join("\n");
    assert_eq!(history.matches("PANIC_PREFIX").count(), 1, "{history}");
    assert!(
        !history.contains("thread 'theseus-agent' panicked"),
        "{history}"
    );
    ui.write("printf RECOVERED\r");
    ui.wait(|screen| {
        screen
            .rows(0, screen.size().1)
            .any(|row| row.trim() == "RECOVERED")
    });
}

#[test]
fn failure_controls_leave_partial_answer_and_draft_on_the_primary_screen() {
    let mut ui = UiPty::start();
    ui.command("append", "**SAFE_PREFIX**");
    ui.wait(|screen| screen.contents().contains("SAFE_PREFIX"));
    ui.write("SAFE_DRAFT");
    ui.wait(|screen| screen.contents().contains("SAFE_DRAFT"));
    ui.command(
        "fail",
        "\x1b[?1049h\x1b[2J\x1b[31mREMOTE_FAILURE\x1b[0m\x07",
    );
    ui.wait(|screen| {
        screen.contents().contains("REMOTE_FAILURE")
            && !screen.contents().contains("Fixture waiting")
    });
    let parser = ui.parser.lock().unwrap();
    assert!(!parser.screen().alternate_screen());
    assert!(parser.screen().contents().contains("SAFE_PREFIX"));
    assert!(parser.screen().contents().contains("SAFE_DRAFT"));
    drop(parser);
    ui.write("_EDITED");
    ui.wait(|screen| screen.contents().contains("SAFE_DRAFT_EDITED"));
}

#[cfg(unix)]
#[test]
fn exiting_after_worker_failure_restores_cooked_terminal() {
    let mut ui = UiPty::start();
    let fd = ui.master.as_raw_fd().unwrap();
    let flags = || {
        let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
        assert_eq!(unsafe { libc::tcgetattr(fd, attributes.as_mut_ptr()) }, 0);
        unsafe { attributes.assume_init().c_lflag }
    };
    assert_eq!(flags() & libc::ICANON, 0);
    ui.command("append", "before failure");
    ui.wait(|screen| screen.contents().contains("before failure"));
    ui.command("fail", "");
    ui.wait(|screen| {
        screen.contents().contains("injected failure")
            && !screen.contents().contains("Fixture waiting")
    });
    ui.write("/exit\r");
    let deadline = Instant::now() + TIMEOUT;
    while ui.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "application failed to exit");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        flags() & (libc::ICANON | libc::ECHO | libc::ISIG),
        libc::ICANON | libc::ECHO | libc::ISIG
    );
}

#[test]
fn reset_after_cancellation_starts_with_an_empty_followup_queue() {
    let mut ui = UiPty::start();
    // The scripted executor leaves follow-ups unread until we cancel it.
    ui.write("/ask OLD_ONE\r/ask OLD_TWO\r");
    ui.wait(|s| s.contents().contains("Queued: 2"));
    ui.write("\x03");
    ui.wait(|s| s.contents().contains("interrupted") && !s.contents().contains("Queued:"));
    ui.write("/reset\r");
    ui.wait(|s| s.contents().contains("Agent context has been reset"));

    ui.write("/ask NEW_QUESTION\r");
    ui.wait(|s| s.contents().contains("Fixture waiting") && !s.contents().contains("Queued:"));
    ui.write("/ask NEW_FOLLOWUP\r");
    ui.wait(|s| s.contents().contains("Queued: 1"));
    ui.command("finish", "");
}

#[test]
fn reset_acknowledges_new_status_and_does_not_auto_submit_the_following_draft() {
    fn message_count(screen: &vt100::Screen) -> Option<usize> {
        screen
            .rows(0, screen.size().1)
            .filter_map(|row| {
                let fields = row.split('│').map(str::trim).collect::<Vec<_>>();
                (fields.get(1) == Some(&"messages"))
                    .then(|| fields.get(2)?.parse().ok())
                    .flatten()
            })
            .last()
    }
    let mut ui = UiPty::start();
    ui.command("finish", "");
    ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
    ui.resize(26, 90);
    seed_trajectory(&ui, "RESUMED_QUESTION", "prior answer");
    ui.write("/resume\r");
    ui.wait(|screen| screen.contents().contains("RESUMED_QUESTION"));
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("Resumed session from"));
    ui.write("/status\r");
    ui.wait(|screen| message_count(screen) == Some(3));
    fs::write(ui.directory.join("hold-configuration"), b"hold").unwrap();
    ui.write("/reset\r/status\r");
    ui.wait(|screen| {
        let row = screen.cursor_position().0 as usize;
        screen.contents().contains("Applying configuration")
            && screen
                .rows(0, screen.size().1)
                .nth(row)
                .is_some_and(|line| line.ends_with("/status"))
    });
    assert!(
        !ui.parser
            .lock()
            .unwrap()
            .screen()
            .contents()
            .contains("Agent context has been reset")
    );
    // This local commit is already persisted; cancellation cannot leave the
    // running Agent using a different configuration from the saved file.
    ui.write("\x03");
    ui.wait(|screen| screen.contents().contains("Cancelling"));
    fs::write(ui.directory.join("release-configuration"), b"ok").unwrap();
    ui.wait(|screen| {
        screen.contents().contains("Agent context has been reset")
            && !screen.contents().contains("Cancelling")
    });
    assert_ne!(
        message_count(ui.parser.lock().unwrap().screen()),
        Some(1),
        "draft was submitted automatically"
    );
    ui.write("\r");
    ui.wait(|screen| message_count(screen) == Some(1));
    let history = ui.history().join("\n");
    assert_eq!(history.matches("Agent context has been reset").count(), 1);
}

fn cache_openrouter_models(ui: &UiPty) {
    let cache = ui.directory.join(".theseus/persist/openrouter_models.json");
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let catalog = json!({
        "fetched_at_unix": now.as_secs(),
        "models": [
            {"id":"openrouter/free","name":"First","context_length":8000},
            {"id":"fixture/model-b","name":"Second","context_length":16000},
        ]
    });
    fs::write(cache, catalog.to_string()).unwrap();
}

fn open_providers(ui: &mut UiPty) {
    ui.write("/config\r");
    ui.wait(|screen| {
        let menu = screen.contents();
        menu.contains("1. Select model")
            && menu.contains("2. Model providers")
            && menu.contains("3. Web search providers")
            && menu.contains("Esc/Ctrl+C")
    });
    ui.write("\x1b[B\r");
    ui.wait(|screen| {
        let menu = screen.contents();
        menu.contains("1. OpenRouter") && menu.contains("2. ChatGPT") && menu.contains("3. Z.ai")
    });
}

#[test]
fn model_catalog_loading_keeps_ui_live_and_preserves_draft_on_cancel_or_selection() {
    for cancel in [true, false] {
        let mut ui = UiPty::start();
        ui.command("finish", "");
        ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
        fs::write(ui.directory.join("hold-model-catalog"), b"hold").unwrap();
        cache_openrouter_models(&ui);
        ui.write("/config\r\r");
        ui.wait(|screen| screen.contents().contains("OpenRouter API key:"));
        ui.write("fixture-key\r");
        ui.wait(|screen| screen.contents().contains("Loading models"));
        let started = Instant::now();
        ui.resize(22, 90);
        ui.write("MODEL_DRAFT");
        ui.wait(|screen| {
            screen.contents().contains("MODEL_DRAFT")
                && screen.contents().contains("Loading models")
        });
        assert_responsive(started, "draft and resize during catalog loading");
        if cancel {
            let started = Instant::now();
            ui.write("\x03");
            ui.wait(|screen| {
                screen.contents().contains("MODEL_DRAFT")
                    && !screen.contents().contains("Loading models")
            });
            assert_responsive(started, "model catalog cancellation");
            assert!(
                !ui.parser
                    .lock()
                    .unwrap()
                    .screen()
                    .contents()
                    .contains("Select model")
            );
        } else {
            fs::write(ui.directory.join("release-model-catalog"), b"ok").unwrap();
            ui.wait(|screen| {
                screen.contents().contains("Select model")
                    && screen.contents().contains("fixture/model-b")
            });
            ui.write("\x1b[B\r\r");
            ui.wait(|screen| {
                screen.contents().contains("Config saved")
                    && screen.contents().contains("MODEL_DRAFT")
            });
            let init =
                AgentConfig::load_or_create_at(ui.directory.join(".theseus/config.jsonc")).unwrap();
            assert_eq!(
                init.config
                    .llm_request_settings
                    .openrouter
                    .as_ref()
                    .unwrap()
                    .body["model"],
                "fixture/model-b"
            );
        }
        ui.write("_EDITED");
        ui.wait(|screen| screen.contents().contains("MODEL_DRAFT_EDITED"));
    }
}

#[test]
fn disconnected_output_closes_blocks_cancels_producer_and_waits_for_cleanup() {
    for fault in ["late-completion", "drop-completion"] {
        let mut ui = UiPty::start_with_fault(Some(fault));
        ui.wait(|screen| screen.contents().contains("CHANNEL_PREFIX"));
        ui.command("disconnect", "");
        ui.wait(|screen| screen.contents().contains("channel closed before Finished"));
        ui.write("CHANNEL_DRAFT");
        ui.wait(|screen| {
            screen.contents().contains("CHANNEL_DRAFT") && screen.contents().contains("Cancelling")
        });
        let deadline = Instant::now() + TIMEOUT;
        while !ui.directory.join("fault-cancelled").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        // Cleanup acknowledgement is deliberately held until the UI has drawn
        // the error and kept accepting edits. It must not declare success early.
        ui.command("acknowledge", "");
        ui.wait(|screen| {
            screen.contents().contains("CHANNEL_DRAFT") && !screen.contents().contains("Cancelling")
        });
        ui.write(&("\x7f".repeat("CHANNEL_DRAFT".len()) + "printf CHANNEL_RECOVERED\r"));
        ui.wait(|screen| {
            screen
                .rows(0, screen.size().1)
                .any(|row| row.trim() == "CHANNEL_RECOVERED")
        });
        let history = ui.history().join("\n");
        assert_eq!(history.matches("CHANNEL_PREFIX").count(), 1);
        assert!(!history.contains("must not turn protocol failure into success"));
        let logs = json!(logged_events(&ui)).to_string();
        assert_eq!(logs.matches("backend_output_disconnected").count(), 1);
    }
}

#[test]
fn late_block_event_is_rejected_and_logged_without_its_payload() {
    let mut ui = UiPty::start();
    ui.command("append", "ACCEPTED_PREFIX");
    ui.wait(|screen| screen.contents().contains("ACCEPTED_PREFIX"));
    ui.command("late", "DO_NOT_LOG_OR_RENDER_PAYLOAD");
    ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
    let rendered = ui.history().join("\n");
    assert_eq!(rendered.matches("ACCEPTED_PREFIX").count(), 1);
    assert!(!rendered.contains("DO_NOT_LOG_OR_RENDER_PAYLOAD"));
    let events = logged_events(&ui);
    assert!(
        !json!(events)
            .to_string()
            .contains("DO_NOT_LOG_OR_RENDER_PAYLOAD")
    );
    let rejected = events
        .iter()
        .filter(|event| event["event"] == "backend_event_rejected")
        .collect::<Vec<_>>();
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    let fields = &rejected[0]["fields"];
    assert_eq!(fields["kind"], "text_appended");
    assert_eq!(fields["block_id"], 1);
    assert_eq!(fields["active_operation_id"], fields["operation_id"]);
    assert!(fields["sequence"].as_u64().unwrap() > 0);
    ui.write("NEXT_DRAFT");
    ui.wait(|screen| screen.contents().contains("NEXT_DRAFT"));
}

#[test]
fn chatgpt_picker_switches_providers_only_on_model_selection_and_keeps_credentials() {
    use crate::agent::config::Provider;
    let mut ui = UiPty::start();
    ui.command("finish", "");
    ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
    ui.resize(26, 100);
    let path = ui.directory.join(".theseus/config.jsonc");
    let id = uuid::Uuid::new_v4();
    let mut cfg: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    cfg["llm_request_settings"]["openrouter"]["header"]["Authorization"] =
        json!("Bearer saved-key");
    cfg["chatgpt_auth"] = json!({"host":uuid::Uuid::new_v4(),"accounts":[{
        "id":id,"client_id":"issued","subject":"sub","email":"user@example.org",
        "credentials":{"id_token":"fake-id","access_token":"fake-access","refresh_token":"fake-refresh",
        "expires_at":123,"scope":"chatgpt.tokens.use.direct","earliest_refresh_at":0}
    }]});
    let other_id = uuid::Uuid::new_v4();
    let mut other = cfg["chatgpt_auth"]["accounts"][0].clone();
    other["id"] = json!(other_id);
    other["subject"] = json!("other");
    other["email"] = json!("other@example.org");
    cfg["chatgpt_auth"]["accounts"]
        .as_array_mut()
        .unwrap()
        .push(other);
    fs::write(&path, format!("// user comment\n{cfg}")).unwrap();
    let read = || {
        AgentConfig::load_or_create_at(&path)
            .unwrap()
            .config
            .llm_request_settings
    };
    for cancel in [true, false] {
        open_providers(&mut ui);
        ui.wait(|screen| screen.contents().contains("ChatGPT — Configured"));
        ui.write("\x1b[B\r");
        ui.wait(|screen| {
            let menu = screen.contents();
            menu.contains("Continue with ChatGPT")
                && menu.contains("1. user@example.org")
                && menu.contains("Sign out — user@example.org")
        });
        ui.write("\r");
        ui.wait(|screen| screen.contents().contains("fixture-chatgpt"));
        assert_eq!(read().provider, Provider::OpenRouter);
        ui.write("\r");
        ui.wait(|screen| screen.contents().contains("> 1. Yes — Enable image input"));
        assert_eq!(read().provider, Provider::OpenRouter);
        if cancel {
            ui.write("\x03");
            ui.wait(|screen| screen.contents().contains("Config cancelled"));
        } else {
            ui.write("\r");
            ui.wait(|screen| screen.contents().contains("Config saved"));
        }
    }
    assert_eq!(read().provider, Provider::ChatGpt);
    assert_eq!(read().chatgpt.unwrap().account, Some(id));
    assert!(read().chatgpt.unwrap().image_input);
    assert_eq!(read().chatgpt.unwrap().model(), Some("fixture-chatgpt"));
    ui.write("/config\r\r");
    ui.wait(|screen| screen.contents().contains("> fixture-chatgpt (current)"));
    ui.write("\x03");
    ui.wait(|screen| !screen.contents().contains("Select model (ChatGPT"));
    open_providers(&mut ui);
    ui.write("\x1b[B\r");
    ui.wait(|screen| screen.contents().contains("2. other@example.org"));
    ui.write("\x1b[B\r");
    ui.wait(|screen| screen.contents().contains("> fixture-chatgpt"));
    assert_eq!(read().chatgpt.unwrap().account, Some(id));
    ui.write("\r\r");
    ui.wait(|screen| {
        screen
            .contents()
            .matches("ChatGPT activated · fixture-chatgpt")
            .count()
            == 2
    });
    assert_eq!(read().chatgpt.unwrap().account, Some(other_id));
    cache_openrouter_models(&ui);
    open_providers(&mut ui);
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("Use saved API key"));
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("openrouter/free"));
    assert_eq!(read().provider, Provider::ChatGpt);
    ui.write("\r\r");
    ui.wait(|screen| {
        screen
            .contents()
            .contains("OpenRouter activated · openrouter/free")
    });
    assert_eq!(read().provider, Provider::OpenRouter);
    assert_eq!(
        read().openrouter.unwrap().header["Authorization"],
        "Bearer saved-key"
    );
    assert_eq!(read().openrouter.unwrap().body["model"], "openrouter/free");
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("// user comment"));
    assert!(text.contains("fake-refresh"));
    assert!(!ui.history().join("\n").contains("fake-refresh"));
}

#[test]
fn openrouter_settings_allow_key_edit_and_model_preview_before_switching_from_chatgpt() {
    use crate::agent::config::Provider;
    let mut ui = UiPty::start();
    ui.command("finish", "");
    ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
    ui.resize(30, 100);
    cache_openrouter_models(&ui);
    let path = ui.directory.join(".theseus/config.jsonc");
    let id = uuid::Uuid::new_v4();
    use crate::application::config_edit::{ConfigPatch, patch_config_jsonc_file};
    patch_config_jsonc_file(
        &path,
        ConfigPatch::Model {
            source: crate::agent::config::model_catalog::ModelCatalogSource::ChatGpt(id),
            model: "plan-model".into(),
            image_input: false,
        },
    )
    .unwrap();
    ui.write("/reset\r");
    ui.wait(|screen| screen.contents().contains("Agent context has been reset"));
    let read = || {
        AgentConfig::load_or_create_at(&path)
            .unwrap()
            .config
            .llm_request_settings
    };
    open_providers(&mut ui);
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("OpenRouter API key:"));
    ui.write("fixture-key\r");
    ui.wait(|screen| screen.contents().contains("fixture/model-b"));
    assert_eq!(
        read().openrouter.unwrap().header["Authorization"],
        "Bearer fixture-key"
    );
    assert_eq!(read().provider, Provider::ChatGpt);
    assert!(!ui.history().join("\n").contains("fixture-key"));
    ui.write("\x03");
    ui.wait(|screen| screen.contents().contains("Config cancelled"));
    assert_eq!(read().provider, Provider::ChatGpt);
    assert_eq!(read().openrouter.unwrap().body["model"], "");

    open_providers(&mut ui);
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("Use saved API key"));
    ui.write("\x1b[B\r");
    ui.wait(|screen| screen.contents().contains("OpenRouter API key:"));
    ui.write("Bearer replacement-key\r");
    ui.wait(|screen| screen.contents().contains("fixture/model-b"));
    assert_eq!(
        read().openrouter.unwrap().header["Authorization"],
        "Bearer replacement-key"
    );
    assert_eq!(read().provider, Provider::ChatGpt);
    ui.write("\x1b[B\r\r");
    ui.wait(|screen| {
        screen
            .contents()
            .contains("OpenRouter activated · fixture/model-b")
    });
    let settings = read();
    assert_eq!(settings.provider, Provider::OpenRouter);
    assert_eq!(
        settings.openrouter.unwrap().body["model"],
        "fixture/model-b"
    );
    assert_eq!(settings.chatgpt.as_ref().unwrap().account, Some(id));
    assert_eq!(settings.chatgpt.unwrap().model(), Some("plan-model"));
}

#[test]
fn chatgpt_remote_login_masks_paste_retries_and_cancels_without_history() {
    let mut ui = UiPty::start();
    ui.command("finish", "");
    ui.wait(|screen| !screen.contents().contains("Fixture waiting"));
    ui.resize(28, 90);
    ui.write("/config\r\x1b[B\r\x1b[B\r\r");
    ui.wait(|screen| screen.contents().contains("Sign in on another device"));
    ui.write("\x1b[B\r");
    ui.wait(|screen| {
        let text = screen.contents();
        text.contains("https://auth.openai.com/api/accounts/authorize?")
            && text.contains("QR needs")
            && text.contains("Redirect URL (hidden)")
    });
    ui.resize(74, 140);
    ui.wait(|screen| {
        let text = screen.contents();
        text.contains("Tab for link") && text.contains('█') && !text.contains("auth.openai.com")
    });
    ui.write("\t");
    ui.wait(|screen| screen.contents().contains("Tab for QR"));
    ui.write("\x1b[200~http://127.0.0.1:1/auth/callback?code=SECRET_CALLBACK\r\n\x1b[201~");
    ui.wait(|screen| screen.contents().contains("********"));
    assert!(!ui.history().join("").contains("SECRET_CALLBACK"));
    ui.write("\r");
    ui.wait(|screen| screen.contents().contains("Invalid redirect URL"));
    ui.write("SECRET_TYPED");
    ui.wait(|screen| screen.contents().contains("********"));
    ui.write("\x03");
    ui.wait(|screen| {
        !screen.contents().contains("Redirect URL") && screen.contents().contains("fixture ")
    });
    ui.write("AFTER_CANCEL");
    ui.wait(|screen| screen.contents().contains("AFTER_CANCEL"));
    let history = ui.history().join("");
    let config_dir = ui.directory.join(".theseus");
    let db = rusqlite::Connection::open_with_flags(
        config_dir.join("persist/persist.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let commands: String = db
        .query_row(
            "SELECT COALESCE(group_concat(command), '') FROM history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let logs = json!(logged_events(&ui)).to_string();
    assert!(logs.contains("session_start"));
    for text in [&history, &commands, &logs] {
        assert!(!text.contains("SECRET_"));
        assert!(!text.contains("code_challenge="));
    }
}

#[test]
fn background_controls_keep_active_operation_and_reject_invalid_stop_targets() {
    let mut ui = UiPty::start();
    ui.write("/ps\r");
    ui.wait(|s| s.contents().contains("No running background jobs."));
    for arg in ["-1", "0", "12 13", "all", "4294967296"] {
        ui.write(&format!("/stop {arg}\r"));
    }
    ui.wait(|s| s.contents().matches("Usage: /stop [PID]").count() == 5);
    ui.write("/stop\r");
    ui.wait(|s| {
        s.contents()
            .contains("No matching running background jobs.")
    });
    ui.command("next", "markdown");
    ui.command("append", "STILL_WORKING");
    ui.wait(|s| s.contents().contains("STILL_WORKING"));
    ui.command("finish", "");
}
