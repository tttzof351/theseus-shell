//! Editor/picker transitions and routing of terminal input.
use super::{
    Application, Interaction,
    editor::{EditorMode, EditorOutcome, EditorSubmission, UnifiedEditor},
    history::{HistoryEntry, HistoryKind, HistoryMode},
    state::ExecutionState,
};
use crate::{
    commands::{SlashCommand, parse_slash_command},
    input,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use std::io;

pub(super) fn is_key_action(kind: KeyEventKind) -> bool {
    matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat)
}
pub(super) fn interaction_needs_input(interaction: &Interaction) -> bool {
    !matches!(
        interaction,
        Interaction::Editor(UnifiedEditor {
            mode: EditorMode::Command,
            ..
        })
    )
}
impl Application {
    pub(super) fn handle_event(&mut self, event: Event) -> io::Result<bool> {
        if matches!(
            self.execution_state(),
            ExecutionState::Stopping | ExecutionState::ShellPassthrough
        ) {
            return Ok(false);
        }
        let key = match &event {
            Event::Key(key) if is_key_action(key.kind) => Some(*key),
            _ => None,
        };
        let alt_dot =
            key.is_some_and(|k| k.code == KeyCode::Char('.') && k.modifiers == KeyModifiers::ALT);
        if (key.is_some() || matches!(event, Event::Paste(_)))
            && let Interaction::Editor(editor) = &mut self.interaction
        {
            if !alt_dot {
                editor.argument_cycle = None;
            }
            let prefix = std::mem::take(&mut editor.ctrl_x_pending);
            if let Some(key) = key
                && key.modifiers == KeyModifiers::CONTROL
                && self.active_operation.is_none()
                && !editor.mode.config_field()
                && !editor.history_is_browsing()
            {
                if prefix && key.code == KeyCode::Char('e') {
                    self.sync_multiline_draft();
                    self.pending_shell = Some(super::TerminalAction::EditDraft);
                    return Ok(true);
                }
                editor.ctrl_x_pending = key.code == KeyCode::Char('x');
            }
        }
        match &event {
            Event::Key(key) if is_key_action(key.kind) && self.suggestion_key(*key) => {
                return Ok(true);
            }
            Event::Key(key) if is_key_action(key.kind) && self.completion_key(*key) => {
                return Ok(true);
            }
            Event::Paste(_) => self.cancel_pending_completion(),
            _ => {}
        }
        if key.is_some_and(|k| k.code == KeyCode::Char('g') && k.modifiers == KeyModifiers::CONTROL)
            && let Interaction::Editor(editor) = &mut self.interaction
        {
            return Ok(editor.toggle_route(&self.shell_commands, self.working_dir.as_deref()));
        }
        if alt_dot && let Interaction::Editor(editor) = &mut self.interaction {
            editor.insert_last_argument(&mut self.history);
            return Ok(true);
        }
        if let Event::Key(key) = &event
            && is_key_action(key.kind)
            && key.code == KeyCode::Char('r')
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(self.interaction, Interaction::Editor(_))
        {
            return Ok(self.open_history_search(None));
        }
        // Keep the snapshot fixed while the user navigates it.
        if matches!(&event, Event::Key(key) if is_key_action(key.kind) && key.code==KeyCode::Up)
            && let Interaction::Editor(editor) = &mut self.interaction
            && editor.history_position.is_none()
            && !editor.mode.config_field()
            && self.history.refresh(self.working_dir.as_deref())
        {
            editor.set_history(&self.history.entries);
        }
        if let Some(active) = &self.active_operation
            && !matches!(
                self.interaction,
                Interaction::History(_) | Interaction::Workspace(..) | Interaction::Themes(_)
            )
        {
            if let Event::Key(key) = &event {
                let interrupt =
                    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                let cancel_login = key.code == KeyCode::Esc
                    && matches!(self.interaction, Interaction::ChatGptLogin(_));
                if is_key_action(key.kind) && (interrupt || cancel_login) {
                    active.cancellation.cancel();
                    return Ok(true);
                }
                if is_key_action(key.kind)
                    && (key.code == KeyCode::Enter
                        || (key.code == KeyCode::Char('d')
                            && key.modifiers.contains(KeyModifiers::CONTROL)))
                    && let Interaction::Editor(editor) = &mut self.interaction
                    && (!editor.history_is_browsing() || key.code != KeyCode::Enter)
                {
                    // These controls do not start a second agent operation or
                    // replace the pending command log for the current one.
                    if key.code == KeyCode::Enter && editor.mode == EditorMode::Command {
                        let text = editor.buffer.text();
                        if let Some(command) = parse_slash_command(&text)
                            && (matches!(command, SlashCommand::Ps | SlashCommand::Stop)
                                || (active.ran_agent
                                    && matches!(
                                        command,
                                        SlashCommand::Status
                                            | SlashCommand::Help
                                            | SlashCommand::Mcp
                                            | SlashCommand::History
                                            | SlashCommand::Workspace
                                            | SlashCommand::Themes
                                    )))
                        {
                            self.document.split_for_command(active.id);
                            self.commit_submission(&EditorSubmission {
                                kind: EditorMode::Command,
                                text: text.clone(),
                            });
                            // Keep the running history entry and its exit status intact.
                            self.interaction =
                                Interaction::Editor(UnifiedEditor::command(&self.history.entries));
                            self.local_command(command, text.trim());
                            return Ok(true);
                        }
                    }
                    if active.ran_agent
                        && !active.finished
                        && !active.cancellation.is_cancelled()
                        && key.code == KeyCode::Enter
                    {
                        let hint =
                            editor.route_hint(&self.shell_commands, self.working_dir.as_deref());
                        if editor.mode == EditorMode::Shell
                            || hint.is_some_and(|hint| {
                                hint.route == crate::shell::command_routing::CommandRoute::Shell
                            })
                        {
                            let outcome = editor.handle_enter();
                            if matches!(outcome, EditorOutcome::Submit(_)) {
                                self.document.split_for_command(active.id);
                            }
                            return self.finish_editor_outcome(outcome);
                        }
                        let mode = match editor.mode {
                            EditorMode::Command => hint.map(|hint| {
                                if hint.manual {
                                    HistoryMode::SingleLineAsk
                                } else {
                                    HistoryMode::SingleLine
                                }
                            }),
                            EditorMode::Ask => Some(HistoryMode::MultiLineAsk),
                            _ => None,
                        };
                        if let Some(mode) = mode {
                            let EditorOutcome::Submit(submission) = editor.handle_enter() else {
                                return Ok(true);
                            };
                            return Ok(self.submit_followup(submission, mode));
                        }
                    }
                    if matches!(editor.mode, EditorMode::Ask | EditorMode::Shell)
                        && key.code == KeyCode::Enter
                    {
                        editor.split_line();
                    }
                    return Ok(true);
                }
            }
            if let Interaction::ChatGptLogin(prompt) = &mut self.interaction {
                return Ok(prompt.input(event));
            }
            if let Event::Paste(text) = &event {
                if let Interaction::Editor(editor) = &mut self.interaction {
                    let outcome = editor.handle_draft_paste(text);
                    return self.finish_editor_outcome(outcome);
                }
                return Ok(true);
            }
        }
        if matches!(event, Event::Resize(_, _)) {
            return Ok(true);
        }
        let Event::Key(key) = &event else {
            let outcome = match &mut self.interaction {
                Interaction::Editor(editor) => Some(editor.handle_event(event)),
                Interaction::History(browser) => {
                    if let Event::Paste(text) = &event {
                        browser.paste(text);
                        return Ok(true);
                    }
                    None
                }
                Interaction::Themes(menu) => {
                    if let Event::Paste(text) = &event {
                        menu.paste(text)?;
                        return Ok(true);
                    }
                    None
                }
                Interaction::Workspace(picker, _) | Interaction::Models(picker, ..)
                    if picker.searchable =>
                {
                    if let Event::Paste(text) = &event {
                        picker
                            .query
                            .extend(text.trim().chars().filter(|c| !c.is_control()));
                        picker.refresh();
                        return Ok(true);
                    }
                    None
                }
                _ => None,
            };
            if let Some(outcome) = outcome {
                return self.finish_editor_outcome(outcome);
            }
            return Ok(false);
        };
        if !is_key_action(key.kind) {
            return Ok(false);
        }

        match &mut self.interaction {
            Interaction::ChatGptLogin(_) => Ok(false),
            Interaction::Editor(editor) => {
                let outcome = editor.handle_event(event);
                self.finish_editor_outcome(outcome)
            }
            Interaction::Themes(_) => self.theme_key(*key),
            Interaction::History(_) => self.history_key(*key),
            Interaction::Config(picker, _) => {
                let outcome = picker.handle_key(*key);
                self.finish_config_picker(outcome)
            }
            Interaction::ImageInput(picker, ..) => {
                let outcome = picker.handle_key(*key);
                self.finish_image_input(outcome)
            }
            Interaction::Models(picker, ..) => {
                let outcome = picker.handle_key(*key);
                self.finish_model_picker(outcome)
            }
            Interaction::Skills(picker, _) => {
                let outcome = picker.handle_key(*key);
                self.finish_skill_picker(outcome)
            }
            Interaction::Workspace(picker, _) => {
                let outcome = picker.handle_key(*key);
                self.finish_workspace_picker(outcome);
                Ok(true)
            }
            Interaction::Resume(picker, _) => {
                let outcome = picker.handle_key(*key);
                self.finish_resume_picker(outcome)
            }
        }
    }

