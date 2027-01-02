//! Submitted commands, slash-command dispatch and command logging.
use super::{
    Application, Interaction,
    editor::{EditorMode, EditorSubmission, UnifiedEditor},
    history::{HistoryEntry, HistoryKind, HistoryMode},
    interaction::interaction_needs_input,
};
use crate::{
    agent::background::RunningJob,
    commands::{SlashCommand, parse_slash_command},
    input,
    shell::command_routing::CommandRoute,
};
use serde_json::json;
use std::io;

pub(super) fn format_running_jobs(jobs: &[RunningJob]) -> String {
    use std::fmt::Write;
    if jobs.is_empty() {
        return "No running background jobs.\n".into();
    }
    let width = jobs
        .iter()
        .map(|j| j.pid.to_string().len())
        .max()
        .unwrap()
        .max(3);
    let mut text = input::colorize_tag("bold", &format!("{:width$}  ELAPSED  COMMAND", "PID"));
    text.push('\n');
    for job in jobs {
        let seconds = job.elapsed.as_secs();
        let elapsed = match seconds {
            0..60 => format!("{seconds}s"),
            60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
            3600..86400 => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
            86400..8640000 => format!("{}d {:02}h", seconds / 86400, seconds / 3600 % 24),
            _ => format!("{}d", seconds / 86400),
        };
        let pid = input::colorize_tag("cyan", &format!("{:width$}", job.pid));
        let command = job.command.replace(char::is_control, " ");
        let _ = writeln!(text, "{pid}  {elapsed:7}  {command}");
        let log = format!("{:width$}  {:7}  {}", "", "log", job.log.display());
        let _ = writeln!(text, "{}", input::colorize_tag("bright-black", &log));
    }
    text
}

impl Application {
    pub(super) fn execute_submission(&mut self, submission: EditorSubmission) -> io::Result<()> {
        match submission.kind {
            EditorMode::Command => self.execute_command(&submission.text),
            EditorMode::Ask => {
                let text = submission.text.trim();
                if !text.is_empty() {
                    self.store_history(HistoryEntry {
                        text: text.to_string(),
                        kind: HistoryKind::Agent,
                        mode: HistoryMode::MultiLineAsk,
                    });
                    self.run_agent(text)?;
                }
                self.return_to_command_editor();
                Ok(())
            }
            EditorMode::Shell => {
                let text = submission.text.trim();
                if !text.is_empty() {
                    self.store_history(HistoryEntry {
                        text: text.to_string(),
                        kind: HistoryKind::Shell,
                        mode: HistoryMode::MultiLineShell,
                    });
                    self.run_shell(text)?;
                }
                self.return_to_command_editor();
                Ok(())
            }
            EditorMode::CustomUrl => self.submit_custom_url(&submission.text),
            EditorMode::LiteLlmUrl => self.submit_litellm_url(&submission.text),
            EditorMode::ApiKey(kind) => self.submit_api_key(kind, &submission.text),
        }
    }

    pub(super) fn execute_command(&mut self, input: &str) -> io::Result<()> {
        // Search terms are transient editor input. Do not record or log them.
        if parse_slash_command(input) == Some(SlashCommand::History) {
            return self.execute_command_inner(input);
        }
        let _ = self.logger.event(
            "info",
            "command_start",
            json!({
                "input": input,
                "renderer": "diff",
            }),
        );
        let idle = self.active_operation.is_none();
        let result = self.execute_command_inner(input);
        if result.is_ok()
            && (interaction_needs_input(&self.interaction)
                || self.active_operation.is_some()
                || self.pending_shell.is_some())
        {
            if idle
                && self
                    .active_operation
                    .as_ref()
                    .is_some_and(|op| op.ran_agent)
            {
                self.agent_command_log = Some(input.into());
            } else {
                self.pending_command_log = Some(input.into());
            }
        } else {
            self.log_command_finish(input, result.as_ref().err());
        }
        result
    }

