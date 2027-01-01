//! Only the renderer and explicit acceptance see the suggested suffix.
use super::{EditorMode, UnifiedEditor, char_len};
use crate::{
    application::{Application, Interaction},
    commands::parse_slash_command,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl Application {
    pub(in crate::application) fn suggestion(&self) -> Option<&str> {
        let Interaction::Editor(editor) = &self.interaction else {
            return None;
        };
        if !self.config.shell_settings.autosuggestions || self.completions.waiting() {
            return None;
        }
        editor.suggestion(&self.history.suggestions)
    }

    pub(in crate::application) fn suggestion_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(
            (key.code, key.modifiers),
            (KeyCode::Right, KeyModifiers::NONE | KeyModifiers::ALT)
                | (KeyCode::Esc, KeyModifiers::NONE)
        ) {
            return false;
        }
        let Some(suffix) = self.suggestion() else {
            return false;
        };
        let accepted = match key.code {
            KeyCode::Esc => None,
            _ if key.modifiers == KeyModifiers::ALT => Some(next_word(suffix).to_owned()),
            _ => Some(suffix.to_owned()),
        };
        let Interaction::Editor(editor) = &mut self.interaction else {
            return false;
        };
        if let Some(text) = accepted {
            editor.checkpoint();
            editor
                .buffer
                .replace_before_cursor(editor.buffer.cursor.char_offset, &text);
        } else {
            editor.suggestion_hidden = true;
        }
        true
    }
}

impl UnifiedEditor {
    fn suggestion<'a>(&self, candidates: &'a [String]) -> Option<&'a str> {
        if self.mode != EditorMode::Command
            || self.routing.forced_agent()
            || self.suggestion_hidden
            || self.history_position.is_some()
            || self.buffer.lines.len() != 1
            || self.completion.is_some()
        {
            return None;
        }
        let typed = self.buffer.current_line();
        if typed.is_empty()
            || self.buffer.cursor.char_offset != char_len(typed)
            || parse_slash_command(typed).is_some()
        {
            return None;
        }
        candidates.iter().find_map(|command| {
            command
                .strip_prefix(typed)
                .filter(|suffix| !suffix.is_empty())
        })
    }
}

fn next_word(suffix: &str) -> &str {
    let word = suffix.trim_start();
    let end = word.find(char::is_whitespace).unwrap_or(word.len());
    &suffix[..suffix.len() - word.len() + end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::editor::ApiKeyKind;

    #[test]
    fn only_suggest_at_end_of_single_line_command() {
        let candidates = vec!["echo привет".to_owned(), "/ask secret".to_owned()];
        let mut cmd = UnifiedEditor::command(&[]);
        for text in ["", "echo привет", "/ask", "echo\n", "echo\nпривет"] {
            cmd.buffer.replace_with(text);
            assert_eq!(cmd.suggestion(&candidates), None);
        }
        cmd.buffer.replace_with("echo п");
        assert_eq!(cmd.suggestion(&candidates), Some("ривет"));
        cmd.buffer.move_left();
        assert_eq!(cmd.suggestion(&candidates), None);
        cmd.buffer.move_end();
        cmd.history_position = Some(0);
        assert_eq!(cmd.suggestion(&candidates), None);
        for mut other in [
            UnifiedEditor::shell(None, &[]),
            UnifiedEditor::ask(None, &[]),
            UnifiedEditor::api_key(ApiKeyKind::OpenRouter),
        ] {
            other.buffer.replace_with("ech");
            assert_eq!(other.suggestion(&candidates), None);
        }
    }

    #[test]
    fn next_word_includes_leading_space_and_preserves_unicode() {
        assert_eq!(next_word("  📁资料 next"), "  📁资料");
        assert_eq!(next_word("ривет мир"), "ривет");
        assert_eq!(next_word(" --locked"), " --locked");
    }
}
