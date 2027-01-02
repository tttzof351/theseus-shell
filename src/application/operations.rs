//! Agent operation lifecycle, backend events and completion acknowledgement.
use super::{Application, Interaction, config_ui::ConfigCompletion, plain};
use crate::{
    agent::{AgentConfig, AgentRunContext, worker::Operation},
    common,
    logging::AppLogger,
};
use serde_json::json;
use std::io::{self, IsTerminal};

impl Application {
    pub(super) fn run_agent(&mut self, prompt: &str) -> io::Result<()> {
        common::cancellation::clear_sigint_request();
        let context = AgentRunContext {
            shell: self.shell_path.clone(),
            #[cfg(unix)]
            shell_session: self
                .shell_session
                .as_mut()
                .map(|s| s.tool_shell())
                .transpose()?,
            background: self.background.clone(),
            ui_colors: self.config.shell_settings.appearance.ui,
            shell_prompt: self.prompt.ansi(),
            shell_highlight: self.config.shell_settings.shell_highlight.clone(),
            env_vars: self.shell_env.clone(),
            tmp_dir: Some(self.workspace.tmp_dir()),
            working_dir: self.working_dir.clone(),
            skill_snapshot: self.skill_preview.pending.take(),
            shell_history: self.shell_history(),
            last_shell_command: self.last_shell_command.take(),
            logger: Some(self.logger.clone()),
            ..AgentRunContext::default()
        };
        self.start_operation(Operation::Run {
            prompt: prompt.into(),
            context: Box::new(context),
        })
    }

    pub(super) fn start_operation(&mut self, operation: Operation) -> io::Result<()> {
        if self.active_operation.is_some() {
            return Err(io::Error::other("an operation is already running"));
        }
        if matches!(
            operation,
            Operation::ListSkills { .. }
                | Operation::Resume(..)
                | Operation::Compact
                | Operation::Configure { .. }
        ) {
            self.skill_preview.pending = None;
        }
        let active = self.agent.start(operation)?;
        let settings = &self.config.shell_settings;
        let palette = (active.ran_agent && settings.message_backgrounds && super::colors_enabled())
            .then_some(settings.message_palette);
        self.document.appearance = settings.appearance;
        self.document.start_operation(active.id, palette);
        if active.ran_agent {
            // Multiline /ask already owns a pending log entry.
            self.agent_command_log = self.pending_command_log.take();
        }
        self.active_operation = Some(active);
        Ok(())
    }

