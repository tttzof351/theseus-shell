//! A read-only, terminal-safe view of one stored result.
use super::store::{Run, Store};
use crate::{
    application::picker::{fitting_prefix, frame, truncate_for_width},
    terminal_renderer::{RenderLine, TerminalSize, VirtualCursor},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::ops::Range;

pub(super) struct Viewer {
    title: String,
    command: String,
    cwd: Option<String>,
    text: String,
    rows: Vec<Range<usize>>,
    width: usize,
    top: usize,
    page: usize,
    target: usize,
}

impl Viewer {
    pub(super) fn new(run: &Run, store: Option<&Store>, query: Option<&str>) -> Self {
        let output = match (store, run.id) {
            (Some(db), Some(id)) if run.saved => db.output(id),
            _ => Ok(None),
        };
        let text = match output {
            Err(_) => "Could not read saved output".to_string(),
            Ok(None) => "No saved output".to_string(),
            Ok(Some(s)) if s.is_empty() => "(empty output)".to_string(),
            Ok(Some(s)) => s,
        };
        let id = run.id.map(|id| format!(" #{id}")).unwrap_or_default();
        let mut title = format!("Output{id}");
        let summary = run.summary();
        if !summary.is_empty() {
            title.push_str(" · ");
            title.push_str(&summary);
        }
        let mut view = Self::from_text(text, query);
        view.title = title;
        view.command = run
            .entry
            .text
            .replace('\n', " ↵ ")
            .replace(char::is_control, " ");
        view.cwd = run.cwd.as_ref().map(|s| s.replace(char::is_control, " "));
        view
    }

    fn from_text(text: String, query: Option<&str>) -> Self {
        let text = text.replace(|c: char| c.is_control() && c != '\n', " ");
        let target = query
            .filter(|q| !q.is_empty())
            .and_then(|q| {
                let q = q.to_lowercase();
                let mut offset = 0;
                for line in text.split_inclusive('\n') {
                    if let Some(index) = line.to_lowercase().find(&q) {
                        return Some(offset + index.min(line.len().saturating_sub(1)));
                    }
                    offset += line.len();
                }
                None
            })
            .unwrap_or_default();
        Self {
            title: String::new(),
            command: String::new(),
            cwd: None,
            text,
            rows: vec![],
            width: 0,
            top: 0,
            page: 1,
            target,
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Char('o' | 'c') if key.modifiers == KeyModifiers::CONTROL => return true,
            KeyCode::Home => self.top = 0,
            KeyCode::End => self.top = usize::MAX,
            KeyCode::Up => self.top = self.top.saturating_sub(1),
            KeyCode::Down => self.top = self.top.saturating_add(1),
            KeyCode::PageUp => self.top = self.top.saturating_sub(self.page),
            KeyCode::PageDown => self.top = self.top.saturating_add(self.page),
            _ => {}
        }
        self.top = self.top.min(self.rows.len().saturating_sub(self.page));
        false
    }

    fn wrap(&mut self, width: usize) {
        let width = width.max(2);
        if self.width == width {
            return;
        }
        let anchor = self.rows.get(self.top).map_or(self.target, |row| row.start);
        self.rows.clear();
        let mut start = 0;
        for line in self.text.split_terminator('\n') {
            let mut remaining = line;
            loop {
                let len = fitting_prefix(remaining, width);
                self.rows.push(start..start + len);
                start += len;
                remaining = &remaining[len..];
                if remaining.is_empty() {
                    break;
                }
            }
            start += 1;
        }
        self.top = self
            .rows
            .partition_point(|row| row.start <= anchor)
            .saturating_sub(1);
        self.width = width;
    }

    pub(super) fn render(&mut self, size: TerminalSize) -> (Vec<RenderLine>, VirtualCursor, bool) {
        let width = size.width;
        self.wrap(width);
        let mut lines = vec![RenderLine::plain(truncate_for_width(&self.title, width))];
        if size.height >= 5 {
            lines.push(RenderLine::plain(truncate_for_width(&self.command, width)));
        }
        if size.height >= 6
            && let Some(cwd) = &self.cwd
        {
            lines.push(RenderLine::plain(truncate_for_width(cwd, width)));
        }
        self.page = size.height.saturating_sub(lines.len() + 2).max(1);
        self.top = self.top.min(self.rows.len().saturating_sub(self.page));
        let end = (self.top + self.page).min(self.rows.len());
        for range in &self.rows[self.top..end] {
            lines.push(RenderLine::plain(&self.text[range.clone()]));
        }
        let footer = format!(
            "Esc: back · ↑↓ PgUp/PgDn Home/End · {}–{end}/{}",
            self.top + 1,
            self.rows.len()
        );
        lines.push(RenderLine::plain(truncate_for_width(&footer, width)));
        frame(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_scrolls_to_match_and_keeps_wrapped_unicode_visible_on_resize() {
        let mut view = Viewer::from_text(
            "one\ntwo\nthree\n猫猫猫猫ошибка\n\nlast\x1b[2J\n".into(),
            Some("ОШИБКА"),
        );
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let small = TerminalSize {
            width: 8,
            height: 6,
        };
        let (lines, _, cursor) = view.render(small);
        assert!(!cursor);
        assert_eq!(lines[2].text, "ошибка");
        assert_eq!(lines[3].text, "");
        let (lines, _, _) = view.render(TerminalSize {
            width: 30,
            height: 6,
        });
        assert_eq!(lines[2].text, "猫猫猫猫ошибка");
        view.key(key(KeyCode::End));
        let (lines, _, _) = view.render(small);
        assert_eq!(lines[3].text, "last [2J");
        view.key(key(KeyCode::Home));
        assert_eq!(view.render(small).0[2].text, "one");
        view.key(key(KeyCode::PageDown));
        assert_eq!(view.render(small).0[3].text, "猫猫猫猫");
        assert!(view.key(key(KeyCode::Esc)));
    }
}
