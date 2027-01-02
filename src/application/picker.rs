//! Searchable selection lists used by history, configuration, skills and resume.

use super::ansi::{char_len, is_plain_text_key};
use crate::terminal_renderer::{CellStyle, RenderLine, VirtualCursor, display_width};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone)]
pub(super) struct PickerItem {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputField {
    Name,
    ModelId,
}

#[derive(Debug, Clone)]
pub(super) struct PickerState {
    pub(super) title: String,
    pub(super) query: String,
    pub(super) items: Vec<PickerItem>,
    pub(super) filtered: Vec<usize>,
    pub(super) selected: usize,
    pub(super) searchable: bool,
    page_size: usize,
    wrap_details: bool,
    custom_id: bool,
    input_field: Option<InputField>,
    history_terms: Option<Vec<String>>,
}

impl PickerState {
    pub(super) fn new(title: impl Into<String>, items: Vec<PickerItem>, searchable: bool) -> Self {
        let filtered = (0..items.len()).collect();
        Self {
            title: title.into(),
            query: String::new(),
            items,
            filtered,
            selected: 0,
            searchable,
            page_size: 10,
            wrap_details: false,
            custom_id: false,
            input_field: None,
            history_terms: None,
        }
    }

    pub(super) fn with_history(mut self, terms: Vec<String>, query: &str) -> Self {
        self.history_terms = Some(terms);
        self.query = query.replace(char::is_control, " ");
        self.refresh();
        self
    }

    pub(super) fn name_field(title: &str) -> Self {
        let mut picker = Self::new(title, vec![], true).with_custom_id(true);
        picker.input_field = Some(InputField::Name);
        picker
    }

    pub(super) fn manual_model(title: &str, saved: Option<&str>, marker: &str) -> Self {
        let items = saved
            .into_iter()
            .map(|id| PickerItem {
                id: id.into(),
                label: format!("{id}{marker}"),
                detail: String::new(),
            })
            .collect();
        let mut picker = Self::new(title, items, true).with_custom_id(true);
        picker.input_field = Some(InputField::ModelId);
        picker
    }

    pub(super) fn with_custom_id(mut self, enabled: bool) -> Self {
        self.custom_id = enabled;
        self
    }

    pub(super) fn custom_id(&self, query: &str) -> Option<String> {
        let id = query.trim();
        (self.custom_id
            && !id.is_empty()
            && !id.chars().any(|c| c.is_whitespace() || c.is_control()))
        .then(|| id.to_owned())
    }

    pub(super) fn with_wrapped_details(mut self) -> Self {
        self.wrap_details = true;
        self
    }

    pub(super) fn with_selected_id(mut self, id: Option<&str>) -> Self {
        if let Some(id) = id
            && let Some(position) = self
                .filtered
                .iter()
                .position(|index| self.items[*index].id == id)
        {
            self.selected = position;
        }
        self
    }

    pub(super) fn selected_item(&self) -> Option<&PickerItem> {
        self.filtered
            .get(self.selected)
            .and_then(|index| self.items.get(*index))
    }

    pub(super) fn move_by(&mut self, amount: isize) {
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        self.selected = self
            .selected
            .saturating_add_signed(amount)
            .min(self.filtered.len() - 1);
    }

