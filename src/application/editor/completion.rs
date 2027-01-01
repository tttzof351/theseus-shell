//! Tab completion runs off the event loop with an immutable snapshot of the
//! shell. Only the editor that requested a result can apply it.
mod dynamic;
mod local;
mod sources;
mod spec;
mod token;

use super::{EditorBuffer, EditorMode, UnifiedEditor};
use crate::{
    agent::config::CompletionSettings,
    application::{
        Application, Interaction,
        ansi::{byte_offset, is_plain_text_key, style_notice},
        picker::truncate_for_width,
    },
    shell::command_routing::ShellCommands,
    terminal_renderer::RenderLine,
};
use crossterm::event::{KeyCode, KeyEvent};
use sources::Matches;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use token::Token;
use tokio::sync::oneshot;

struct Request {
    token: Token,
    cwd: PathBuf,
    settings: CompletionSettings,
    shell: ShellCommands,
    history_db: Option<PathBuf>,
    reply: oneshot::Sender<Matches>,
}

#[derive(Default)]
pub(in crate::application) struct Service {
    worker: Option<mpsc::SyncSender<Request>>,
    pending: Option<Pending>,
}

struct Pending {
    rx: oneshot::Receiver<Matches>,
    cwd: PathBuf,
    mode: EditorMode,
    line: String,
    cursor: crate::terminal_renderer::VirtualCursor,
    reverse: bool,
    started: Instant,
}

impl Service {
    pub(in crate::application) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    fn send(&mut self, req: Request, workspace: &crate::workspace::Workspace) -> bool {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Request>(1);
            let lease = workspace.clone();
            let worker = std::thread::Builder::new()
                .name("completion".into())
                .spawn(move || {
                    let _lease = lease;
                    let mut registry = spec::Registry::default();
                    let mut cache = dynamic::Cache::default();
                    for mut req in rx {
                        if req.reply.is_closed() {
                            continue;
                        }
                        let result = Matches::find(&mut req, &mut registry, &mut cache);
                        let _ = req.reply.send(result);
                    }
                });
            if worker.is_err() {
                return false;
            }
            self.worker = Some(tx);
        }
        self.worker.as_ref().unwrap().try_send(req).is_ok()
    }
}

