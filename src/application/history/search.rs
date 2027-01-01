//! A fixed snapshot per search. Filtering never touches SQLite or the live draft.
use super::{Application, EditorMode, HistoryEntry, HistoryKind, HistoryMode, Interaction};
use crate::application::{
    editor::{EditorOutcome, UnifiedEditor},
    picker::{PickerItem, PickerState},
};
use std::io;

impl Application {
    pub(in crate::application) fn open_history_search(&mut self, query: Option<&str>) -> bool {
        let Interaction::Editor(editor) = &self.interaction else {
            return false;
        };
        let mode = editor.mode;
        if matches!(mode, EditorMode::ApiKey(_)) || self.active_operation.is_some() {
            return false;
        }
        let query = query
            .map(str::to_owned)
            .unwrap_or_else(|| editor.buffer.text());
        self.sync_multiline_draft();
        let mut entries = self
            .history
            .access(|store| store.search_entries())
            .unwrap_or_else(|| self.history.entries.iter().rev().cloned().collect());
        entries.retain(|entry| mode.accepts_history(entry.kind));
        let picker = history_picker(&entries, &query, mode);
        let previous =
            std::mem::replace(&mut self.interaction, Interaction::History(picker, entries));
        if let Interaction::Editor(editor) = previous {
            self.saved_picker_draft = Some(editor);
        }
        true
    }

    pub(in crate::application) fn close_history_search(
        &mut self,
        selected: Option<usize>,
    ) -> io::Result<bool> {
        let Some(mut editor) = self.saved_picker_draft.take() else {
            return Ok(false);
        };
        let mut outcome = EditorOutcome::Changed;
        if let Interaction::History(_, entries) = &self.interaction
            && let Some(entry) = selected.and_then(|i| entries.get(i))
        {
            outcome = insert(&mut editor, entry);
        }
        self.interaction = Interaction::Editor(editor);
        self.finish_editor_outcome(outcome)
    }
}

fn insert(editor: &mut UnifiedEditor, entry: &HistoryEntry) -> EditorOutcome {
    if editor.mode == EditorMode::Command {
        match entry.mode {
            HistoryMode::MultiLineAsk => {
                return EditorOutcome::OpenMultiline(EditorMode::Ask, entry.text.clone());
            }
            HistoryMode::MultiLineShell => {
                return EditorOutcome::OpenMultiline(EditorMode::Shell, entry.text.clone());
            }
            _ => {}
        }
    }
    editor.stop_history();
    editor.routing = Default::default();
    editor.prepare_edit();
    let text = entry.editor_text(editor.mode);
    if editor.buffer.text() != text {
        editor.checkpoint();
    }
    editor.buffer.replace_with(&text);
    EditorOutcome::Changed
}

fn history_picker(entries: &[HistoryEntry], query: &str, mode: EditorMode) -> PickerState {
    let title = match mode {
        EditorMode::Ask => "Agent history",
        EditorMode::Shell => "Shell history",
        _ => "Command history",
    };
    let mut terms = Vec::with_capacity(entries.len());
    let items = entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let kind = match entry.kind {
                HistoryKind::Agent => "agent",
                HistoryKind::Shell => "shell",
                HistoryKind::Special => "theseus",
            };
            let text = entry.editor_text(mode);
            let plain = text.replace(char::is_control, " ");
            terms.push(plain.to_lowercase());
            let preview = text.replace('\n', " ↵ ").replace(char::is_control, " ");
            PickerItem {
                id: i.to_string(),
                label: format!("[{kind}] {preview}"),
                detail: String::new(),
            }
        })
        .collect();
    PickerState::new(title, items, true).with_history(terms, query)
}

// Inputs are newest first. Each bucket retains recency without a sort.
pub(in crate::application) fn matches(terms: &[String], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..terms.len()).collect();
    }
    let mut groups: [Vec<usize>; 4] = Default::default();
    for (i, text) in terms.iter().enumerate() {
        let rank = if *text == query {
            0
        } else if text.starts_with(&query) {
            1
        } else if text.contains(&query) {
            2
        } else {
            let mut chars = text.chars();
            if !query.chars().all(|wanted| chars.any(|c| c == wanted)) {
                continue;
            }
            3
        };
        groups[rank].push(i);
    }
    groups.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn matches_prefer_exact_then_prefix_then_substring_then_subsequence() {
        let terms = ["git commit", "echo gc", "gc new", "gc old", "gc", "git"].map(String::from);
        assert_eq!(matches(&terms, "GC"), [4, 2, 3, 1, 0]);
        assert_eq!(matches(&terms, ""), [0, 1, 2, 3, 4, 5]);
        assert_eq!(matches(&terms, "cg"), [1]);
    }

    #[test]
    fn full_text_search_preserves_selection_on_resize_and_restores_ask_prefix() {
        let entries = [
            HistoryEntry {
                text: "Длинный текст ".repeat(30) + "\nЯблоко",
                kind: HistoryKind::Agent,
                mode: HistoryMode::MultiLineAsk,
            },
            HistoryEntry {
                text: "Яблоко".into(),
                kind: HistoryKind::Agent,
                mode: HistoryMode::SingleLineAsk,
            },
        ];
        let mut picker = history_picker(&entries, "ябЛО", EditorMode::Command);
        assert_eq!(picker.filtered, [0, 1]);
        picker.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        for width in [80, 25, 64] {
            let (lines, _, _) = picker.render_lines(1, width);
            assert!(lines[2].text.starts_with("> [agent] /ask"));
            assert_eq!(picker.selected_item().unwrap().id, "1");
        }
        let mut editor = UnifiedEditor::command(&[]);
        assert_eq!(insert(&mut editor, &entries[1]), EditorOutcome::Changed);
        assert_eq!(editor.buffer.text(), "/ask Яблоко");
        let mut ask = UnifiedEditor::ask(None, &[]);
        insert(&mut ask, &entries[1]);
        assert_eq!(ask.buffer.text(), "Яблоко");
    }
}
