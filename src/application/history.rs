//! Persisted command history and live multiline drafts.
use super::{Application, Interaction, editor::EditorMode};
use crate::{agent::HistorySettings, commands::parse_slash_command, input};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
};

pub(super) mod search;
mod store;
mod viewer;
pub(super) use store::ranked_directories;
use store::{Snapshot, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub(super) enum HistoryKind {
    Shell,
    Agent,
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub(super) enum HistoryMode {
    SingleLine,
    SingleLineAsk,
    SingleLineShell,
    MultiLineAsk,
    MultiLineShell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub(super) struct HistoryEntry {
    pub(super) text: String,
    pub(super) kind: HistoryKind,
    pub(super) mode: HistoryMode,
}

impl HistoryEntry {
    pub(super) fn editor_text(&self, mode: EditorMode) -> std::borrow::Cow<'_, str> {
        match (mode, self.mode) {
            (EditorMode::Command, HistoryMode::SingleLineAsk) => {
                format!("/ask {}", self.text).into()
            }
            (EditorMode::Command, HistoryMode::SingleLineShell) => {
                format!("/shell {}", self.text).into()
            }
            _ => self.text.as_str().into(),
        }
    }
}

pub(super) struct History {
    store: Option<Store>,
    pub entries: Vec<HistoryEntry>,
    pub suggestions: Vec<String>,
    draft: Option<HistoryEntry>,
    memory_commands: VecDeque<String>,
}

impl History {
    pub fn open(home: Option<PathBuf>, cwd: Option<&Path>, limits: HistorySettings) -> Self {
        let dir = home.as_deref().map(crate::common::persist::directory);
        let store = dir
            .as_deref()
            .and_then(|dir| match Store::open(dir, limits) {
                Ok(store) => Some(store),
                Err(error) => {
                    eprintln!("History unavailable, using memory for this session: {error}");
                    None
                }
            });
        let mut result = Self {
            store,
            entries: vec![],
            suggestions: vec![],
            draft: None,
            memory_commands: VecDeque::new(),
        };
        if !result.refresh(cwd)
            && let Some(dir) = dir
        {
            result.entries = load_history(&dir.join("history_command_v2.json")).unwrap_or_default();
            result.memory_commands = result
                .entries
                .iter()
                .rev()
                .filter(|e| e.kind == HistoryKind::Shell)
                .take(store::RECALL_LIMIT)
                .map(|e| e.text.clone())
                .collect();
        }
        result
    }

    pub fn set_limits(&mut self, limits: HistorySettings, cwd: Option<&Path>) {
        if self.access(|store| store.set_limits(limits)).is_some() {
            self.refresh(cwd);
        }
    }

    fn access<T>(&mut self, f: impl FnOnce(&mut Store) -> rusqlite::Result<T>) -> Option<T> {
        match f(self.store.as_mut()?) {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("History unavailable, using memory for this session: {error}");
                self.store = None;
                None
            }
        }
    }

    pub fn database_path(&self) -> Option<&Path> {
        self.store.as_ref()?.database_path()
    }

    pub fn visit(&mut self, cwd: &Path) {
        if let Some(store) = &mut self.store
            && let Err(error) = store.visit(cwd)
        {
            eprintln!("Could not record directory visit: {error}");
        }
    }

    pub fn argument_commands(&mut self) -> Vec<String> {
        self.access(|store| store.argument_commands())
            .unwrap_or_else(|| self.memory_commands.iter().cloned().collect())
    }

    pub fn refresh(&mut self, cwd: Option<&Path>) -> bool {
        let Some(Snapshot {
            entries,
            suggestions,
        }) = self.access(|store| store.snapshot(cwd))
        else {
            // A failed refresh after cd must not reuse the previous directory's commands.
            self.suggestions.clear();
            return false;
        };
        self.entries = entries;
        self.suggestions = suggestions;
        true
    }

    fn remember(&mut self, entry: HistoryEntry) {
        self.entries.retain(|old| old != &entry);
        self.entries.push(entry);
    }

    pub fn cancel(&mut self) {
        if let Some(entry) = self.draft.take() {
            self.access(Store::cancel);
            self.remember(entry);
        }
    }

    pub fn finish(&mut self, code: Option<i32>) {
        self.access(|store| store.finish(code, false, None));
    }
}

pub(super) fn headless_shell_history(
    home: &Path,
    cwd: &Path,
    save: bool,
    limits: HistorySettings,
) -> Option<crate::common::shell_history::History> {
    let store = Store::open(&crate::common::persist::directory(home), limits).ok()?;
    store.shell_history(cwd, save)
}

impl Application {
    pub(super) fn shell_history(&self) -> Option<crate::common::shell_history::History> {
        if !self.config.shell_history_enabled() {
            return None;
        }
        self.history.store.as_ref()?.shell_history(
            self.working_dir.as_deref()?,
            self.config.shell_settings.save_command_output,
        )
    }

    pub(super) fn finish_shell_history(
        &mut self,
        code: Option<i32>,
        output: &crate::common::shell_history::Output,
    ) -> Option<i64> {
        let shared = self.config.shell_history_enabled();
        let saved = (shared && self.config.shell_settings.save_command_output).then_some(output);
        self.history
            .access(|store| store.finish(code, shared, saved))
            .flatten()
    }

    pub(super) fn sync_multiline_draft(&mut self) {
        let Some((kind, mode)) = self.active_draft else {
            return;
        };
        let Interaction::Editor(editor) = &self.interaction else {
            return;
        };
        if !matches!(editor.mode, EditorMode::Ask | EditorMode::Shell)
            || editor.history_is_browsing()
        {
            return;
        }
        let text = multiline_history_text(&editor.buffer.text()).to_string();
        let entry = HistoryEntry { text, kind, mode };
        if self.history.draft.as_ref() != Some(&entry) {
            self.history.access(|store| store.edit(&entry));
            self.history.draft = (!entry.text.is_empty()).then_some(entry);
        }
    }

    pub(super) fn store_special_history_if_needed(&mut self, input: &str) {
        if parse_slash_command(input).is_some() {
            self.store_special_history(input);
        }
    }

    pub(super) fn store_special_history(&mut self, input: &str) {
        self.store_history(HistoryEntry {
            text: input.to_string(),
            kind: HistoryKind::Special,
            mode: HistoryMode::SingleLine,
        });
    }

    pub(super) fn store_history(&mut self, mut entry: HistoryEntry) {
        entry.text = entry.text.trim().to_string();
        if entry.text.is_empty() {
            return;
        }
        if self
            .history
            .access(|store| store.record(&entry, self.working_dir.as_deref()))
            .is_none()
            && entry.kind == HistoryKind::Shell
        {
            self.history.memory_commands.push_front(entry.text.clone());
            self.history.memory_commands.truncate(store::RECALL_LIMIT);
        }
        self.history.draft = None;
        self.history.remember(entry);
    }
}

pub(super) fn load_history(path: &Path) -> io::Result<Vec<HistoryEntry>> {
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let history: Vec<HistoryEntry> =
        serde_json::from_str(&fs::read_to_string(path)?).map_err(io::Error::other)?;
    Ok(normalize_history(history))
}

fn multiline_history_text(text: &str) -> &str {
    let text = text.trim();
    let (body, last_line) = text.rsplit_once('\n').unwrap_or(("", text));
    if last_line.trim() == input::MULTILINE_SUBMIT_COMMAND {
        body.trim()
    } else {
        text
    }
}

fn normalize_history(history: Vec<HistoryEntry>) -> Vec<HistoryEntry> {
    let mut history = history
        .into_iter()
        .filter_map(|mut entry| {
            entry.text = match entry.mode {
                HistoryMode::MultiLineAsk | HistoryMode::MultiLineShell => {
                    multiline_history_text(&entry.text).to_string()
                }
                _ => entry.text.trim().to_string(),
            };
            (!entry.text.is_empty()).then_some(entry)
        })
        .collect::<Vec<_>>();
    let mut seen = HashSet::with_capacity(history.len());
    history.reverse();
    history.retain(|entry| seen.insert(entry.clone()));
    history.reverse();
    history
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_history_normalization_keeps_latest_trimmed_duplicate() {
        let shell = |text: &str| HistoryEntry {
            text: text.to_string(),
            kind: HistoryKind::Shell,
            mode: HistoryMode::SingleLine,
        };

        let normalized = normalize_history(vec![
            shell(" first "),
            shell("second"),
            shell("first"),
            shell("  "),
        ]);

        assert_eq!(normalized, vec![shell("second"), shell("first")]);
    }

    #[test]
    fn multiline_history_normalization_removes_legacy_submit_markers_and_duplicates() {
        for (kind, mode) in [
            (HistoryKind::Agent, HistoryMode::MultiLineAsk),
            (HistoryKind::Shell, HistoryMode::MultiLineShell),
        ] {
            let entry = |text: &str| HistoryEntry {
                text: text.into(),
                kind,
                mode,
            };
            assert_eq!(
                normalize_history(vec![
                    entry("first\n\nsecond\n /end \n"),
                    entry("another"),
                    entry("first\n\nsecond"),
                    entry("/end"),
                ]),
                vec![entry("another"), entry("first\n\nsecond")]
            );
            for text in [
                "explain /end",
                "/end\nmore text",
                "echo /end",
                "question\n/en",
            ] {
                assert_eq!(normalize_history(vec![entry(text)]), vec![entry(text)]);
            }
        }
        let entry = HistoryEntry {
            text: "/end".into(),
            kind: HistoryKind::Agent,
            mode: HistoryMode::SingleLineAsk,
        };
        assert_eq!(normalize_history(vec![entry.clone()]), vec![entry]);
    }
}
