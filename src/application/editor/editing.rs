//! Undo and cut text are local to a single draft, never persisted.
use super::{EditorBuffer, EditorMode, UnifiedEditor};
use std::collections::VecDeque;

#[derive(Debug, Default, Clone)]
pub(super) struct Undo {
    steps: VecDeque<EditorBuffer>,
    bytes: usize,
    pub(super) typing: bool,
}

fn size(buffer: &EditorBuffer) -> usize {
    buffer.lines.iter().map(String::len).sum::<usize>()
        + buffer.lines.len() * std::mem::size_of::<String>()
}

impl Undo {
    // Keep the latest edit reversible even for one unusually large paste.
    pub(super) fn push(&mut self, before: EditorBuffer) {
        self.typing = false;
        self.bytes += size(&before);
        self.steps.push_back(before);
        while self.steps.len() > 100 || (self.bytes > 4 * 1024 * 1024 && self.steps.len() > 1) {
            self.bytes -= size(&self.steps.pop_front().unwrap());
        }
    }

    fn pop(&mut self) -> Option<EditorBuffer> {
        let before = self.steps.pop_back()?;
        self.bytes -= size(&before);
        Some(before)
    }
}

impl UnifiedEditor {
    pub(in crate::application) fn checkpoint(&mut self) {
        if !matches!(self.mode, EditorMode::ApiKey(_)) {
            self.undo.push(self.buffer.clone());
        }
    }

    pub(in crate::application) fn split_line(&mut self) {
        self.stop_history();
        self.checkpoint();
        self.buffer.split_line();
    }

    pub(super) fn undo_edit(&mut self) {
        if let Some(buffer) = self.undo.pop() {
            self.buffer = buffer;
            // Don't visually replace the removed suffix with a gray suggestion.
            self.suggestion_hidden = true;
        }
    }

    pub(super) fn cut(&mut self, key: char) {
        let range = self.buffer.cut_range(key);
        if range.is_empty() {
            return;
        }
        self.prepare_edit();
        self.checkpoint();
        let removed = self.buffer.cut(range);
        if !matches!(self.mode, EditorMode::ApiKey(_)) {
            self.cut_text = removed;
        }
    }