    pub(super) fn log_command_finish(&self, input: &str, error: Option<&io::Error>) {
        let _ = self.logger.event(
            if error.is_none() && self.last_command_status == 0 {
                "info"
            } else {
                "error"
            },
            "command_finish",
            json!({
                "input": input,
                "renderer": "diff",
                "status_code": self.last_command_status,
                "error": error.map(ToString::to_string),
            }),
        );
    }

    pub(super) fn finish_pending_command_log(&mut self) {
        if let Some(input) = self.pending_command_log.take() {
            self.log_command_finish(&input, None);
        }
    }

    // Busy commands must never enqueue an agent operation or replace its log.
    pub(super) fn local_command(&mut self, command: SlashCommand, input: &str) {
        match command {
            SlashCommand::Help => self.append_text(&self.render_info()),
            SlashCommand::Status => {
                self.append_text(&format!("Workspace: {}\n", self.workspace.name));
                self.append_markdown(&self.agent.status_text());
            }
            SlashCommand::Themes => self.open_themes(),
            SlashCommand::Workspace => self.workspace_command(input),
            SlashCommand::Mcp => {
                let text = self.agent.cached_mcp_status();
                if self.config.mcp_servers.is_empty() {
                    self.append_text("No MCP servers configured.\n");
                } else if text.is_empty() {
                    self.append_text("MCP discovery has not finished yet.\n");
                } else {
                    self.append_markdown(&text);
                }
            }
            SlashCommand::History => {
                self.open_history_search(Some(input["/history".len()..].trim()));
            }
            SlashCommand::Ps | SlashCommand::Stop => self.background_command(input),
            _ => unreachable!("not a local command"),
        }
    }

    fn background_command(&mut self, input: &str) {
        if input == "/ps" {
            self.append_text(&format_running_jobs(&self.background.running()));
            return;
        }
        let arg = input
            .strip_prefix("/stop")
            .expect("parsed stop command")
            .trim();
        let pid = if arg.is_empty() {
            None
        } else if arg.bytes().all(|b| b.is_ascii_digit())
            && let Ok(id @ 1..) = arg.parse::<u32>()
        {
            Some(id)
        } else {
            self.append_text("Usage: /stop [PID]\n");
            return;
        };
        let stopped = self.background.request_stop(pid);
        if stopped.is_empty() {
            self.append_text("No matching running background jobs.\n");
        }
        for id in stopped {
            self.append_text(&format!("Stopping background PID {id}\n"));
        }
    }