impl Application {
    /// Called before normal editing, including editing during an agent request.
    pub(in crate::application) fn completion_key(&mut self, key: KeyEvent) -> bool {
        let tab = matches!(key.code, KeyCode::Tab | KeyCode::BackTab);
        if self.completions.waiting() {
            if tab {
                return true;
            }
            self.completions.pending = None;
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                return true;
            }
        }
        let Interaction::Editor(editor) = &mut self.interaction else {
            return false;
        };
        if editor.completion.is_some()
            && is_plain_text_key(key)
            && let KeyCode::Char(ch) = key.code
            && !ch.is_control()
            && !ch.is_whitespace()
            && editor.narrow_matches(ch)
        {
            return true;
        }
        if editor.menu_key(key.code) {
            return true;
        }
        if !tab {
            return false;
        }
        let settings = &self.config.shell_settings.completion;
        if !settings.enabled || editor.history_is_browsing() || editor.mode.config_field() {
            return true;
        }
        // Tab owns the resulting draft. Do not overlay a different history
        // suffix on the item the user just chose.
        editor.suggestion_hidden = true;
        editor.undo.typing = false;
        let cursor = editor.buffer.cursor;
        let line = editor.buffer.current_line();
        let Some(token) = Token::parse(line, cursor.char_offset, editor.mode, cursor.line == 0)
        else {
            return true;
        };
        let cwd = self
            .working_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        let (reply, rx) = oneshot::channel();
        let mut settings = settings.clone();
        self.workspace.resolve(&mut settings.spec_dirs);
        let req = Request {
            token,
            cwd: cwd.clone(),
            settings,
            shell: self.shell_commands.clone(),
            history_db: self.history.database_path().map(PathBuf::from),
            reply,
        };
        if self.completions.send(req, &self.workspace) {
            self.completions.pending = Some(Pending {
                rx,
                cwd,
                mode: editor.mode,
                line: line.to_owned(),
                cursor,
                reverse: key.code == KeyCode::BackTab,
                started: Instant::now(),
            });
        }
        true
    }

    pub(in crate::application) fn poll_completion(&mut self) -> bool {
        let Some(pending) = self.completions.pending.as_mut() else {
            return false;
        };
        // Slow filesystems must not keep the UI polling indefinitely.
        if pending.started.elapsed() > Duration::from_secs(2) {
            self.completions.pending = None;
            return false;
        }
        let result = match pending.rx.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => return false,
            other => other,
        };
        let pending = self.completions.pending.take().unwrap();
        let Ok(result) = result else { return false };
        let Interaction::Editor(editor) = &mut self.interaction else {
            return false;
        };
        if editor.mode != pending.mode
            || editor.buffer.cursor != pending.cursor
            || editor.buffer.current_line() != pending.line
            || self
                .working_dir
                .as_ref()
                .is_some_and(|dir| *dir != pending.cwd)
        {
            return false;
        }
        if let Some(warning) = result.warning {
            let text = truncate_for_width(&warning.replace(char::is_control, " "), 180);
            self.append_text(&format!("Completion: {text}\n"));
        }
        if let Interaction::Editor(editor) = &mut self.interaction
            && !result.items.is_empty()
        {
            editor.show_matches(result.items, pending.reverse, result.filter);
        }
        true
    }

    pub(in crate::application) fn cancel_pending_completion(&mut self) {
        self.completions.pending = None;
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Filter {
    #[default]
    Prefix,
    Fuzzy,
    Directory,
}

impl Filter {
    fn render(self, token: &Token, value: &str) -> String {
        match self {
            Self::Directory => token.render_directory(value),
            _ => token.render(value),
        }
    }
}

#[derive(Debug, Clone)]
pub(in crate::application) struct Menu {
    token: Token,
    original: EditorBuffer,
    items: Vec<(String, String)>,
    selected: usize,
    filter: Filter,
}

impl UnifiedEditor {
    fn show_matches(&mut self, items: Vec<(String, String)>, reverse: bool, filter: Filter) {
        let cursor = self.buffer.cursor;
        let line = self.buffer.current_line();
        let Some(mut token) = Token::parse(line, cursor.char_offset, self.mode, cursor.line == 0)
        else {
            return;
        };
        let original = self.buffer.clone();
        if items.len() == 1 {
            self.buffer.cursor.char_offset = token.end;
            self.buffer
                .replace_before_cursor(token.start, &filter.render(&token, &items[0].0));
            if original.lines != self.buffer.lines {
                self.undo.push(original);
            }
            return;
        }
        let selected = if reverse { items.len() - 1 } else { 0 };
        let mut common = items[0].0.as_str();
        for (name, _) in &items[1..] {
            let len = common
                .chars()
                .zip(name.chars())
                .take_while(|(a, b)| a == b)
                .count();
            common = &common[..byte_offset(common, len)];
        }
        if common.starts_with(&token.prefix)
            && common.len() > token.prefix.len()
            && cursor.char_offset == token.end
        {
            self.buffer
                .replace_before_cursor(token.start, &token.render_prefix(common));
            token.end = self.buffer.cursor.char_offset;
            token.prefix = common.to_owned();
        }
        self.completion = Some(Box::new(Menu {
            token,
            original,
            items,
            selected,
            filter,
        }));
    }

    // Filter the existing list locally. Typing never starts another process.
    fn narrow_matches(&mut self, ch: char) -> bool {
        let Some(menu) = &mut self.completion else {
            return false;
        };
        if self.buffer.cursor.char_offset != menu.token.end {
            return false;
        }
        let mut prefix = menu.token.prefix.clone();
        prefix.push(ch);
        let exact = menu.filter != Filter::Fuzzy
            || menu.items.iter().any(|(name, _)| name.starts_with(&prefix));
        let matches = |(name, _): &(String, String)| {
            if menu.filter == Filter::Directory {
                std::path::Path::new(name)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with(&prefix))
            } else if exact {
                name.starts_with(&prefix)
            } else {
                sources::fuzzy(name, &prefix)
            }
        };
        if !menu.items.iter().any(matches) {
            return false;
        }
        menu.items.retain(matches);
        menu.selected = 0;
        menu.token.prefix = prefix;
        let rendered = menu.token.render_prefix(&menu.token.prefix);
        self.buffer
            .replace_before_cursor(menu.token.start, &rendered);
        menu.token.end = self.buffer.cursor.char_offset;
        true
    }

    fn menu_key(&mut self, key: KeyCode) -> bool {
        let Some(menu) = &mut self.completion else {
            return false;
        };
        let count = menu.items.len();
        // Filtering can leave a single match in an open menu.
        let key = match key {
            KeyCode::Tab | KeyCode::BackTab if count == 1 => KeyCode::Enter,
            other => other,
        };
        match key {
            KeyCode::Tab | KeyCode::Down => menu.selected = (menu.selected + 1) % count,
            KeyCode::BackTab | KeyCode::Up => menu.selected = (menu.selected + count - 1) % count,
            KeyCode::Esc => self.buffer = self.completion.take().unwrap().original,
            KeyCode::Enter => {
                self.buffer.cursor.char_offset = menu.token.end;
                self.buffer.replace_before_cursor(
                    menu.token.start,
                    &menu
                        .filter
                        .render(&menu.token, &menu.items[menu.selected].0),
                );
                self.finish_completion();
            }
            _ => {
                self.finish_completion();
                return false;
            }
        }
        true
    }

    // Common prefix, filtering and acceptance form a single edit.
    pub(super) fn finish_completion(&mut self) {
        if let Some(menu) = self.completion.take()
            && menu.original.lines != self.buffer.lines
        {
            self.undo.push(menu.original);
        }
    }

    pub(in crate::application) fn append_completions(
        &self,
        lines: &mut Vec<RenderLine>,
        width: usize,
        rows: usize,
    ) {
        let Some(menu) = &self.completion else { return };
        let start = (menu.selected + 1).saturating_sub(rows);
        for (i, (value, detail)) in menu.items.iter().enumerate().skip(start).take(rows) {
            let marker = if i == menu.selected { ">" } else { " " };
            let mut text = format!("{marker} {value}");
            if !detail.is_empty() {
                text.push_str(" — ");
                text.push_str(detail);
            }
            let mut line = RenderLine::plain(truncate_for_width(&text, width));
            if i == menu.selected {
                style_notice(&mut line);
            }
            lines.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn choices() -> Vec<(String, String)> {
        ["checkout", "cherry-pick"]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect()
    }

    #[test]
    fn tab_accepts_a_filtered_match_without_touching_the_next_argument() {
        for key in [KeyCode::Tab, KeyCode::BackTab] {
            let mut editor = UnifiedEditor::command(&[]);
            editor.buffer.replace_with("git che -- tail");
            editor.buffer.cursor.char_offset = "git che".len();
            editor.show_matches(choices(), false, Filter::Fuzzy);
            assert!(editor.narrow_matches('c'));
            assert!(editor.menu_key(key));
            assert_eq!(editor.buffer.text(), "git checkout -- tail");
            assert_eq!(editor.buffer.cursor.char_offset, "git checkout".len());
            assert!(editor.completion.is_none());
            editor.undo_edit();
            assert_eq!(editor.buffer.text(), "git che -- tail");
            assert_eq!(editor.buffer.cursor.char_offset, "git che".len());
        }
    }

    #[test]
    fn common_prefix_and_cancel_preserve_adjacent_arguments() {
        let mut editor = UnifiedEditor::command(&[]);
        editor.handle_paste("echo 猫 | git c -- tail");
        editor.buffer.cursor.char_offset = "echo 猫 | git c".chars().count();
        let original = editor.buffer.clone();
        editor.show_matches(choices(), false, Filter::Fuzzy);
        assert_eq!(editor.buffer.text(), "echo 猫 | git che -- tail");
        assert!(editor.narrow_matches('c'));
        assert_eq!(editor.completion.as_ref().unwrap().items.len(), 1);
        assert_eq!(editor.buffer.text(), "echo 猫 | git chec -- tail");
        assert!(editor.menu_key(KeyCode::Esc));
        assert_eq!(editor.buffer, original);
        editor.show_matches(choices(), true, Filter::Fuzzy);
        assert!(editor.menu_key(KeyCode::Enter));
        assert_eq!(editor.buffer.text(), "echo 猫 | git cherry-pick -- tail");
        editor.buffer.cursor.char_offset = "echo 猫 | git che".chars().count();
        editor.show_matches(choices(), false, Filter::Fuzzy);
        editor.menu_key(KeyCode::Enter);
        assert_eq!(editor.buffer.text(), "echo 猫 | git checkout -- tail");
        editor.undo_edit();
        assert_eq!(editor.buffer.text(), "echo 猫 | git cherry-pick -- tail");
        editor.undo_edit();
        assert_eq!(editor.buffer, original);
        editor.undo_edit();
        assert!(editor.buffer.is_empty(), "Esc must not add an undo step");
    }

    #[test]
    fn fuzzy_menu_does_not_rewrite_typed_text_before_acceptance() {
        let mut editor = UnifiedEditor::command(&[]);
        editor.buffer.replace_with("npm run db");
        let names = ["dev:build", "dev:bundle"].map(|s| (s.to_string(), String::new()));
        editor.show_matches(names.into(), false, Filter::Fuzzy);
        assert_eq!(editor.buffer.text(), "npm run db");
        assert!(editor.narrow_matches('n'));
        assert!(editor.menu_key(KeyCode::Tab));
        assert_eq!(editor.buffer.text(), "npm run dev:bundle");
        editor.undo_edit();
        assert_eq!(editor.buffer.text(), "npm run db");
    }
}