    pub(super) fn poll_operation(&mut self) -> io::Result<bool> {
        let Some(active) = &mut self.active_operation else {
            return Ok(false);
        };
        if common::cancellation::take_sigint_request() {
            active.cancellation.cancel();
        }
        let mut changed = match &mut self.interaction {
            Interaction::ChatGptLogin(prompt) => prompt.poll(),
            _ => false,
        };
        let mut output_bytes = 0;
        for _ in 0..64 {
            match active.events.try_recv() {
                Ok(event) => {
                    output_bytes += event.event.payload_bytes();
                    changed |= apply_event(
                        active,
                        &mut self.document,
                        self.plain.as_mut(),
                        &self.logger,
                        event,
                    )?;
                    if output_bytes >= 32 * 1024 && !active.cancellation.is_cancelled() {
                        break;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if let Some(outcome) = active.output_disconnected() {
                        log_output_disconnect(&self.logger, active.id);
                        if let Some(plain) = &mut self.plain {
                            plain.finish(&mut io::stdout(), &mut io::stderr())?;
                        } else {
                            self.document.finish_operation(active.id, outcome);
                        }
                        changed = true;
                    }
                    break;
                }
            }
        }
        if !active.finished {
            return Ok(changed);
        }
        let completion = match active.completion.try_recv() {
            Ok(completion) => completion,
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(changed),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => crate::agent::worker::Completion {
                result: Err(io::Error::other("agent worker stopped")),
                outcome: common::events::Outcome::Failed("agent worker stopped".into()),
                logger: None,
            },
        };
        let mut completion = active.checked_completion(completion);
        let skills = self.pending_skills.take().and_then(|rx| {
            if completion.result.is_ok() && completion.outcome == common::events::Outcome::Completed
            {
                rx.try_recv().ok().filter(|items| !items.is_empty())
            } else {
                None
            }
        });
        let catalog = self.pending_models.take().and_then(|models| {
            if completion.result.is_err()
                || completion.outcome != common::events::Outcome::Completed
            {
                return None;
            }
            match models.try_recv() {
                Ok(catalog) => Some(catalog),
                Err(_) => {
                    let error = "model catalog task finished without a result";
                    completion.result = Err(io::Error::other(error));
                    completion.outcome = common::events::Outcome::Failed(error.into());
                    None
                }
            }
        });
        let ran_agent = active.ran_agent;
        self.active_operation = None;
        if ran_agent && self.terminal.is_some() {
            self.refresh_prompt();
        }
        if matches!(self.interaction, Interaction::ChatGptLogin(_)) {
            self.return_to_command_editor();
        }
        if let Some(logger) = completion.logger {
            self.logger = logger;
        }
        let mut select_model = None;
        if let Some(next) = self.pending_config_confirmation.take()
            && completion.result.is_ok()
        {
            let confirmation = match next {
                ConfigCompletion::Message(message) => message,
                ConfigCompletion::SelectModel(kind) => {
                    select_model = Some(kind);
                    "API key saved. Select a model to finish setup.\n".into()
                }
            };
            if self.plain.is_some() {
                plain::write_diagnostic(&mut io::stdout(), &confirmation)?;
            } else {
                self.append_text(&confirmation);
            }
            completion.result = Ok(confirmation);
        }
        let outcome = completion.outcome.clone();
        let interrupted = outcome == common::events::Outcome::Cancelled;
        let status_code = match completion.result {
            Ok(text) => {
                if interrupted {
                    if self.plain.is_some() {
                        plain::write_diagnostic(&mut io::stderr(), text.trim_end())?;
                    } else {
                        self.append_text(&text);
                    }
                }
                if interrupted { 130 } else { 0 }
            }
            Err(error) => {
                let text = format!("agent: {error}\n");
                if self.plain.is_some() {
                    plain::write_diagnostic(&mut io::stderr(), &text)?;
                } else {
                    self.append_text(&text);
                }
                if interrupted { 130 } else { 1 }
            }
        };
        self.history.finish(Some(status_code));
        self.last_command_status = status_code;
        if self.layout_worker.is_some() && outcome != common::events::Outcome::Completed {
            self.layout_feedback = Some((self.document.version(), outcome));
        }
        if let Some(skills) = skills {
            self.show_skills(skills);
            return Ok(true);
        }
        if let Some(kind) = select_model {
            self.use_saved_key(kind)?;
            return Ok(true);
        }
        if let Some(catalog) = catalog {
            self.show_model_catalog(catalog);
            // /config completes when the picker is submitted or cancelled.
            return Ok(true);
        }
        if ran_agent {
            if let Some(input) = self.agent_command_log.take() {
                self.log_command_finish(&input, None);
            }
        } else {
            self.finish_pending_command_log();
        }
        Ok(true)
    }

    pub(super) fn wait_for_operation(&mut self) -> io::Result<()> {
        if self.terminal.is_none() && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
            self.plain.get_or_insert_with(plain::PlainFrontend::default);
        }
        while self.active_operation.is_some() {
            self.poll_operation()?;
            if self.active_operation.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        self.prepare_document(80)?;
        Ok(())
    }

    pub(super) fn reset_agent(&mut self) -> io::Result<()> {
        let init = AgentConfig::load_or_create_at(self.config_path.clone())?;
        if self.config.history_settings != init.config.history_settings {
            self.history
                .set_limits(init.config.history_settings, self.working_dir.as_deref());
        }
        self.config = init.config;
        self.logger =
            AppLogger::start_in(&self.workspace.logs_dir(), self.config.logging_settings)?;
        self.apply_configuration("Agent context has been reset.\n".into())?;
        if self.terminal.is_some() {
            self.refresh_skill_preview();
            self.refresh_prompt();
        }
        Ok(())
    }

    pub(super) fn compact_agent(&mut self) -> io::Result<()> {
        self.start_operation(Operation::Compact)
    }
}

fn apply_event(
    active: &mut crate::agent::worker::ActiveOperation,
    document: &mut super::output_document::OutputDocument,
    plain: Option<&mut plain::PlainFrontend>,
    logger: &AppLogger,
    event: common::events::BackendEvent,
) -> io::Result<bool> {
    let terminal = matches!(event.event, common::events::OutputEvent::Finished { .. });
    let operation = event.operation;
    let sequence = event.sequence;
    let (kind, block) = event.event.identity();
    let accepted = if operation != active.id {
        false
    } else if let Some(plain) = plain {
        let rejected = plain.rejected_events;
        plain.apply(event, &mut io::stdout(), &mut io::stderr())?;
        plain.rejected_events == rejected
    } else {
        document.apply(event)
    };
    if accepted {
        active.finished |= terminal;
    } else {
        log_rejected_backend_event(logger, active.id, operation, sequence, kind, block);
    }

    Ok(accepted)
}

/// The shell owns input and physical output until the terminal lease ends.
/// Keep draining the bounded event channel without drawing over the shell.
pub(super) fn during_shell<T>(
    active: &mut crate::agent::worker::ActiveOperation,
    document: &mut super::output_document::OutputDocument,
    logger: &AppLogger,
    run: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    use std::{
        sync::mpsc::{RecvTimeoutError, TryRecvError, channel},
        time::Duration,
    };
    std::thread::scope(|scope| {
        // Disconnection also releases the reader if the command unwinds.
        let (lease, released) = channel::<()>();
        let drain = scope.spawn(move || -> io::Result<()> {
            while !active.finished && released.try_recv() == Err(TryRecvError::Empty) {
                match active.events.recv_timeout(Duration::from_millis(10)) {
                    Ok(event) => {
                        apply_event(active, document, None, logger, event)?;
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            Ok(())
        });
        let output = run();
        drop(lease);
        drain.join().expect("agent event reader panicked")?;
        output
    })
}

pub(super) fn log_rejected_backend_event(
    logger: &AppLogger,
    active: common::events::OperationId,
    operation: common::events::OperationId,
    sequence: u64,
    kind: &str,
    block: Option<common::events::BlockId>,
) {
    let _ = logger.event(
        "warn",
        "backend_event_rejected",
        json!({
            "active_operation_id": active.0,
            "operation_id": operation.0,
            "sequence": sequence,
            "kind": kind,
            "block_id": block.map(|id| id.0),
        }),
    );
}

pub(super) fn log_output_disconnect(logger: &AppLogger, operation: common::events::OperationId) {
    let _ = logger.event(
        "error",
        "backend_output_disconnected",
        json!({
            "operation_id": operation.0,
            "reason": "event channel closed before Finished",
        }),
    );
}