    pub(in crate::application) fn insert_last_argument(
        &mut self,
        history: &mut crate::application::history::History,
    ) {
        if matches!(self.mode, EditorMode::ApiKey(_)) || self.history_is_browsing() {
            return;
        }
        let repeat = self.argument_cycle.is_some();
        let commands = self
            .argument_cycle
            .get_or_insert_with(|| Box::new(history.argument_commands().into_iter()));
        for command in commands {
            let Some(argument) = crate::shell::input_syntax::last_argument(&command) else {
                continue;
            };
            if argument
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                continue;
            }
            if repeat {
                // Every choice replaces the same range and shares one undo step.
                let Some(original) = self.undo.steps.back() else {
                    return;
                };
                self.buffer.clone_from(original);
            } else {
                self.stop_history();
                self.checkpoint();
            }
            if argument.contains('\n') {
                self.buffer.insert_text(argument);
            } else {
                self.buffer
                    .replace_before_cursor(self.buffer.cursor.char_offset, argument);
            }
            self.suggestion_hidden = true;
            return;
        }
    }

    pub(super) fn yank(&mut self) {
        if !self.cut_text.is_empty() {
            self.prepare_edit();
            self.checkpoint();
            self.buffer.insert_text(&self.cut_text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::{
        editor::ApiKeyKind,
        history::{HistoryEntry, HistoryKind, HistoryMode},
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(editor: &mut UnifiedEditor, code: KeyCode) {
        editor.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn ctrl(editor: &mut UnifiedEditor, ch: char) {
        editor.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL));
    }

    #[test]
    fn typing_groups_stop_at_navigation_and_deletion() {
        let mut editor = UnifiedEditor::command(String::new(), &[]);
        for ch in "abc".chars() {
            key(&mut editor, KeyCode::Char(ch));
        }
        key(&mut editor, KeyCode::Left);
        key(&mut editor, KeyCode::Char('猫'));
        key(&mut editor, KeyCode::Delete);
        assert_eq!(editor.buffer.text(), "ab猫");
        ctrl(&mut editor, '_');
        assert_eq!(editor.buffer.text(), "ab猫c");
        ctrl(&mut editor, '_');
        assert_eq!(editor.buffer.text(), "abc");
        assert_eq!(editor.buffer.cursor.char_offset, 2);
        ctrl(&mut editor, '_');
        assert!(editor.buffer.is_empty());
    }

    #[test]
    fn word_movement_and_cut_agree_on_paths_quotes_and_spaces() {
        for (prefix, component) in [
            ("cd /tmp/", "два\\ слова/"),
            ("cd /", "tmp"),
            ("cd ", "/"),
            ("echo ", "'a b'  "),
            ("cat ", "\"目录 文档\""),
            ("cd \"My Projects/", "тест 1"),
        ] {
            let text = format!("{prefix}{component}");
            let mut editor = UnifiedEditor::shell(Some(text.clone()), &[]);
            editor.buffer.move_word_left();
            assert_eq!(editor.buffer.cursor.char_offset, prefix.chars().count());
            editor.buffer.move_word_right();
            assert_eq!(editor.buffer.cursor.char_offset, text.chars().count());
            ctrl(&mut editor, 'w');
            assert_eq!(editor.buffer.text(), prefix);
            ctrl(&mut editor, 'y');
            assert_eq!(editor.buffer.text(), text);
            ctrl(&mut editor, '_');
            assert_eq!(editor.buffer.text(), prefix);
            ctrl(&mut editor, '_');
            assert_eq!(editor.buffer.text(), text);
        }
    }

    #[test]
    fn multiline_edits_stay_on_the_current_line_and_noops_do_not_replace_the_cut() {
        let mut editor = UnifiedEditor::ask(Some("abc\n你好".into()), &[]);
        ctrl(&mut editor, 'a');
        ctrl(&mut editor, 'k');
        ctrl(&mut editor, 'w');
        ctrl(&mut editor, 'u');
        ctrl(&mut editor, 'k');
        assert_eq!(editor.buffer.text(), "abc\n");
        key(&mut editor, KeyCode::Backspace);
        assert_eq!(editor.buffer.text(), "abc");
        ctrl(&mut editor, '_');
        ctrl(&mut editor, 'y');
        assert_eq!(editor.buffer.text(), "abc\n你好");
        key(&mut editor, KeyCode::Enter);
        assert_eq!(editor.buffer.text(), "abc\n你好\n");
        ctrl(&mut editor, '_');
        assert_eq!(editor.buffer.text(), "abc\n你好");
    }

    #[test]
    fn history_navigation_keeps_the_drafts_undo_stack_separate() {
        let mut editor = UnifiedEditor::command(
            String::new(),
            &[HistoryEntry {
                text: "echo saved".into(),
                kind: HistoryKind::Shell,
                mode: HistoryMode::SingleLine,
            }],
        );
        editor.handle_paste("draft");
        key(&mut editor, KeyCode::Up);
        ctrl(&mut editor, 'w');
        ctrl(&mut editor, '_');
        ctrl(&mut editor, '_');
        assert_eq!(editor.buffer.text(), "echo saved");
        key(&mut editor, KeyCode::Down);
        assert_eq!(editor.buffer.text(), "draft");
        ctrl(&mut editor, '_');
        assert!(editor.buffer.is_empty());
        key(&mut editor, KeyCode::Up);
        editor.handle_paste(" first\nsecond");
        assert_eq!(editor.buffer.text(), "echo saved first\nsecond");
        ctrl(&mut editor, '_');
        assert_eq!(editor.buffer.text(), "echo saved");
    }

    #[test]
    fn api_key_fields_do_not_keep_cut_or_undo_data() {
        let mut editor = UnifiedEditor::api_key(ApiKeyKind::OpenRouter);
        editor.handle_paste("secret");
        ctrl(&mut editor, 'u');
        ctrl(&mut editor, 'y');
        ctrl(&mut editor, '_');
        assert!(editor.buffer.is_empty());
        assert!(editor.cut_text.is_empty());
        assert!(editor.undo.steps.is_empty());
    }
}