    fn submit_followup(&mut self, submission: EditorSubmission, mut mode: HistoryMode) -> bool {
        let mut text = submission.text.trim();
        if submission.kind == EditorMode::Command
            && parse_slash_command(text) == Some(SlashCommand::Ask)
        {
            text = text["/ask".len()..].trim();
            if text.is_empty() {
                self.commit_submission(&submission);
                self.interaction =
                    Interaction::Editor(UnifiedEditor::ask(None, &self.history.entries));
                self.active_draft = Some((HistoryKind::Agent, HistoryMode::MultiLineAsk));
                self.append_text("Enter multiline input. Type /end on a new line to finish.\n");
                return true;
            }
            mode = HistoryMode::SingleLineAsk;
        }
        let active = self.active_operation.as_ref().unwrap();
        if text.is_empty() {
            if submission.kind == EditorMode::Ask {
                self.return_to_command_editor();
            }
            return true;
        }
        if !active.inbox.submit(active.id, text) {
            // handle_enter already removed the /end line. The draft itself
            // remains editable even if the operation just finished.
            self.append_text("Message not queued. Press Enter to retry.\n");
            return true;
        }
        self.document.split_tool_previews(active.id);
        self.commit_submission(&submission);
        self.store_history(HistoryEntry {
            text: text.to_string(),
            kind: HistoryKind::Agent,
            mode,
        });
        self.return_to_command_editor();
        true
    }