    fn execute_command_inner(&mut self, input: &str) -> io::Result<()> {
        self.last_output_streamed = false;
        self.last_command_status = 0;
        let trimmed = input.trim();
        if trimmed.is_empty() {
            self.return_to_command_editor();
            return Ok(());
        }
        let hint = self.submission_hint(EditorMode::Command, trimmed);
        match parse_slash_command(trimmed) {
            Some(SlashCommand::Exit) => self.exit_requested = true,
            Some(
                command @ (SlashCommand::Help
                | SlashCommand::Status
                | SlashCommand::Ps
                | SlashCommand::Stop),
            ) => {
                if matches!(command, SlashCommand::Help | SlashCommand::Status) {
                    self.last_shell_command = None;
                }
                self.local_command(command, trimmed);
            }
            Some(SlashCommand::Themes) => {
                self.open_themes();
                return Ok(());
            }
            Some(SlashCommand::Workspace) => {
                self.workspace_command(trimmed);
                return Ok(());
            }
            Some(SlashCommand::Skills) => {
                if trimmed != "/skills" {
                    self.append_text("Usage: /skills\n");
                } else {
                    self.open_skills()?;
                }
            }
            Some(SlashCommand::Mcp) => {
                self.last_shell_command = None;
                self.start_operation(crate::agent::worker::Operation::Mcp)?;
            }
            Some(SlashCommand::Reset) => {
                self.last_shell_command = None;
                self.reset_agent()?;
            }
            Some(SlashCommand::Compact) => {
                self.last_shell_command = None;
                self.compact_agent()?;
            }
            Some(SlashCommand::Config) => {
                self.last_shell_command = None;
                self.store_special_history(trimmed);
                self.open_config();
                return Ok(());
            }
            Some(SlashCommand::Resume) => {
                self.last_shell_command = None;
                self.store_special_history(trimmed);
                self.open_resume()?;
                return Ok(());
            }
            Some(SlashCommand::Ask) => {
                let rest = trimmed.strip_prefix("/ask").unwrap_or_default().trim();
                if rest.is_empty() {
                    self.interaction =
                        Interaction::Editor(UnifiedEditor::ask(None, &self.history.entries));
                    self.active_draft = Some((HistoryKind::Agent, HistoryMode::MultiLineAsk));
                    self.append_text(&format!(
                        "Enter multiline input. Type {} on a new line to finish.\n",
                        input::MULTILINE_SUBMIT_COMMAND
                    ));
                    return Ok(());
                }
                self.store_history(HistoryEntry {
                    text: rest.to_string(),
                    kind: HistoryKind::Agent,
                    mode: HistoryMode::SingleLineAsk,
                });
                self.run_agent(rest)?;
            }
            Some(SlashCommand::Shell) => {
                let rest = trimmed.strip_prefix("/shell").unwrap_or_default().trim();
                if rest.is_empty() {
                    self.interaction =
                        Interaction::Editor(UnifiedEditor::shell(None, &self.history.entries));
                    self.active_draft = Some((HistoryKind::Shell, HistoryMode::MultiLineShell));
                    self.append_text(&format!(
                        "Enter multiline shell command. Type {} on a new line to run.\n",
                        input::MULTILINE_SUBMIT_COMMAND
                    ));
                    return Ok(());
                }
                self.store_history(HistoryEntry {
                    text: rest.to_string(),
                    kind: HistoryKind::Shell,
                    mode: HistoryMode::SingleLineShell,
                });
                self.run_shell(rest)?;
            }
            Some(SlashCommand::History) => {
                self.return_to_command_editor();
                self.local_command(SlashCommand::History, trimmed);
                return Ok(());
            }
            None if trimmed == "exit" => self.exit_requested = true,
            None => {
                let hint = hint.expect("nonempty command has a destination");
                let (kind, mode) = match (hint.route, hint.manual) {
                    (CommandRoute::Agent, true) => (HistoryKind::Agent, HistoryMode::SingleLineAsk),
                    (CommandRoute::Agent, false) => (HistoryKind::Agent, HistoryMode::SingleLine),
                    (CommandRoute::Shell, true) => {
                        (HistoryKind::Shell, HistoryMode::SingleLineShell)
                    }
                    (CommandRoute::Shell, false) => (HistoryKind::Shell, HistoryMode::SingleLine),
                };
                self.store_history(HistoryEntry {
                    text: trimmed.to_string(),
                    kind,
                    mode,
                });
                match hint.route {
                    CommandRoute::Agent => self.run_agent(trimmed)?,
                    CommandRoute::Shell => self.run_shell(trimmed)?,
                }
            }
        }
        if !matches!(
            parse_slash_command(trimmed),
            Some(SlashCommand::Ask | SlashCommand::Shell)
        ) {
            self.store_special_history_if_needed(trimmed);
        }
        if !self.exit_requested {
            self.return_to_command_editor();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ansi::ansi_render_lines;
    use std::time::Duration;

    #[test]
    fn ps_aligns_commands_and_log_paths_for_different_pids_and_durations() {
        let jobs =
            [(7, 48), (87366, 62), (123, 3900), (55, 90000)].map(|(pid, seconds)| RunningJob {
                pid,
                elapsed: Duration::from_secs(seconds),
                command: "run ./проект\n--debug".into(),
                log: format!("/tmp/{pid}/output.log").into(),
            });
        let lines = ansi_render_lines(&format_running_jobs(&jobs));
        assert_eq!(lines[0].text, "PID    ELAPSED  COMMAND");
        for (index, elapsed) in ["48s", "1m 02s", "1h 05m", "1d 01h"].iter().enumerate() {
            let command = &lines[1 + index * 2].text;
            let log = &lines[2 + index * 2].text;
            assert!(command.contains(elapsed));
            assert_eq!(&command[16..], "run ./проект --debug");
            assert_eq!(&log[16..], jobs[index].log.to_str().unwrap());
        }
    }
}