    pub(super) fn refresh(&mut self) {
        if let Some(terms) = &self.history_terms {
            self.filtered = super::history::search::matches(terms, &self.query);
            self.selected = 0;
            return;
        }
        // Manual fields accept the literal input. A saved model is offered
        // only on an empty line, even if the new ID is a prefix of it.
        if self.input_field.is_some() {
            self.filtered = if self.query.trim().is_empty() {
                (0..self.items.len()).collect()
            } else {
                Vec::new()
            };
            self.selected = 0;
            return;
        }
        let terms = self
            .query
            .split_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        self.filtered = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let haystack =
                    format!("{} {} {}", item.id, item.label, item.detail).to_ascii_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .map(|(index, _)| index)
            .collect();
        self.selected = 0;
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> PickerOutcome {
        if key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return PickerOutcome::Cancel;
        }
        match key.code {
            KeyCode::Char('r')
                if self.history_terms.is_some() && key.modifiers == KeyModifiers::CONTROL =>
            {
                self.move_by(1)
            }
            KeyCode::Char('u')
                if self.history_terms.is_some() && key.modifiers == KeyModifiers::CONTROL =>
            {
                self.query.clear();
                self.refresh();
            }
            KeyCode::Up => self.move_by(-1),
            KeyCode::Down => self.move_by(1),
            KeyCode::PageUp => self.move_by(-(self.page_size as isize)),
            KeyCode::PageDown => self.move_by(self.page_size as isize),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.filtered.len().saturating_sub(1),
            KeyCode::Enter => {
                return self
                    .selected_item()
                    .map(|item| item.id.clone())
                    .or_else(|| self.custom_id(&self.query))
                    .map(PickerOutcome::Submit)
                    .unwrap_or(PickerOutcome::Changed);
            }
            KeyCode::Backspace if self.searchable => {
                self.query.pop();
                self.refresh();
            }
            KeyCode::Char(ch) if self.searchable && is_plain_text_key(key) => {
                self.query.push(ch);
                self.refresh();
            }
            _ => return PickerOutcome::Unchanged,
        }
        PickerOutcome::Changed
    }

    /// The single-line picker and any group labels share the same scroll position.
    pub(super) fn visible_range(&self, capacity: usize) -> std::ops::Range<usize> {
        let rows = capacity.max(1).min(self.filtered.len());
        let top = self
            .selected
            .saturating_sub(rows / 2)
            .min(self.filtered.len() - rows);
        top..top + rows
    }

    pub(super) fn render_lines(
        &mut self,
        viewport_rows: usize,
        width: usize,
    ) -> (Vec<RenderLine>, VirtualCursor, bool) {
        let mut lines = vec![RenderLine::plain(truncate_for_width(&self.title, width))];
        if self.searchable {
            let prompt = match self.input_field {
                Some(InputField::Name) => "Name: ",
                Some(InputField::ModelId) => "Model ID: ",
                None if self.custom_id => "Search or enter model ID: ",
                None => "Search: ",
            };
            let available = width.saturating_sub(char_len(prompt));
            let query = if self.history_terms.is_some() {
                // Keep newly typed characters visible for long and multiline drafts.
                let mut remaining = available;
                let mut start = self.query.len();
                for (offset, ch) in self.query.char_indices().rev() {
                    let Some(rest) = remaining.checked_sub(display_width(ch)) else {
                        break;
                    };
                    remaining = rest;
                    start = offset;
                }
                self.query[start..].to_owned()
            } else {
                truncate_for_width(&self.query, available)
            };
            lines.push(RenderLine::new(prompt, query));
        }
        let capacity = viewport_rows.max(1);
        if self.input_field == Some(InputField::Name) {
            lines.push(RenderLine::plain("Enter: continue · Esc/Ctrl+C: cancel"));
            return frame(lines);
        }
        if self.filtered.is_empty() {
            let message = if self.custom_id(&self.query).is_some() {
                "> Use custom model ID"
            } else if self.custom_id && self.items.is_empty() {
                "  Enter the full model ID"
            } else {
                "  No matches"
            };
            lines.push(RenderLine::plain(message));
        } else if self.wrap_details {
            self.render_wrapped_items(&mut lines, capacity, width);
            if self.page_size < self.filtered.len() {
                let title = format!(
                    "{} ({}/{})",
                    self.title,
                    self.selected + 1,
                    self.filtered.len()
                );
                lines[0] = RenderLine::plain(truncate_for_width(&title, width));
            }
        } else {
            let visible = self.visible_range(capacity);
            self.page_size = visible.len();
            for position in visible {
                let item = &self.items[self.filtered[position]];
                let marker = if position == self.selected {
                    "> "
                } else {
                    "  "
                };
                if self.history_terms.is_some() && !item.detail.is_empty() && width >= 36 {
                    // Keep the exit status visible even when the command is long.
                    let detail = truncate_for_width(&item.detail, width.saturating_sub(24));
                    let budget = width - 4 - detail.chars().map(display_width).sum::<usize>();
                    let label = truncate_for_width(&item.label, budget);
                    let pad = budget - label.chars().map(display_width).sum::<usize>();
                    lines.push(RenderLine::plain(format!(
                        "{marker}{label}  {:pad$}{detail}",
                        ""
                    )));
                    continue;
                }
                let detail = if item.detail.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", item.detail)
                };
                lines.push(RenderLine::plain(truncate_for_width(
                    &format!("{marker}{}{detail}", item.label),
                    width,
                )));
            }
        }
        let footer = if self.history_terms.is_some() {
            "Enter: insert · Esc/Ctrl+C: cancel"
        } else {
            "Enter: select · Esc/Ctrl+C: cancel"
        };
        lines.push(RenderLine::plain(truncate_for_width(footer, width)));
        frame(lines)
    }

