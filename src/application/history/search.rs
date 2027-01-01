//! History uses a fixed metadata snapshot. Only explicit output searches scan
//! saved output, on a cancellable worker. Previews never enter the transcript.
use super::{
    Application, EditorMode, HistoryEntry, HistoryKind, HistoryMode, Interaction,
    store::{Run, Store, history_directory},
    viewer::Viewer,
};
use crate::application::{
    editor::{EditorOutcome, UnifiedEditor},
    picker::{PickerItem, PickerOutcome, PickerState, truncate_for_width},
};
use crate::terminal_renderer::{RenderLine, TerminalSize, VirtualCursor};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::{
    collections::HashSet,
    io,
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

pub(in crate::application) struct Browser {
    picker: PickerState,
    runs: Vec<Run>,
    mode: EditorMode,
    compact: bool,
    local: bool,
    cwd: Option<String>,
    include_bash: bool,
    output: bool,
    database: Option<PathBuf>,
    search: Option<Scan>,
    preview: Option<Viewer>,
    confirm: Option<i64>,
    notice: Option<&'static str>,
}

type Matches = Vec<usize>;
// Dropping the receiver cancels the previous query, including on Esc.
enum Scan {
    Waiting(Instant, Vec<(usize, i64)>),
    Reading(oneshot::Receiver<rusqlite::Result<Matches>>),
}

impl Application {
    pub(in crate::application) fn open_history_search(&mut self, query: Option<&str>) -> bool {
        let Interaction::Editor(editor) = &self.interaction else {
            return false;
        };
        let mode = editor.mode;
        if mode.config_field()
            || self
                .active_operation
                .as_ref()
                .is_some_and(|op| !op.ran_agent)
        {
            return false;
        }
        let compact = query.is_none();
        let query = query
            .map(str::to_owned)
            .unwrap_or_else(|| editor.buffer.text());
        self.sync_multiline_draft();
        let mut runs = self
            .history
            .access(|store| store.runs())
            .unwrap_or_else(|| {
                self.history
                    .entries
                    .iter()
                    .rev()
                    .cloned()
                    .map(Run::memory)
                    .collect()
            });
        runs.retain(|run| mode.accepts_history(run.entry.kind));
        let mut browser = Browser {
            picker: history_picker(&runs, &query, mode),
            runs,
            mode,
            compact,
            local: false,
            cwd: self.working_dir.as_deref().and_then(history_directory),
            include_bash: false,
            output: false,
            database: self.history.database_path().map(PathBuf::from),
            search: None,
            preview: None,
            confirm: None,
            notice: None,
        };
        browser.filter();
        let previous = std::mem::replace(
            &mut self.interaction,
            Interaction::History(Box::new(browser)),
        );
        if let Interaction::Editor(editor) = previous {
            self.saved_picker_draft = Some(editor);
        }
        true
    }

    pub(in crate::application) fn history_key(&mut self, key: KeyEvent) -> io::Result<bool> {
        let Interaction::History(browser) = &mut self.interaction else {
            return Ok(false);
        };
        if let Some(id) = browser.confirm.take() {
            if key.code == KeyCode::Char('y') && key.modifiers.is_empty() {
                let Some(store) = &self.history.store else {
                    return Ok(true);
                };
                match store.delete(id) {
                    Ok(deleted) => {
                        if self
                            .last_shell_command
                            .as_ref()
                            .is_some_and(|c| c.history_id == Some(id))
                        {
                            self.last_shell_command = None;
                        }
                        self.history.refresh(self.working_dir.as_deref());
                        if let Some(editor) = &mut self.saved_picker_draft
                            && !editor.history_is_browsing()
                        {
                            editor.set_history(&self.history.entries);
                        }
                        browser.remove(id);
                        if !deleted {
                            browser.notice = Some("Entry no longer available");
                        }
                    }
                    Err(_) => browser.notice = Some("Could not delete history entry"),
                }
            }
            return Ok(true);
        }
        match browser.key(key, self.history.store.as_ref()) {
            PickerOutcome::Submit(id) => self.close_history_search(id.parse().ok()),
            PickerOutcome::Cancel => self.close_history_search(None),
            PickerOutcome::Changed => Ok(true),
            PickerOutcome::Unchanged => Ok(false),
        }
    }

    pub(in crate::application) fn close_history_search(
        &mut self,
        selected: Option<usize>,
    ) -> io::Result<bool> {
        let Some(mut editor) = self.saved_picker_draft.take() else {
            return Ok(false);
        };
        let mut outcome = EditorOutcome::Changed;
        if let Interaction::History(browser) = &self.interaction
            && let Some(run) = selected.and_then(|i| browser.runs.get(i))
        {
            outcome = insert(&mut editor, &run.entry);
        }
        self.interaction = Interaction::Editor(editor);
        self.finish_editor_outcome(outcome)
    }
}

impl Browser {
    fn selected(&self) -> Option<&Run> {
        self.picker
            .filtered
            .get(self.picker.selected)
            .map(|&i| &self.runs[i])
    }

    fn remove(&mut self, id: i64) {
        let position = self.picker.selected;
        let index = self.picker.filtered[position];
        debug_assert_eq!(self.runs[index].id, Some(id));
        self.runs.remove(index);
        // Removing a duplicate can expose the previous run in compact mode.
        let mut picker = history_picker(&self.runs, &self.picker.query, self.mode);
        if self.output {
            // The other matches did not change. Keep the selection without another scan.
            picker.filtered = std::mem::take(&mut self.picker.filtered);
            picker.filtered.remove(position);
            for i in &mut picker.filtered {
                if *i > index {
                    *i -= 1;
                }
            }
            self.picker = picker;
        } else {
            self.picker = picker;
            self.filter();
        }
        self.picker.selected = position.min(self.picker.filtered.len().saturating_sub(1));
    }

    fn key(&mut self, key: KeyEvent, store: Option<&Store>) -> PickerOutcome {
        if let Some(view) = &mut self.preview {
            if view.key(key) {
                self.preview = None;
            }
            return PickerOutcome::Changed;
        }
        self.notice = None;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        match (key.code, ctrl) {
            (KeyCode::Char('o'), true) => self.show_output(store),
            (KeyCode::Enter, _) if self.selected().is_some_and(|r| r.agent) => {
                self.show_output(store)
            }
            (KeyCode::Delete, _) | (KeyCode::Char('d'), true) => {
                if let Some(run) = self.selected() {
                    if run.running {
                        self.notice = Some("Running commands cannot be deleted");
                    } else if let Some(id) = run.id {
                        self.confirm = Some(id);
                    } else {
                        self.notice = Some("Saved history unavailable");
                    }
                }
            }
            (KeyCode::Char('a'), true) => {
                self.include_bash = !self.include_bash;
                self.refresh();
            }
            (KeyCode::Char('l'), true) => {
                self.local = !self.local;
                self.refresh();
            }
            (KeyCode::Char('f'), true) => {
                self.output = !self.output;
                self.refresh();
            }
            (KeyCode::Backspace, _) | (KeyCode::Char('u'), true)
                if self.picker.query.is_empty() => {}
            _ => {
                let before = self.picker.query.len();
                let result = self.picker.handle_key(key);
                if before != self.picker.query.len() {
                    self.filter();
                }
                return result;
            }
        }
        PickerOutcome::Changed
    }

    fn show_output(&mut self, store: Option<&Store>) {
        if let Some(run) = self.selected() {
            self.preview = Some(Viewer::new(
                run,
                store,
                self.output.then_some(self.picker.query.trim()),
            ));
        }
    }

    pub(in crate::application) fn paste(&mut self, text: &str) {
        if self.confirm.is_none() && self.preview.is_none() {
            self.picker
                .query
                .push_str(&text.replace(char::is_control, " "));
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        self.picker.refresh();
        self.filter();
    }

    fn filter(&mut self) {
        self.search = None;
        self.notice = None;
        self.picker.selected = 0;
        let mut seen = HashSet::new();
        if self.output {
            self.picker.filtered = (0..self.runs.len()).collect();
        }
        self.picker.filtered.retain(|&i| {
            let run = &self.runs[i];
            (!run.agent || self.include_bash)
                && (!self.local || (self.cwd.is_some() && run.cwd == self.cwd))
                && if self.output {
                    run.saved
                } else {
                    !self.compact || seen.insert((&run.entry, run.agent))
                }
        });
        if self.output && !self.picker.query.trim().is_empty() && !self.picker.filtered.is_empty() {
            self.search = Some(Scan::Waiting(
                Instant::now(),
                self.picker
                    .filtered
                    .drain(..)
                    .filter_map(|i| self.runs[i].id.map(|id| (i, id)))
                    .collect(),
            ));
        }
    }

    pub(in crate::application) fn pending(&self) -> bool {
        self.search.is_some()
    }

    pub(in crate::application) fn poll(&mut self, workspace: &crate::workspace::Workspace) -> bool {
        let Some(scan) = self.search.as_mut() else {
            return false;
        };
        match scan {
            Scan::Waiting(start, candidates) => {
                if start.elapsed() < Duration::from_millis(100) {
                    return false;
                }
                let Some(path) = self.database.clone() else {
                    self.search = None;
                    return true;
                };
                let query = self.picker.query.trim().to_lowercase();
                let candidates = std::mem::take(candidates);
                let (tx, rx) = oneshot::channel();
                let lease = workspace.clone();
                let spawned = std::thread::Builder::new()
                    .name("history-search".into())
                    .spawn(move || {
                        let _lease = lease;
                        let hits = super::store::output_matches(&path, &query, candidates, || {
                            tx.is_closed()
                        });
                        let _ = tx.send(hits);
                    });
                if spawned.is_ok() {
                    self.search = Some(Scan::Reading(rx));
                    return false;
                }
                self.notice = Some("Output search unavailable");
            }
            Scan::Reading(rx) => match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return false,
                Ok(Ok(indices)) => self.picker.filtered = indices,
                _ => self.notice = Some("Output search unavailable"),
            },
        }
        self.search = None;
        true
    }

    pub(in crate::application) fn render(
        &mut self,
        size: TerminalSize,
    ) -> (Vec<RenderLine>, VirtualCursor, bool) {
        if let Some(view) = &mut self.preview {
            return view.render(size);
        }
        let width = size.width;
        let rows = size.height.saturating_sub(6).min(16);
        let (mut lines, _, _) = self.picker.render_lines(rows, width);
        lines.pop();
        let scope = if self.local {
            "current dir"
        } else {
            "all dirs"
        };
        let source = if self.include_bash {
            "user + bash"
        } else {
            "user"
        };
        let title = format!(
            "{} · {} · {scope} · {source}",
            self.picker.title,
            self.picker.filtered.len()
        );
        lines[0] = RenderLine::plain(truncate_for_width(&title, width));
        if self.output {
            lines[1] = RenderLine::new("Output: ", std::mem::take(&mut lines[1].text));
        }
        if self.pending() {
            lines[2] = RenderLine::plain(truncate_for_width("  Searching saved output…", width));
        }
        let enter = if self.selected().is_some_and(|r| r.agent) {
            "output"
        } else {
            "insert"
        };
        let action = format!("Enter: {enter} · Ctrl+O: output · Del/Ctrl+D: delete · Esc: cancel");
        let find = if self.output { "input" } else { "output" };
        let dir = if self.local {
            "all dirs"
        } else {
            "current dir"
        };
        let bash = if self.include_bash {
            "hide bash"
        } else {
            "include bash"
        };
        let filters = format!("Ctrl+F: search {find} · Ctrl+L: {dir} · Ctrl+A: {bash}");
        lines.push(RenderLine::plain(truncate_for_width(&action, width)));
        let footer = if let Some(id) = self.confirm {
            format!("Delete #{id} and its saved output? [y/N]")
        } else if let Some(msg) = self.notice {
            msg.to_owned()
        } else {
            filters
        };
        lines.push(RenderLine::plain(truncate_for_width(&footer, width)));
        crate::application::picker::frame(lines)
    }
}

impl Run {
    pub(super) fn summary(&self) -> String {
        let mut fields = Vec::new();
        if self.running {
            fields.push("running".into());
        }
        if let Some(code) = self.code {
            fields.push(if code == 0 {
                "✓".into()
            } else {
                format!("✗ {code}")
            });
        }
        if let Some(ms) = self.duration {
            fields.push(if ms < 1000 {
                format!("{ms}ms")
            } else {
                format!("{:.1}s", ms as f64 / 1000.0)
            });
        }
        if let Some(time) = &self.time {
            fields.push(time.clone());
        }
        fields.join(" · ")
    }
}

fn history_picker(entries: &[Run], query: &str, mode: EditorMode) -> PickerState {
    let title = match mode {
        EditorMode::Ask => "Agent history",
        EditorMode::Shell => "Shell history",
        _ => "Command history",
    };
    let mut terms = Vec::with_capacity(entries.len());
    let items = entries
        .iter()
        .enumerate()
        .map(|(i, run)| {
            let entry = &run.entry;
            let kind = match entry.kind {
                HistoryKind::Agent => "agent",
                HistoryKind::Shell if run.agent => "bash",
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
                detail: run.summary(),
            }
        })
        .collect();
    PickerState::new(title, items, true).with_history(terms, query)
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
    fn long_commands_keep_exit_status_visible() {
        let mut run = Run::memory(HistoryEntry {
            text: "echo 猫".repeat(30),
            kind: HistoryKind::Shell,
            mode: HistoryMode::SingleLine,
        });
        run.code = Some(127);
        run.duration = Some(2345);
        run.time = Some("01-01 08:30".into());
        let mut picker = history_picker(&[run], "", EditorMode::Command);
        for width in [40, 80] {
            let (lines, _, _) = picker.render_lines(1, width);
            let row = &lines[2].text;
            assert!(row.starts_with("> [shell] echo"));
            assert!(row.contains("✗ 127"));
            assert_eq!(
                row.chars()
                    .map(crate::terminal_renderer::display_width)
                    .sum::<usize>(),
                width
            );
        }
    }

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
        let runs = entries.clone().map(Run::memory);
        let mut picker = history_picker(&runs, "ябЛО", EditorMode::Command);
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
