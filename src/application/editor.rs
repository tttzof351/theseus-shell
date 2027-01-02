use super::{
    ansi::{char_len, is_plain_text_key},
    history::{HistoryEntry, HistoryKind, HistoryMode},
    interaction::is_key_action,
    prompt::Prompt,
    routing::Routing,
};
use crate::{
    agent::config::KeyProvider,
    input, shell,
    terminal_renderer::{RenderLine, VirtualCursor},
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

mod autosuggestion;
mod buffer;
pub(super) mod completion;
mod editing;
use buffer::EditorBuffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ApiKeyKind {
    OpenRouter,
    Custom,
    Provider(KeyProvider),
    Tavily,
}

impl ApiKeyKind {
    pub(super) fn prompt(self) -> &'static str {
        match self {
            Self::OpenRouter => "OpenRouter API key: ",
            Self::Custom => "Custom Bearer token (Enter for none): ",
            Self::Provider(KeyProvider::MiniMax) => "MiniMax M Plan API key: ",
            Self::Provider(KeyProvider::Zai) => "Z.ai API key: ",
            Self::Provider(KeyProvider::LiteLlm) => "LiteLLM API key: ",
            Self::Provider(KeyProvider::Fireworks) => "Fireworks AI API key: ",
            Self::Tavily => "Tavily API key: ",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorMode {
    Command,
    Ask,
    Shell,
    ApiKey(ApiKeyKind),
    LiteLlmUrl,
    CustomUrl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EditorSubmission {
    pub(super) kind: EditorMode,
    pub(super) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EditorOutcome {
    Changed,
    Redraw,
    Submit(EditorSubmission),
    OpenMultiline(EditorMode, String),
    Cancel,
    Exit,
    Unchanged,
}

#[derive(Debug, Clone)]
pub(super) struct UnifiedEditor {
    pub(super) mode: EditorMode,
    pub(super) buffer: EditorBuffer,
    pub(super) history: Vec<HistoryEntry>,
    pub(super) history_indices: Vec<usize>,
    pub(super) history_position: Option<usize>,
    history_draft: Option<Box<(EditorBuffer, editing::Undo, Routing)>>,
    pub(super) routing: Routing,
    suggestion_hidden: bool,
    pub(super) ctrl_x_pending: bool,
    undo: editing::Undo,
    cut_text: String,
    pub(super) argument_cycle: Option<Box<std::vec::IntoIter<String>>>,
    pub(super) recalled_mode: Option<HistoryMode>,
    pub(super) completion: Option<Box<completion::Menu>>,
}

impl EditorMode {
    pub(super) fn config_field(self) -> bool {
        matches!(self, Self::ApiKey(_) | Self::LiteLlmUrl | Self::CustomUrl)
    }

    pub(super) fn accepts_history(self, kind: HistoryKind) -> bool {
        match self {
            Self::Command => true,
            Self::Ask => kind == HistoryKind::Agent,
            Self::Shell => kind == HistoryKind::Shell,
            Self::ApiKey(_) | Self::LiteLlmUrl | Self::CustomUrl => false,
        }
    }
}

impl UnifiedEditor {
    pub(super) fn command(history: &[HistoryEntry]) -> Self {
        Self::new(EditorMode::Command, history)
    }

    pub(super) fn ask(initial: Option<String>, history: &[HistoryEntry]) -> Self {
        let mut editor = Self::new(EditorMode::Ask, history);
        if let Some(initial) = initial {
            editor.buffer.replace_with(&initial);
        }
        editor
    }

    pub(super) fn shell(initial: Option<String>, history: &[HistoryEntry]) -> Self {
        let mut editor = Self::new(EditorMode::Shell, history);
        if let Some(initial) = initial {
            editor.buffer.replace_with(&initial);
        }
        editor
    }

    pub(super) fn custom_url() -> Self {
        Self::new(EditorMode::CustomUrl, &[])
    }

    pub(super) fn litellm_url() -> Self {
        Self::new(EditorMode::LiteLlmUrl, &[])
    }

    pub(super) fn api_key(kind: ApiKeyKind) -> Self {
        Self::new(EditorMode::ApiKey(kind), &[])
    }

    fn new(mode: EditorMode, history: &[HistoryEntry]) -> Self {
        let mut editor = Self {
            mode,
            buffer: EditorBuffer::new(),
            history: vec![],
            history_indices: vec![],
            suggestion_hidden: false,
            ctrl_x_pending: false,
            undo: editing::Undo::default(),
            cut_text: String::new(),
            argument_cycle: None,
            history_position: None,
            history_draft: None,
            routing: Routing::default(),
            recalled_mode: None,
            completion: None,
        };
        editor.set_history(history);
        editor
    }

    pub(super) fn set_history(&mut self, history: &[HistoryEntry]) {
        self.history = history.to_vec();
        self.history_indices = history
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.mode.accepts_history(entry.kind))
            .map(|(index, _)| index)
            .collect();
    }

    pub(super) fn render_lines(&self, prompt: &Prompt) -> (Vec<RenderLine>, VirtualCursor) {
        if self.mode == EditorMode::Command
            && self.history_is_browsing()
            && matches!(
                self.recalled_mode,
                Some(HistoryMode::MultiLineAsk | HistoryMode::MultiLineShell)
            )
        {
            let (command, hint) = match self.recalled_mode {
                Some(HistoryMode::MultiLineAsk) => (
                    "/ask",
                    format!(
                        "Enter multiline input. Type {} on a new line to finish.",
                        input::MULTILINE_SUBMIT_COMMAND
                    ),
                ),
                Some(HistoryMode::MultiLineShell) => (
                    "/shell",
                    format!(
                        "Enter multiline shell command. Type {} on a new line to run.",
                        input::MULTILINE_SUBMIT_COMMAND
                    ),
                ),
                _ => unreachable!(),
            };
            let mut lines = vec![prompt.line(self.mode, 0, command), RenderLine::plain(hint)];
            lines.extend(
                self.buffer
                    .lines
                    .iter()
                    .map(|text| prompt.line(self.mode, 1, text)),
            );
            return (
                lines,
                VirtualCursor {
                    line: self.buffer.cursor.line + 2,
                    char_offset: self.buffer.cursor.char_offset,
                },
            );
        }

        let lines = self
            .buffer
            .lines
            .iter()
            .enumerate()
            .map(|(index, text)| prompt.line(self.mode, index, text))
            .collect();
        (lines, self.buffer.cursor)
    }

    pub(super) fn handle_event(&mut self, event: Event) -> EditorOutcome {
        let outcome = match event {
            Event::Paste(text) => self.handle_paste(&text),
            Event::Key(key) if is_key_action(key.kind) => self.handle_key(key),
            _ => EditorOutcome::Unchanged,
        };
        if matches!(outcome, EditorOutcome::Changed) {
            self.clear_reserved_route();
        }
        outcome
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> EditorOutcome {
        if !matches!(key.code, KeyCode::Char(ch) if is_plain_text_key(key) && !ch.is_control()) {
            self.undo.typing = false;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return EditorOutcome::Cancel;
        }
        if key.code == KeyCode::Char('d') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return match self.mode {
                EditorMode::Command if self.buffer.is_empty() => EditorOutcome::Exit,
                EditorMode::Ask | EditorMode::Shell => self.submit(),
                EditorMode::ApiKey(_) | EditorMode::LiteLlmUrl | EditorMode::CustomUrl
                    if self.buffer.is_empty() =>
                {
                    EditorOutcome::Cancel
                }
                _ => EditorOutcome::Unchanged,
            };
        }
        if key.code == KeyCode::Char('l') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return EditorOutcome::Redraw;
        }
        if key.code == KeyCode::Esc {
            if self.routing.reset_override() {
                return EditorOutcome::Changed;
            }
            if self.mode.config_field() {
                return EditorOutcome::Cancel;
            }
            return EditorOutcome::Unchanged;
        }

        if self.history_is_browsing()
            && matches!(
                key.code,
                KeyCode::Backspace | KeyCode::Delete | KeyCode::Tab | KeyCode::Char(_)
            )
        {
            // Recalled history is a preview until Enter or a navigation key
            // explicitly accepts it. Destructive/text keys cannot
            // accidentally modify a history entry while it is still a
            // browsing selection.
            return EditorOutcome::Changed;
        }

        if self.history_is_browsing() {
            let keeps_preview = matches!(key.code, KeyCode::Home | KeyCode::End)
                || matches!(key.code, KeyCode::Left | KeyCode::Right)
                    && key.modifiers.intersects(
                        KeyModifiers::ALT | KeyModifiers::CONTROL | KeyModifiers::SUPER,
                    );
            if keeps_preview {
                return EditorOutcome::Changed;
            }
            if matches!(key.code, KeyCode::Left | KeyCode::Right) {
                if let Some(mode) = self.recalled_multiline_editor_mode() {
                    return EditorOutcome::OpenMultiline(mode, self.buffer.text());
                }
                self.stop_history();
            }
        }

        match key.code {
            KeyCode::Char('a') if key.modifiers == KeyModifiers::CONTROL => self.buffer.move_home(),
            KeyCode::Char('e') if key.modifiers == KeyModifiers::CONTROL => self.buffer.move_end(),
            KeyCode::Char(ch @ ('u' | 'k' | 'w')) if key.modifiers == KeyModifiers::CONTROL => {
                self.cut(ch)
            }
            KeyCode::Char('y') if key.modifiers == KeyModifiers::CONTROL => self.yank(),
            KeyCode::Char('_' | '-')
                if key.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT) =>
            {
                self.undo_edit()
            }
            KeyCode::Char('_') if key.modifiers == KeyModifiers::CONTROL => self.undo_edit(),
            KeyCode::Enter => return self.handle_enter(),
            KeyCode::Backspace => {
                self.prepare_edit();
                if self.buffer.cursor.char_offset > 0 || self.buffer.cursor.line > 0 {
                    self.checkpoint();
                    self.buffer.backspace();
                }
            }
            KeyCode::Delete => {
                self.prepare_edit();
                if self.buffer.cursor.char_offset < char_len(self.buffer.current_line())
                    || self.buffer.cursor.line + 1 < self.buffer.lines.len()
                {
                    self.checkpoint();
                    self.buffer.delete();
                }
            }
            KeyCode::Left if key.modifiers.contains(KeyModifiers::SUPER) => {
                self.buffer.move_home();
            }
            KeyCode::Right if key.modifiers.contains(KeyModifiers::SUPER) => {
                self.buffer.move_end();
            }
            KeyCode::Left
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) =>
            {
                self.buffer.move_word_left();
            }
            KeyCode::Right
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) =>
            {
                self.buffer.move_word_right();
            }
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.buffer.move_word_left();
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.buffer.move_word_right();
            }
            KeyCode::Left => {
                self.buffer.move_left();
            }
            KeyCode::Right => {
                self.buffer.move_right();
            }
            KeyCode::Up => {
                if self.history_position.is_some()
                    || (self.mode == EditorMode::Command && self.buffer.lines.len() == 1)
                    || self.buffer.is_empty()
                {
                    self.history_previous();
                } else {
                    self.buffer.move_up();
                }
            }
            KeyCode::Down => {
                if self.history_position.is_some()
                    || (self.mode == EditorMode::Command && self.buffer.lines.len() == 1)
                    || (self.buffer.cursor.line + 1 == self.buffer.lines.len()
                        && self.buffer.cursor.char_offset == char_len(self.buffer.current_line()))
                {
                    self.history_next();
                } else {
                    self.buffer.move_down();
                }
            }
            KeyCode::Home => {
                self.buffer.move_home();
            }
            KeyCode::End => {
                self.buffer.move_end();
            }
            KeyCode::Char(ch) if is_plain_text_key(key) && !ch.is_control() => {
                self.prepare_edit();
                if !self.undo.typing {
                    self.checkpoint();
                    self.undo.typing = true;
                }
                self.buffer.insert_char(ch);
            }
            _ => return EditorOutcome::Unchanged,
        }
        self.completion = None;
        EditorOutcome::Changed
    }

    fn needs_continuation(&self) -> bool {
        let text = self.buffer.text();
        if self.routing.forced_agent() {
            shell::input_syntax::should_read_shell_continuation(&format!("/ask {text}"))
        } else {
            shell::input_syntax::should_read_shell_continuation(&text)
        }
    }

    pub(super) fn handle_enter(&mut self) -> EditorOutcome {
        self.completion = None;
        if self.history_is_browsing() {
            if let Some(mode) = self.recalled_multiline_editor_mode() {
                return EditorOutcome::OpenMultiline(mode, self.buffer.text());
            }
            self.stop_history();
            return EditorOutcome::Changed;
        }

        match self.mode {
            EditorMode::Command => {
                if self.needs_continuation() {
                    self.split_line();
                    EditorOutcome::Changed
                } else {
                    self.submit()
                }
            }
            EditorMode::Ask | EditorMode::Shell => {
                if self.buffer.current_line().trim() == input::MULTILINE_SUBMIT_COMMAND
                    && self.buffer.cursor.line + 1 == self.buffer.lines.len()
                {
                    self.buffer.remove_current_line();
                    self.submit()
                } else {
                    self.split_line();
                    EditorOutcome::Changed
                }
            }
            EditorMode::ApiKey(_) | EditorMode::LiteLlmUrl | EditorMode::CustomUrl => self.submit(),
        }
    }

    pub(super) fn handle_paste(&mut self, text: &str) -> EditorOutcome {
        self.paste(text, true)
    }

    pub(super) fn handle_draft_paste(&mut self, text: &str) -> EditorOutcome {
        self.paste(text, false)
    }

    fn paste(&mut self, text: &str, allow_submit: bool) -> EditorOutcome {
        if self.history_is_browsing() {
            return EditorOutcome::Changed;
        }
        self.prepare_edit();
        if self.mode.config_field() {
            let filtered = text
                .chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>();
            self.buffer.insert_text(&filtered);
            return EditorOutcome::Changed;
        }
        if text
            .chars()
            .any(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'))
        {
            self.checkpoint();
            self.buffer.insert_text(text);
        }
        if self.buffer.lines.len() > 1 {
            // A pasted newline in an editable recall must not turn it into a
            // read-only multiline history preview.
            self.stop_history();
        }
        let ended_with_newline = text.ends_with(['\r', '\n']);
        if allow_submit
            && self.mode == EditorMode::Command
            && ended_with_newline
            && !self.needs_continuation()
        {
            while self.buffer.lines.last().is_some_and(String::is_empty)
                && self.buffer.lines.len() > 1
            {
                self.buffer.lines.pop();
            }
            self.buffer.cursor.line = self.buffer.lines.len() - 1;
            self.buffer.cursor.char_offset = char_len(self.buffer.current_line());
            return self.submit();
        }
        EditorOutcome::Changed
    }

    fn submit(&self) -> EditorOutcome {
        EditorOutcome::Submit(EditorSubmission {
            kind: self.mode,
            text: self.buffer.text(),
        })
    }

    pub(super) fn prepare_edit(&mut self) {
        self.suggestion_hidden = false;
        self.finish_completion();
    }

    pub(super) fn history_is_browsing(&self) -> bool {
        self.history_position.is_some()
            && (matches!(self.mode, EditorMode::Ask | EditorMode::Shell)
                || self.buffer.lines.len() > 1
                || matches!(
                    self.recalled_mode,
                    Some(HistoryMode::MultiLineAsk | HistoryMode::MultiLineShell)
                ))
    }

    pub(super) fn recalled_multiline_editor_mode(&self) -> Option<EditorMode> {
        if self.mode != EditorMode::Command {
            return None;
        }
        match self.recalled_mode {
            Some(HistoryMode::MultiLineAsk) => Some(EditorMode::Ask),
            Some(HistoryMode::MultiLineShell) => Some(EditorMode::Shell),
            _ => None,
        }
    }

    pub(super) fn stop_history(&mut self) {
        self.history_draft = None;
        self.history_position = None;
        self.recalled_mode = None;
    }

    pub(super) fn history_previous(&mut self) {
        if self.history_indices.is_empty() {
            return;
        }
        let next_position = match self.history_position {
            None => {
                self.history_draft = Some(Box::new((
                    self.buffer.clone(),
                    std::mem::take(&mut self.undo),
                    std::mem::take(&mut self.routing),
                )));
                self.history_indices.len() - 1
            }
            Some(position) => position.saturating_sub(1),
        };
        self.restore_history(next_position);
    }

    pub(super) fn history_next(&mut self) {
        let Some(position) = self.history_position else {
            return;
        };
        if position + 1 >= self.history_indices.len() {
            if let Some(draft) = self.history_draft.take() {
                (self.buffer, self.undo, self.routing) = *draft;
            }
            self.stop_history();
        } else {
            self.restore_history(position + 1);
        }
    }

    pub(super) fn restore_history(&mut self, position: usize) {
        let Some(entry) = self
            .history_indices
            .get(position)
            .and_then(|index| self.history.get(*index))
        else {
            return;
        };
        self.undo = editing::Undo::default();
        self.routing = Routing::default();
        self.buffer.replace_with(&entry.editor_text(self.mode));
        self.history_position = Some(position);
        self.recalled_mode = Some(entry.mode);
        self.completion = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_history_can_be_recalled_from_non_empty_draft() {
        let history = vec![HistoryEntry {
            text: "git status".to_string(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::SingleLine,
        }];
        let mut editor = UnifiedEditor::command(&history);
        editor.buffer.replace_with("draft");

        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        assert_eq!(editor.buffer.text(), "git status");
        editor.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(editor.buffer.text(), "draft");
    }

    #[test]
    fn recalled_single_line_history_is_immediately_editable() {
        let history = vec![HistoryEntry {
            text: "git status".to_string(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::SingleLine,
        }];
        let mut editor = UnifiedEditor::command(&history);
        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        editor.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(editor.buffer.text(), "git statusx");
        assert!(editor.history_position.is_some());
        assert!(!editor.history_is_browsing());
    }

    #[test]
    fn recalled_multiline_history_reopens_unified_multiline_editor() {
        let history = vec![HistoryEntry {
            text: "echo one\necho two".to_string(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::MultiLineShell,
        }];
        let mut editor = UnifiedEditor::command(&history);
        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            EditorOutcome::OpenMultiline(EditorMode::Shell, "echo one\necho two".to_string())
        );
    }

    #[test]
    fn recalled_multiline_history_renders_command_hint_and_hidden_cursor() {
        let history = vec![HistoryEntry {
            text: "line one\nline two".to_string(),
            kind: HistoryKind::Agent,
            mode: HistoryMode::MultiLineAsk,
        }];
        let mut editor = UnifiedEditor::command(&history);
        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        let prompt = Prompt::new(Some(std::path::Path::new("demo")));
        let (lines, cursor) = editor.render_lines(&prompt);

        assert!(lines[0].prefix.ends_with(" demo> "));
        assert_eq!(lines[0].text, "/ask");
        assert!(lines[1].text.contains(input::MULTILINE_SUBMIT_COMMAND));
        assert_eq!(lines[2].prefix, input::DEFAULT_COMMAND_CONTINUATION_PROMPT);
        assert_eq!(lines[2].text, "line one");
        assert_eq!(cursor.line, 3);
        assert!(editor.history_is_browsing());
    }

    #[test]
    fn plain_arrow_reopens_recalled_multiline_special_editor() {
        let history = vec![HistoryEntry {
            text: "echo one\necho two".to_string(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::MultiLineShell,
        }];
        let mut editor = UnifiedEditor::command(&history);
        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
            EditorOutcome::OpenMultiline(EditorMode::Shell, "echo one\necho two".to_string())
        );
    }

    #[test]
    fn multiline_editor_history_is_preview_until_enter() {
        let history = vec![HistoryEntry {
            text: "previous question".to_string(),
            kind: HistoryKind::Agent,
            mode: HistoryMode::SingleLine,
        }];
        let mut editor = UnifiedEditor::ask(None, &history);
        editor.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));

        assert!(editor.history_is_browsing());
        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            EditorOutcome::Changed
        );
        assert_eq!(editor.buffer.text(), "previous question");
        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            EditorOutcome::Changed
        );
        assert!(!editor.history_is_browsing());
    }

    #[test]
    fn api_key_editor_masks_rendered_text_but_submits_original() {
        let mut editor = UnifiedEditor::api_key(ApiKeyKind::OpenRouter);
        editor.buffer.replace_with("secret");
        let (lines, _) = editor.render_lines(&Prompt::new(None));

        assert_eq!(lines[0].text, "******");
        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            EditorOutcome::Submit(EditorSubmission {
                kind: EditorMode::ApiKey(ApiKeyKind::OpenRouter),
                text: "secret".to_string(),
            })
        );
    }

    #[test]
    fn api_key_paste_discards_line_breaks() {
        let mut editor = UnifiedEditor::api_key(ApiKeyKind::OpenRouter);

        editor.handle_event(Event::Paste("first\r\nsecond\n".to_string()));

        assert_eq!(editor.buffer.text(), "firstsecond");
        assert_eq!(editor.buffer.lines.len(), 1);
    }

    #[test]
    fn multiline_ctrl_d_submits_without_end_marker() {
        let mut editor = UnifiedEditor::shell(None, &[]);
        editor.buffer.replace_with("echo one\necho two");

        assert_eq!(
            editor.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            EditorOutcome::Submit(EditorSubmission {
                kind: EditorMode::Shell,
                text: "echo one\necho two".to_string(),
            })
        );
    }
}