    fn render_wrapped_items(&mut self, lines: &mut Vec<RenderLine>, capacity: usize, width: usize) {
        // Lay out the selection first, then fill the space around it with
        // neighbours. Never leave a neighbour's label without its description.
        let selected =
            self.items[self.filtered[self.selected]].wrapped_lines(true, width, capacity);
        let mut remaining = capacity - selected.len();
        let mut above = Vec::new();
        let mut below = Vec::new();
        let mut top = self.selected;
        let mut end = self.selected + 1;
        while remaining >= 2 && (top > 0 || end < self.filtered.len()) {
            let (position, side) =
                if end == self.filtered.len() || (top > 0 && above.len() <= below.len()) {
                    top -= 1;
                    (top, &mut above)
                } else {
                    end += 1;
                    (end - 1, &mut below)
                };
            let item = &self.items[self.filtered[position]];
            // One label and up to two preview lines for unselected items.
            let block = item.wrapped_lines(false, width, remaining.min(3));
            remaining -= block.len();
            side.push(block);
        }
        self.page_size = end - top;
        lines.extend(above.into_iter().rev().flatten());
        lines.extend(selected);
        lines.extend(below.into_iter().flatten());
    }
}

impl PickerItem {
    fn wrapped_lines(&self, selected: bool, width: usize, rows: usize) -> Vec<RenderLine> {
        let marker = if selected { "> " } else { "  " };
        let mut lines = vec![RenderLine::plain(truncate_for_width(
            &format!("{marker}{}", self.label),
            width,
        ))];
        const INDENT: &str = "    ";
        let columns = width.saturating_sub(INDENT.len());
        let mut rest = self.detail.trim();
        while !rest.is_empty() && lines.len() < rows && columns >= 2 {
            let text = if lines.len() + 1 == rows {
                truncate_for_width(rest, columns)
            } else {
                let (text, tail) = split_line(rest, columns);
                rest = tail.trim_start();
                text.to_owned()
            };
            let mut line = RenderLine::plain(format!("{INDENT}{text}"));
            if !selected {
                line.style_range(
                    0,
                    char_len(&line.text),
                    CellStyle {
                        dim: true,
                        ..Default::default()
                    },
                );
            }
            lines.push(line);
        }
        lines
    }
}

pub(super) fn frame(lines: Vec<RenderLine>) -> (Vec<RenderLine>, VirtualCursor, bool) {
    // The virtual cursor doubles as the viewport anchor. Keep it on the
    // last picker row so a picker opened near the bottom of a long
    // transcript remains fully visible.
    let cursor_line = lines.len().saturating_sub(1);
    let cursor = VirtualCursor {
        line: cursor_line,
        char_offset: char_len(&lines[cursor_line].text),
    };
    (lines, cursor, false)
}