    pub(super) fn finish_editor_outcome(&mut self, outcome: EditorOutcome) -> io::Result<bool> {
        match outcome {
            EditorOutcome::Submit(submission) => {
                let submission_kind = submission.kind;
                if matches!(submission_kind, EditorMode::Ask | EditorMode::Shell) {
                    // Enter may have removed /end without producing a Changed
                    // outcome. Replace the draft before storing the submission.
                    self.sync_multiline_draft();
                }
                self.commit_submission(&submission);
                self.execute_submission(submission)?;
                if submission_kind != EditorMode::Command
                    && self.active_operation.is_none()
                    && self.pending_shell.is_none()
                    && !interaction_needs_input(&self.interaction)
                {
                    self.finish_pending_command_log();
                }
                Ok(true)
            }
            EditorOutcome::OpenMultiline(mode, text) => {
                let recalled_command = match mode {
                    EditorMode::Ask => "/ask",
                    EditorMode::Shell => "/shell",
                    _ => unreachable!("only multiline modes can be opened from history"),
                };
                self.commit_submission(&EditorSubmission {
                    kind: EditorMode::Command,
                    text: recalled_command.to_string(),
                });
                let (kind, history_mode, guidance) = match mode {
                    EditorMode::Ask => (
                        HistoryKind::Agent,
                        HistoryMode::MultiLineAsk,
                        format!(
                            "Enter multiline input. Type {} on a new line to finish.\n",
                            input::MULTILINE_SUBMIT_COMMAND
                        ),
                    ),
                    EditorMode::Shell => (
                        HistoryKind::Shell,
                        HistoryMode::MultiLineShell,
                        format!(
                            "Enter multiline shell command. Type {} on a new line to run.\n",
                            input::MULTILINE_SUBMIT_COMMAND
                        ),
                    ),
                    _ => unreachable!("only multiline modes can be opened from history"),
                };
                self.append_text(&guidance);
                self.interaction = Interaction::Editor(match mode {
                    EditorMode::Ask => UnifiedEditor::ask(Some(text), &self.history.entries),
                    EditorMode::Shell => UnifiedEditor::shell(Some(text), &self.history.entries),
                    _ => unreachable!(),
                });
                self.active_draft = Some((kind, history_mode));
                Ok(true)
            }
            EditorOutcome::Cancel => {
                self.sync_multiline_draft();
                let cancelled_submission = match &self.interaction {
                    Interaction::Editor(editor) => Some(EditorSubmission {
                        kind: editor.mode,
                        text: editor.buffer.text(),
                    }),
                    _ => None,
                };
                let cancelled_kind = cancelled_submission
                    .as_ref()
                    .map(|submission| submission.kind);
                if let Some(submission) = cancelled_submission {
                    self.record_input(&submission, false);
                }
                match cancelled_kind {
                    Some(EditorMode::Command) => {
                        self.append_text("Interrupted. Type /exit to exit the shell.\n");
                    }
                    Some(EditorMode::Ask) => self.append_text("\nAsk cancelled.\n"),
                    Some(EditorMode::Shell) => self.append_text("\nShell cancelled.\n"),
                    Some(
                        EditorMode::ApiKey(_) | EditorMode::LiteLlmUrl | EditorMode::CustomUrl,
                    ) => self.append_text("Config cancelled.\n"),
                    None => self.append_text("Cancelled.\n"),
                }
                self.return_to_command_editor();
                self.finish_pending_command_log();
                Ok(true)
            }
            EditorOutcome::Exit => {
                self.exit_requested = true;
                Ok(true)
            }
            EditorOutcome::Redraw => {
                // Ctrl+L is a logical screen clear, not merely a request to
                // repaint the same scene. Drop the committed transcript while
                // keeping the active editor (and its draft) intact. `screen`
                // notices that the cached prefix is now longer than the
                // transcript and rebuilds the VirtualScreen from line zero.
                self.clear_output();
                self.physical_invalidated = true;
                Ok(true)
            }
            EditorOutcome::Changed => Ok(true),
            EditorOutcome::Unchanged => Ok(false),
        }
    }

    pub(super) fn return_to_command_editor(&mut self) {
        self.pending_provider_url = None;
        self.history.cancel();
        self.active_draft = None;
        if self.pending_shell.is_none() {
            self.history.refresh(self.working_dir.as_deref());
        }
        self.interaction = Interaction::Editor(
            self.saved_picker_draft
                .take()
                .unwrap_or_else(|| UnifiedEditor::command(&self.history.entries)),
        );
    }
}