fn split_line(text: &str, columns: usize) -> (&str, &str) {
    let end = fitting_prefix(text, columns);
    if end == text.len() || text[end..].starts_with(' ') {
        return text.split_at(end);
    }
    // Break inside a word only when the word itself exceeds the row width.
    text.split_at(text[..end].rfind(' ').unwrap_or(end))
}

pub(super) fn fitting_prefix(text: &str, mut columns: usize) -> usize {
    for (index, ch) in text.char_indices() {
        let width = display_width(ch);
        if width > columns {
            return index;
        }
        columns -= width;
    }
    text.len()
}

pub(super) fn truncate_for_width(text: &str, width: usize) -> String {
    if fitting_prefix(text, width) == text.len() {
        return text.to_string();
    }
    if width <= 3 {
        return ".".repeat(width);
    }
    format!("{}...", &text[..fitting_prefix(text, width - 3)])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PickerOutcome {
    Changed,
    Submit(String),
    Cancel,
    Unchanged,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_model_uses_exact_input_even_if_it_matches_the_saved_id_prefix() {
        let mut picker = PickerState::manual_model("Custom", Some("model-large"), " (saved)");
        assert_eq!(picker.selected_item().unwrap().id, "model-large");
        picker.query = "model".into();
        picker.refresh();
        assert!(picker.selected_item().is_none());
        assert_eq!(
            picker.handle_key(KeyCode::Enter.into()),
            PickerOutcome::Submit("model".into())
        );
        picker.query.clear();
        picker.refresh();
        assert_eq!(
            picker.handle_key(KeyCode::Enter.into()),
            PickerOutcome::Submit("model-large".into())
        );
    }

    #[test]
    fn wrapped_details_reflow_at_word_and_terminal_cell_boundaries() {
        let item = PickerItem {
            id: "one".into(),
            label: "One".into(),
            detail: "Привет 界界界界 тест".into(),
        };
        let lines = item.wrapped_lines(true, 10, 8);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            ["> One", "    Привет", "    界界界", "    界", "    тест"]
        );
        assert_eq!(item.wrapped_lines(true, 40, 8).len(), 2);
        let clipped = item.wrapped_lines(true, 10, 3);
        assert_eq!(clipped[2].text, "    界...");
    }

    #[test]
    fn wrapped_picker_pages_by_visible_items_and_keeps_selection_on_resize() {
        let items = (0..12)
            .map(|i| PickerItem {
                id: i.to_string(),
                label: format!("Skill {i}"),
                detail: "A short description".into(),
            })
            .collect();
        let mut picker = PickerState::new("Skills", items, true).with_wrapped_details();
        let (lines, ..) = picker.render_lines(8, 40);
        assert_eq!(lines[0].text, "Skills (1/12)");
        picker.handle_key(KeyCode::PageDown.into());
        assert_eq!(picker.selected, 4);
        let (lines, ..) = picker.render_lines(3, 16);
        assert_eq!(lines[2].text, "> Skill 4");
        assert_eq!(lines[3].text, "    A short");
        assert_eq!(lines[4].text, "    description");
        picker.handle_key(KeyCode::End.into());
        let (lines, ..) = picker.render_lines(8, 40);
        assert_eq!(lines[8].text, "> Skill 11");
        assert_eq!(
            picker.handle_key(KeyCode::Enter.into()),
            PickerOutcome::Submit("11".into())
        );
    }

    #[test]
    fn picker_anchors_viewport_after_its_last_row() {
        let mut picker = PickerState::new(
            "Choose",
            vec![
                PickerItem {
                    id: "one".to_string(),
                    label: "One".to_string(),
                    detail: String::new(),
                },
                PickerItem {
                    id: "two".to_string(),
                    label: "Two".to_string(),
                    detail: String::new(),
                },
            ],
            false,
        );
        let (lines, cursor, visible) = picker.render_lines(10, 80);

        assert_eq!(cursor.line, lines.len() - 1);
        assert!(!visible);
    }
}
