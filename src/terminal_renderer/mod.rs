//! Virtual-screen layout and physical terminal diff engine.

mod styles;
pub use styles::CellStyles;

pub(crate) mod managed;
mod publication;

use std::{
    io::{self, Write},
    sync::Arc,
};

use crossterm::{
    cursor::{Hide, MoveTo, Show},
    queue,
    style::Print,
    terminal::{Clear, ClearType, ScrollUp},
};
use unicode_width::UnicodeWidthChar;

const TERMINAL_TAB_STOP: usize = 8;

fn char_len(text: &str) -> usize {
    text.chars().count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualCursor {
    pub line: usize,
    pub char_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualScreen {
    pub ui: UiColors,
    pub lines: Vec<String>,
    pub prefixes: Vec<String>,
    pub line_styles: Vec<CellStyles>,
    pub prefix_styles: Vec<CellStyles>,
    pub cursor: VirtualCursor,
    pub cursor_visible: bool,
    pub dirty_from: usize,
}

impl VirtualScreen {
    pub fn new(prompt: &str) -> Self {
        Self {
            ui: UiColors::default(),
            lines: vec![String::new()],
            prefixes: vec![prompt.to_string()],
            line_styles: vec![CellStyles::default()],
            prefix_styles: vec![CellStyles::plain(char_len(prompt))],
            cursor: VirtualCursor {
                line: 0,
                char_offset: 0,
            },
            cursor_visible: true,
            dirty_from: 0,
        }
    }

    pub fn with_line(prompt: &str, text: impl Into<String>, char_offset: usize) -> Self {
        let text = text.into();
        let line_len = char_len(&text);
        let char_offset = char_offset.min(line_len);
        Self {
            ui: UiColors::default(),
            lines: vec![text],
            prefixes: vec![prompt.to_string()],
            line_styles: vec![CellStyles::plain(line_len)],
            prefix_styles: vec![CellStyles::plain(char_len(prompt))],
            cursor: VirtualCursor {
                line: 0,
                char_offset,
            },
            cursor_visible: true,
            dirty_from: 0,
        }
    }

    pub fn from_render_lines(
        lines: Vec<RenderLine>,
        cursor: VirtualCursor,
        cursor_visible: bool,
    ) -> Self {
        let mut prefixes = Vec::with_capacity(lines.len());
        let mut logical_lines = Vec::with_capacity(lines.len());
        let mut prefix_styles = Vec::with_capacity(lines.len());
        let mut line_styles = Vec::with_capacity(lines.len());
        for line in lines {
            prefixes.push(line.prefix);
            logical_lines.push(line.text);
            prefix_styles.push(line.prefix_styles);
            line_styles.push(line.styles);
        }
        Self {
            ui: UiColors::default(),
            lines: logical_lines,
            prefixes,
            line_styles,
            prefix_styles,
            cursor,
            cursor_visible,
            dirty_from: 0,
        }
    }

    pub fn truncate(&mut self, length: usize) {
        self.lines.truncate(length);
        self.prefixes.truncate(length);
        self.line_styles.truncate(length);
        self.prefix_styles.truncate(length);
        self.dirty_from = self.dirty_from.min(length);
    }

    pub fn push_render_line(&mut self, line: &RenderLine) {
        self.prefixes.push(line.prefix.clone());
        self.lines.push(line.text.clone());
        self.prefix_styles.push(line.prefix_styles.clone());
        self.line_styles.push(line.styles.clone());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderLine {
    pub prefix: String,
    pub text: String,
    pub prefix_styles: CellStyles,
    pub styles: CellStyles,
}

impl RenderLine {
    pub fn new(prefix: impl Into<String>, text: impl Into<String>) -> Self {
        let prefix = prefix.into();
        let text = text.into();
        Self {
            prefix_styles: CellStyles::plain(char_len(&prefix)),
            styles: CellStyles::plain(char_len(&text)),
            prefix,
            text,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self::new("", text)
    }

    pub fn styled(text: impl Into<String>, styles: impl Into<CellStyles>) -> Self {
        let text = text.into();
        let styles = styles.into();
        debug_assert_eq!(char_len(&text), styles.len());
        Self {
            prefix: String::new(),
            prefix_styles: CellStyles::default(),
            text,
            styles,
        }
    }

    pub fn style_range(&mut self, start: usize, end: usize, style: CellStyle) {
        self.styles.set_range(start..end, style);
    }

    /// Consume physical rows using exactly the same wrapping as the viewport.
    /// Return true if part of the line did not fit.
    pub(crate) fn truncate_to_rows(&mut self, width: usize, remaining: &mut usize) -> bool {
        debug_assert!(*remaining > 0);
        let mut layout = LayoutBuilder::measuring(width.max(1));
        layout.write_prompt(&self.prefix, &self.prefix_styles);
        layout.write_line_bounded(&self.text, None, &self.styles, *remaining);
        *remaining -= layout.row + 1;
        let end = layout.row_byte_ranges[layout.row].end;
        if end == self.text.len() {
            return false;
        }
        self.text.truncate(end);
        self.styles = self.styles.slice(0..layout.row_text_ranges[layout.row].end);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CellStyle {
    pub foreground: Option<TerminalColor>,
    /// Original Theseus accent, retained across theme previews. External ANSI
    /// output and explicit syntax colors leave this unset.
    pub ui_foreground: Option<TerminalColor>,
    pub background: Option<TerminalColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub reverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalColor {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl TerminalColor {
    const NAMED: &[(&str, Self)] = &[
        ("black", Self::Black),
        ("red", Self::Red),
        ("green", Self::Green),
        ("yellow", Self::Yellow),
        ("blue", Self::Blue),
        ("magenta", Self::Magenta),
        ("cyan", Self::Cyan),
        ("white", Self::White),
        ("bright-black", Self::BrightBlack),
        ("bright-red", Self::BrightRed),
        ("bright-green", Self::BrightGreen),
        ("bright-yellow", Self::BrightYellow),
        ("bright-blue", Self::BrightBlue),
        ("bright-magenta", Self::BrightMagenta),
        ("bright-cyan", Self::BrightCyan),
        ("bright-white", Self::BrightWhite),
        ("orange", Self::Indexed(208)),
    ];

    pub(crate) fn parse(value: &str) -> Option<Self> {
        if let Some(hex) = value.strip_prefix('#') {
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
            return Some(Self::Rgb(r, g, b));
        }
        Self::NAMED
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(value))
            .map(|(_, color)| *color)
    }

    pub(crate) fn literal(self) -> String {
        if let Self::Rgb(r, g, b) = self {
            return format!("#{r:02X}{g:02X}{b:02X}");
        }
        Self::NAMED
            .iter()
            .find(|(_, color)| *color == self)
            .expect("configured terminal color")
            .0
            .to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub width: usize,
    pub height: usize,
}

impl TerminalSize {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width: usize::from(width.max(1)),
            height: usize::from(height.max(1)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalPosition {
    pub row: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalCursor {
    pub position: PhysicalPosition,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PhysicalCell {
    Empty,
    Glyph {
        text: String,
        width: usize,
        style: CellStyle,
    },
    Continuation {
        leading_column: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalRow {
    pub(crate) background: Option<TerminalColor>,
    pub cells: Vec<PhysicalCell>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiColors {
    pub user: Option<TerminalColor>,
    pub directory: Option<TerminalColor>,
    pub error: Option<TerminalColor>,
    pub success: Option<TerminalColor>,
    pub inline_code: Option<TerminalColor>,
    pub muted: Option<TerminalColor>,
}

impl UiColors {
    pub(crate) fn color(self, c: TerminalColor) -> TerminalColor {
        use TerminalColor::*;
        match c {
            Cyan | BrightCyan => self.user,
            Magenta | BrightMagenta | Indexed(208) | Yellow => self.directory,
            Green | BrightGreen => self.success,
            Red | BrightRed => self.error,
            BrightBlack => self.muted,
            _ => None,
        }
        .unwrap_or(c)
    }

    fn apply(self, row: &mut PhysicalRow, foreground: Option<TerminalColor>) {
        for cell in &mut row.cells {
            if let PhysicalCell::Glyph { style, .. } = cell {
                // Terminal.app can use a separate profile color for bold text.
                // Give uncolored glyphs the same explicit RGB in every weight.
                style.foreground = style
                    .ui_foreground
                    .map(|accent| self.color(accent))
                    .or(style.foreground)
                    .or(foreground);
            }
        }
    }
}

impl PhysicalRow {
    pub fn empty(width: usize) -> Self {
        Self {
            background: None,
            cells: vec![PhysicalCell::Empty; width],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalTerminal {
    pub size: TerminalSize,
    pub rows: Vec<PhysicalRow>,
    pub cursor: PhysicalCursor,
    pub viewport_top: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedLogicalLayout {
    pub prefix: String,
    pub text: String,
    pub prefix_styles: CellStyles,
    pub styles: CellStyles,
    pub cursor_offset: Option<usize>,
    width: usize,
    row_byte_ranges: Vec<std::ops::Range<usize>>,
    pub text_characters: Vec<char>,
    pub row_text_ranges: Vec<std::ops::Range<usize>>,
    pub prefix_width: usize,
    pub cursor: Option<PhysicalPosition>,
}

impl CachedLogicalLayout {
    pub fn build(
        prefix: &str,
        text: &str,
        prefix_styles: &CellStyles,
        styles: &CellStyles,
        cursor_offset: Option<usize>,
        width: usize,
    ) -> Self {
        let mut builder = LayoutBuilder::measuring(width);
        builder.write_prompt(prefix, prefix_styles);
        let prefix_width = builder.column;
        builder.write_line(text, cursor_offset, styles);
        Self {
            prefix: prefix.to_string(),
            text: text.to_string(),
            prefix_styles: prefix_styles.clone(),
            styles: styles.clone(),
            cursor_offset,
            width,
            row_byte_ranges: builder.row_byte_ranges,
            text_characters: text.chars().collect(),
            row_text_ranges: builder.row_text_ranges,
            prefix_width,
            cursor: builder.cursor,
        }
    }

    pub fn row_count(&self) -> usize {
        self.row_text_ranges.len()
    }

    /// Materialize only rows used by the viewport or native publication. The
    /// retained layout stores source ranges instead of a heap object per cell.
    pub fn row(&self, index: usize) -> PhysicalRow {
        let mut builder = LayoutBuilder::new(self.width);
        if index == 0 {
            builder.write_prompt(&self.prefix, &self.prefix_styles);
        }
        let text = &self.text[self.row_byte_ranges[index].clone()];
        let styles = self.styles.slice(self.row_text_ranges[index].clone());
        builder.write_line(text, None, &styles);
        builder.rows.remove(0)
    }

    pub fn matches(
        &self,
        prefix: &str,
        text: &str,
        prefix_styles: &CellStyles,
        styles: &CellStyles,
        cursor_offset: Option<usize>,
    ) -> bool {
        self.prefix == prefix
            && self.text == text
            && self.prefix_styles == *prefix_styles
            && self.styles == *styles
            && self.cursor_offset == cursor_offset
    }
}

/// Prefix-sum index for logical-line physical heights. Updating one edited
/// line and resolving an absolute viewport row are both logarithmic.
#[derive(Debug, Clone, Default)]
pub struct HeightIndex {
    pub values: Vec<usize>,
    pub tree: Vec<usize>,
}

impl HeightIndex {
    pub fn rebuild(&mut self, values: impl IntoIterator<Item = usize>) {
        self.values = values.into_iter().collect();
        self.tree = vec![0; self.values.len() + 1];
        for index in 0..self.values.len() {
            let value = self.values[index];
            self.add(index, value as isize);
        }
    }

    pub fn set(&mut self, index: usize, value: usize) {
        let previous = self.values[index];
        self.values[index] = value;
        self.add(index, value as isize - previous as isize);
    }

    pub fn add(&mut self, index: usize, delta: isize) {
        let mut tree_index = index + 1;
        while tree_index < self.tree.len() {
            if delta >= 0 {
                self.tree[tree_index] += delta as usize;
            } else {
                self.tree[tree_index] -= (-delta) as usize;
            }
            tree_index += tree_index & tree_index.wrapping_neg();
        }
    }

    /// Sum of values strictly before `end`.
    pub fn prefix_sum(&self, end: usize) -> usize {
        let mut tree_index = end.min(self.values.len());
        let mut sum = 0;
        while tree_index > 0 {
            sum += self.tree[tree_index];
            tree_index &= tree_index - 1;
        }
        sum
    }

    pub fn total(&self) -> usize {
        self.prefix_sum(self.values.len())
    }

    pub fn line_containing_row(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.total() {
            return None;
        }
        let mut low = 0;
        let mut high = self.values.len();
        while low < high {
            let middle = (low + high) / 2;
            if self.prefix_sum(middle + 1) <= row {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        Some((low, row - self.prefix_sum(low)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct IndexedPhysicalLayout {
    pub width: usize,
    pub logical_lines: Vec<Arc<CachedLogicalLayout>>,
    pub heights: HeightIndex,
    pub reflowed_last_frame: usize,
}

impl IndexedPhysicalLayout {
    pub fn layout(&mut self, screen: &VirtualScreen, size: TerminalSize) -> PhysicalTerminal {
        self.layout_checked(screen, size, &|| Ok(()))
            .expect("uncancelled physical layout")
    }

    /// Cancellation may leave this cache incomplete; discard it on error.
    pub(crate) fn layout_checked(
        &mut self,
        screen: &VirtualScreen,
        size: TerminalSize,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<PhysicalTerminal> {
        check()?;
        debug_assert_eq!(screen.lines.len(), screen.prefixes.len());
        let geometry_changed = self.width != size.width;
        if geometry_changed {
            self.width = size.width;
            self.logical_lines.clear();
        }
        self.reflowed_last_frame = 0;

        let old_length = self.logical_lines.len();
        let new_length = screen.lines.len();
        let common_length = old_length.min(new_length);
        let dirty_from = if geometry_changed {
            0
        } else {
            screen.dirty_from.min(common_length)
        };
        let length_changed = old_length != new_length;

        for index in dirty_from..common_length {
            check()?;
            let cursor_offset = (screen.cursor.line == index).then_some(screen.cursor.char_offset);
            if self.logical_lines[index].matches(
                &screen.prefixes[index],
                &screen.lines[index],
                &screen.prefix_styles[index],
                &screen.line_styles[index],
                cursor_offset,
            ) {
                continue;
            }
            let layout = CachedLogicalLayout::build(
                &screen.prefixes[index],
                &screen.lines[index],
                &screen.prefix_styles[index],
                &screen.line_styles[index],
                cursor_offset,
                size.width,
            );
            if !length_changed {
                self.heights.set(index, layout.row_count());
            }
            self.logical_lines[index] = Arc::new(layout);
            self.reflowed_last_frame += 1;
        }

        self.logical_lines.truncate(new_length);
        for index in common_length..new_length {
            check()?;
            self.logical_lines.push(Arc::new(CachedLogicalLayout::build(
                &screen.prefixes[index],
                &screen.lines[index],
                &screen.prefix_styles[index],
                &screen.line_styles[index],
                (screen.cursor.line == index).then_some(screen.cursor.char_offset),
                size.width,
            )));
            self.reflowed_last_frame += 1;
        }

        if length_changed {
            self.heights
                .rebuild(self.logical_lines.iter().map(|line| line.row_count()));
        }

        check()?;
        let cursor_line = &self.logical_lines[screen.cursor.line];
        let relative_cursor = cursor_line
            .cursor
            .expect("cursor layout must contain the virtual cursor");
        let absolute_cursor = PhysicalPosition {
            row: self.heights.prefix_sum(screen.cursor.line) + relative_cursor.row,
            column: relative_cursor.column,
        };
        let viewport_top = absolute_cursor
            .row
            .saturating_add(1)
            .saturating_sub(size.height);
        let rows = (0..size.height)
            .map(|viewport_row| {
                self.heights
                    .line_containing_row(viewport_top + viewport_row)
                    .map(|(line, row)| self.logical_lines[line].row(row))
                    .unwrap_or_else(|| PhysicalRow::empty(size.width))
            })
            .collect();

        Ok(PhysicalTerminal {
            size,
            rows,
            cursor: PhysicalCursor {
                position: PhysicalPosition {
                    row: absolute_cursor.row - viewport_top,
                    column: absolute_cursor.column.min(size.width - 1),
                },
                visible: screen.cursor_visible,
            },
            viewport_top,
        })
    }
}

pub fn layout_virtual_screen(screen: &VirtualScreen, size: TerminalSize) -> PhysicalTerminal {
    let mut layout = LayoutBuilder::new(size.width);

    for (line_index, line) in screen.lines.iter().enumerate() {
        if line_index > 0 {
            layout.start_row();
        }

        layout.write_prompt(
            &screen.prefixes[line_index],
            &screen.prefix_styles[line_index],
        );
        layout.write_line(
            line,
            (screen.cursor.line == line_index).then_some(screen.cursor.char_offset),
            &screen.line_styles[line_index],
        );
    }

    let absolute_cursor = layout
        .cursor
        .expect("the virtual cursor must belong to one of the virtual lines");
    let viewport_top = absolute_cursor
        .row
        .saturating_add(1)
        .saturating_sub(size.height);

    let rows = (0..size.height)
        .map(|viewport_row| {
            layout
                .rows
                .get(viewport_top + viewport_row)
                .cloned()
                .unwrap_or_else(|| PhysicalRow::empty(size.width))
        })
        .collect();

    PhysicalTerminal {
        size,
        rows,
        cursor: PhysicalCursor {
            position: PhysicalPosition {
                row: absolute_cursor.row - viewport_top,
                column: absolute_cursor.column.min(size.width - 1),
            },
            visible: screen.cursor_visible,
        },
        viewport_top,
    }
}

pub struct LayoutBuilder {
    pub width: usize,
    pub rows: Vec<PhysicalRow>,
    pub row: usize,
    pub column: usize,
    pub cursor: Option<PhysicalPosition>,
    pub row_text_ranges: Vec<std::ops::Range<usize>>,
    row_byte_ranges: Vec<std::ops::Range<usize>>,
    measure_only: bool,
}

impl LayoutBuilder {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            rows: vec![PhysicalRow::empty(width)],
            row: 0,
            column: 0,
            cursor: None,
            row_text_ranges: std::iter::once(0..0).collect(),
            row_byte_ranges: std::iter::once(0..0).collect(),
            measure_only: false,
        }
    }

    fn measuring(width: usize) -> Self {
        Self {
            measure_only: true,
            ..Self::new(width)
        }
    }

    pub fn start_row(&mut self) {
        if !self.measure_only {
            self.rows.push(PhysicalRow::empty(self.width));
        }
        self.row_text_ranges.push(0..0);
        self.row_byte_ranges.push(0..0);
        self.row += 1;
        self.column = 0;
    }

    pub fn write_prompt(&mut self, prompt: &str, styles: &CellStyles) {
        // Keep at least one physical cell available for the input cursor when
        // the terminal is narrower than the prompt.
        let mut prompt_limit = self.width.saturating_sub(1);
        // A cropped shell prompt must still separate the prefix from the draft.
        let suffix = if prompt.ends_with("> ")
            && prompt.chars().map(display_width).sum::<usize>() > prompt_limit
        {
            match prompt_limit {
                10.. if prompt.ends_with(" [agent]> ") => "…[agent]> ",
                10.. if prompt.ends_with(" [shell]> ") => "…[shell]> ",
                0 => "",
                1 => ">",
                2 => "> ",
                _ => "…> ",
            }
        } else {
            ""
        };
        prompt_limit -= suffix.chars().count();
        for (char_offset, ch) in prompt.chars().enumerate() {
            let width = display_width(ch);
            if width == 0 {
                self.append_zero_width(ch);
                continue;
            }
            if self.column + width > prompt_limit {
                break;
            }
            self.put_glyph(
                ch,
                width,
                styles.get(char_offset).copied().unwrap_or_default(),
            );
        }
        for ch in suffix.chars() {
            let style = if ch == '>' {
                styles
                    .get(styles.len().saturating_sub(2))
                    .copied()
                    .unwrap_or_default()
            } else {
                CellStyle::default()
            };
            self.put_glyph(ch, 1, style);
        }
    }

    pub fn write_line(&mut self, text: &str, cursor_offset: Option<usize>, styles: &CellStyles) {
        self.write_line_bounded(text, cursor_offset, styles, usize::MAX);
    }

    fn write_line_bounded(
        &mut self,
        text: &str,
        cursor_offset: Option<usize>,
        styles: &CellStyles,
        max_rows: usize,
    ) {
        let first_row = self.row;
        let mut char_offset = 0;

        for (byte_offset, ch) in text.char_indices() {
            let mut width = if ch == '\t' {
                (TERMINAL_TAB_STOP - self.column % TERMINAL_TAB_STOP).min(self.width)
            } else {
                display_width(ch)
            };
            let mut rendered = ch;
            if width > self.width {
                rendered = '\u{fffd}';
                width = 1;
            }

            if width > 0 && self.column + width > self.width {
                if self.row - first_row + 1 == max_rows {
                    break;
                }
                self.start_row();
                if ch == '\t' {
                    width = TERMINAL_TAB_STOP.min(self.width);
                }
            }

            if cursor_offset == Some(char_offset) {
                self.cursor = Some(PhysicalPosition {
                    row: self.row,
                    column: self.column.min(self.width - 1),
                });
            }

            if self.row_text_ranges[self.row].is_empty() {
                self.row_text_ranges[self.row].start = char_offset;
                self.row_byte_ranges[self.row].start = byte_offset;
            }
            self.row_text_ranges[self.row].end = char_offset + 1;
            self.row_byte_ranges[self.row].end = byte_offset + ch.len_utf8();

            if width == 0 {
                self.append_zero_width(rendered);
            } else if rendered == '\t' {
                self.put_text(
                    " ".repeat(width),
                    width,
                    styles.get(char_offset).copied().unwrap_or_default(),
                );
            } else {
                self.put_glyph(
                    rendered,
                    width,
                    styles.get(char_offset).copied().unwrap_or_default(),
                );
            }
            char_offset += 1;
        }

        if !self.measure_only && styles.line_background.is_some() {
            for row in &mut self.rows[first_row..=self.row] {
                row.background = styles.line_background;
            }
        }
        if cursor_offset == Some(char_offset) {
            if self.column == self.width {
                self.start_row();
                self.row_text_ranges[self.row] = char_offset..char_offset;
                self.row_byte_ranges[self.row] = text.len()..text.len();
            }
            self.cursor = Some(PhysicalPosition {
                row: self.row,
                column: self.column.min(self.width - 1),
            });
        }
    }

    pub fn put_glyph(&mut self, ch: char, width: usize, style: CellStyle) {
        if self.measure_only {
            self.column += width;
        } else {
            self.put_text(ch.to_string(), width, style);
        }
    }

    pub fn put_text(&mut self, text: String, width: usize, style: CellStyle) {
        if self.measure_only {
            self.column += width;
            return;
        }
        debug_assert!(width > 0);
        debug_assert!(self.column + width <= self.width);

        let leading_column = self.column;
        self.rows[self.row].cells[leading_column] = PhysicalCell::Glyph { text, width, style };
        for column in leading_column + 1..leading_column + width {
            self.rows[self.row].cells[column] = PhysicalCell::Continuation { leading_column };
        }
        self.column += width;
    }

    pub fn append_zero_width(&mut self, ch: char) {
        if self.measure_only {
            return;
        }
        let Some((row, column)) = self.previous_glyph_position() else {
            return;
        };
        if let PhysicalCell::Glyph { text, .. } = &mut self.rows[row].cells[column] {
            text.push(ch);
        }
    }

    pub fn previous_glyph_position(&self) -> Option<(usize, usize)> {
        let (row, column) = if self.column > 0 {
            (self.row, self.column - 1)
        } else if self.row > 0 {
            (self.row - 1, self.width - 1)
        } else {
            return None;
        };

        match self.rows[row].cells.get(column)? {
            PhysicalCell::Glyph { .. } => Some((row, column)),
            PhysicalCell::Continuation { leading_column } => Some((row, *leading_column)),
            PhysicalCell::Empty => None,
        }
    }
}

pub fn display_width(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPhysicalTerminal {
    pub operations: Vec<PhysicalOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhysicalOperation {
    /// Erase the viewport in place, preserving native scrollback.
    ClearAll,
    ScrollUp(usize),
    MoveCursor(PhysicalPosition),
    Write(String),
    ClearToEndOfLine,
    SetCursorVisibility(bool),
}

pub fn diff_physical_terminal(
    previous: Option<&PhysicalTerminal>,
    next: &PhysicalTerminal,
) -> DiffPhysicalTerminal {
    diff_with_prompt(previous, next, None, &[], 0)
}

fn diff_with_prompt(
    previous: Option<&PhysicalTerminal>,
    next: &PhysicalTerminal,
    prompt: Option<PromptRow>,
    restored: &[(usize, managed::InputRow)],
    wrapped_tail: usize,
) -> DiffPhysicalTerminal {
    let wrapped_tail = wrapped_tail.min(
        next.size
            .height
            .saturating_sub(next.cursor.position.row + 1),
    );
    let mut content_operations = if previous.is_none_or(|previous| previous.size != next.size) {
        redraw_rows(next, prompt, restored, wrapped_tail)
    } else if prompt.is_some() || wrapped_tail > 0 {
        // Managed frames already account for scrolling before diffing.
        debug_assert_eq!(next.viewport_top, 0);
        changed_rows(previous.unwrap(), next, prompt, wrapped_tail)
    } else {
        let previous = previous.expect("checked above");
        scrolling_row_operations(previous, next)
            .unwrap_or_else(|| changed_row_operations(previous, next))
    };

    let content_changed = !content_operations.is_empty();
    let cursor_changed = previous.is_none_or(|previous| previous.cursor != next.cursor);
    let visibility_changed =
        previous.is_none_or(|previous| previous.cursor.visible != next.cursor.visible);
    let mut operations = Vec::new();

    if content_changed {
        operations.push(PhysicalOperation::SetCursorVisibility(false));
        operations.append(&mut content_operations);
    }

    if content_changed || cursor_changed {
        operations.push(PhysicalOperation::MoveCursor(next.cursor.position));
    }

    if content_changed || visibility_changed {
        operations.push(PhysicalOperation::SetCursorVisibility(next.cursor.visible));
    }

    DiffPhysicalTerminal { operations }
}

pub fn scrolling_row_operations(
    previous: &PhysicalTerminal,
    next: &PhysicalTerminal,
) -> Option<Vec<PhysicalOperation>> {
    let amount = next.viewport_top.checked_sub(previous.viewport_top)?;
    if amount == 0 || amount >= next.size.height {
        return None;
    }
    let mut operations = vec![PhysicalOperation::ScrollUp(amount)];
    let mut shifted_rows = previous.rows[amount..].to_vec();
    shifted_rows
        .extend(std::iter::repeat_with(|| PhysicalRow::empty(next.size.width)).take(amount));
    let shifted = PhysicalTerminal {
        size: previous.size,
        rows: shifted_rows,
        cursor: previous.cursor,
        viewport_top: next.viewport_top,
    };
    operations.extend(changed_row_operations(&shifted, next));
    Some(operations)
}

pub fn full_redraw_operations(next: &PhysicalTerminal) -> Vec<PhysicalOperation> {
    redraw_rows(next, None, &[], 0)
}

type PromptRow = (usize, usize, managed::PromptMark);

fn redraw_rows(
    next: &PhysicalTerminal,
    prompt: Option<PromptRow>,
    restored: &[(usize, managed::InputRow)],
    wrapped_tail: usize,
) -> Vec<PhysicalOperation> {
    let mut inputs = restored.iter().peekable();
    let mut operations = vec![PhysicalOperation::ClearAll];

    for (row_index, row) in next.rows.iter().enumerate() {
        let input = inputs.next_if(|(index, _)| *index == row_index);
        if let Some((_, prefix, mark)) = prompt.filter(|p| p.0 == row_index) {
            write_prompt_row(&mut operations, row_index, row, prefix, mark);
            continue;
        }
        let Some(end) = row_content_end(row) else {
            continue;
        };
        // Let the terminal soft-wrap the rest of the cursor line. An
        // explicit move makes each continuation a separate line that xterm
        // reflows into scrollback before we can repaint on resize.
        if row_index <= next.cursor.position.row
            || row_index > next.cursor.position.row + wrapped_tail
        {
            operations.push(PhysicalOperation::MoveCursor(PhysicalPosition {
                row: row_index,
                column: 0,
            }));
        }
        let text = if let Some((_, input)) = input {
            let mut text = input.paint(row, end);
            // OSC 133 I ends on LF. Never scroll at the bottom margin.
            if row_index + 1 < next.size.height {
                text.push_str("\r\n");
            }
            text
        } else {
            paint_row(row, end)
        };
        operations.push(PhysicalOperation::Write(text));
    }

    operations
}

pub fn row_content_end(row: &PhysicalRow) -> Option<usize> {
    row.cells
        .iter()
        .rposition(|cell| !matches!(cell, PhysicalCell::Empty))
        .map(|index| index + 1)
        .or(row.background.map(|_| 0))
}

// Erase the unused suffix with the row color. Literal spaces would reflow
// as text on resize. EL at the right margin would erase the last glyph.
fn paint_row(row: &PhysicalRow, end: usize) -> String {
    let mut text = row_terminal_text(row, 0, end);
    if let Some(color) = row.background
        && end < row.cells.len()
    {
        push_color_escape(&mut text, color, false);
        text.push_str("\x1b[K\x1b[0m");
    }
    text
}

pub fn changed_row_operations(
    previous: &PhysicalTerminal,
    next: &PhysicalTerminal,
) -> Vec<PhysicalOperation> {
    changed_rows(previous, next, None, 0)
}

fn changed_rows(
    previous: &PhysicalTerminal,
    next: &PhysicalTerminal,
    prompt: Option<PromptRow>,
    wrapped_tail: usize,
) -> Vec<PhysicalOperation> {
    let mut operations = Vec::new();

    let cursor = next.cursor.position.row;
    let wrapped = cursor..cursor + wrapped_tail + 1;
    for row_index in 0..next.size.height {
        if wrapped_tail > 0 && wrapped.contains(&row_index) {
            if row_index == cursor
                && (prompt.is_some()
                    || previous.rows[wrapped.clone()] != next.rows[wrapped.clone()])
            {
                write_wrapped_line(&mut operations, previous, next, wrapped.clone(), prompt);
            }
            continue;
        }
        if let Some((_, prefix, mark)) = prompt.filter(|p| p.0 == row_index) {
            write_prompt_row(
                &mut operations,
                row_index,
                &next.rows[row_index],
                prefix,
                mark,
            );
            continue;
        }
        let previous_row = &previous.rows[row_index];
        let next_row = &next.rows[row_index];
        if previous_row == next_row {
            continue;
        }

        // A change to the fill also changes cells beyond the last glyph.
        if previous_row.background != next_row.background
            || (next_row.background.is_some()
                && row_content_end(next_row) < row_content_end(previous_row))
        {
            operations.push(PhysicalOperation::MoveCursor(PhysicalPosition {
                row: row_index,
                column: 0,
            }));
            if next_row.background.is_none() {
                operations.push(PhysicalOperation::ClearToEndOfLine);
            }
            if let Some(end) = row_content_end(next_row) {
                operations.push(PhysicalOperation::Write(paint_row(next_row, end)));
            }
            continue;
        }
        let Some((start, end)) = changed_cell_span(previous_row, next_row) else {
            continue;
        };
        operations.push(PhysicalOperation::MoveCursor(PhysicalPosition {
            row: row_index,
            column: start,
        }));

        if next_row.cells[start..]
            .iter()
            .all(|cell| matches!(cell, PhysicalCell::Empty))
        {
            operations.push(PhysicalOperation::ClearToEndOfLine);
        } else {
            operations.push(PhysicalOperation::Write(row_terminal_text(
                next_row, start, end,
            )));
        }
    }

    operations
}

// Incremental updates must preserve the same soft wraps as a full redraw.
// Clear any old suffix first, then write through the row boundaries without
// moving the cursor. Leave an unchanged prompt (and its OSC marks) intact.
fn write_wrapped_line(
    ops: &mut Vec<PhysicalOperation>,
    previous: &PhysicalTerminal,
    next: &PhysicalTerminal,
    rows: std::ops::Range<usize>,
    prompt: Option<PromptRow>,
) {
    use PhysicalOperation::*;
    let first = rows.start;
    for row in (first + 1..rows.end).rev() {
        ops.push(MoveCursor(PhysicalPosition { row, column: 0 }));
        ops.push(ClearToEndOfLine);
    }
    let row = &next.rows[first];
    if let Some((_, prefix, mark)) = prompt.filter(|p| p.0 == first) {
        write_prompt_row(ops, first, row, prefix, mark);
    } else {
        let start = changed_cell_span(&previous.rows[first], row)
            .map_or(next.cursor.position.column, |(start, _)| {
                start.min(next.cursor.position.column)
            });
        ops.push(MoveCursor(PhysicalPosition {
            row: first,
            column: start,
        }));
        ops.push(ClearToEndOfLine);
        ops.push(Write(row_terminal_text(
            row,
            start,
            row_content_end(row).unwrap_or(start).max(start),
        )));
    }
    for row in &next.rows[first + 1..rows.end] {
        ops.push(Write(row_terminal_text(
            row,
            0,
            row_content_end(row).unwrap_or(0),
        )));
    }
}

// The idle prompt can replace an identical busy draft. Mark it exactly once,
// at column zero, and split at the actual (possibly cropped) prefix width.
fn write_prompt_row(
    ops: &mut Vec<PhysicalOperation>,
    row: usize,
    cells: &PhysicalRow,
    prefix: usize,
    mark: managed::PromptMark,
) {
    use PhysicalOperation::*;
    let end = row_content_end(cells).unwrap_or(0).max(prefix);
    let text = if matches!(mark, managed::PromptMark::Redraw) {
        managed::InputRow::primary(prefix).paint(cells, end)
    } else {
        let mut text = String::new();
        if let managed::PromptMark::Completed(code) = mark {
            text.push_str(&format!("\x1b]133;D;{code}\x07"));
        }
        text.push_str("\x1b]133;A\x07");
        text.push_str(&row_terminal_text(cells, 0, prefix));
        text.push_str("\x1b]133;B\x07");
        text.push_str(&row_terminal_text(cells, prefix, end));
        text
    };
    ops.extend([
        MoveCursor(PhysicalPosition { row, column: 0 }),
        ClearToEndOfLine,
        Write(text),
    ]);
}

pub fn changed_cell_span(previous: &PhysicalRow, next: &PhysicalRow) -> Option<(usize, usize)> {
    let width = previous.cells.len();
    let first_difference = (0..width).find(|&index| previous.cells[index] != next.cells[index])?;
    let last_difference = (0..width)
        .rev()
        .find(|&index| previous.cells[index] != next.cells[index])
        .expect("a first difference implies a last difference");

    let mut start = first_difference;
    for row in [previous, next] {
        if let PhysicalCell::Continuation { leading_column } = row.cells[start] {
            start = start.min(leading_column);
        }
    }

    let mut end = last_difference + 1;
    for row in [previous, next] {
        end = end.max(glyph_end_covering(row, last_difference));
    }

    Some((start, end.min(width)))
}

pub fn glyph_end_covering(row: &PhysicalRow, column: usize) -> usize {
    match &row.cells[column] {
        PhysicalCell::Glyph { width, .. } => column + width,
        PhysicalCell::Continuation { leading_column } => match &row.cells[*leading_column] {
            PhysicalCell::Glyph { width, .. } => leading_column + width,
            _ => column + 1,
        },
        PhysicalCell::Empty => column + 1,
    }
}

pub fn row_text(row: &PhysicalRow, start: usize, end: usize) -> String {
    let mut output = String::new();
    for cell in &row.cells[start..end] {
        match cell {
            PhysicalCell::Empty => output.push(' '),
            PhysicalCell::Glyph { text, .. } => output.push_str(text),
            PhysicalCell::Continuation { .. } => {}
        }
    }
    output
}

pub fn row_terminal_text(row: &PhysicalRow, start: usize, end: usize) -> String {
    let mut output = String::new();
    let mut current_style = CellStyle::default();
    for cell in &row.cells[start..end] {
        match cell {
            PhysicalCell::Empty => {
                let blank = CellStyle {
                    background: row.background,
                    ..CellStyle::default()
                };
                if current_style != blank {
                    push_style_escape(&mut output, blank);
                    current_style = blank;
                }
                output.push(' ');
            }
            PhysicalCell::Glyph { text, style, .. } => {
                if *style != current_style {
                    push_style_escape(&mut output, *style);
                    current_style = *style;
                }
                output.push_str(text);
            }
            PhysicalCell::Continuation { .. } => {}
        }
    }
    if current_style != CellStyle::default() {
        push_style_escape(&mut output, CellStyle::default());
    }
    output
}

pub fn push_style_escape(output: &mut String, style: CellStyle) {
    output.push_str("\x1b[0m");
    if style.bold {
        output.push_str("\x1b[1m");
    }
    if style.dim {
        output.push_str("\x1b[2m");
    }
    if style.italic {
        output.push_str("\x1b[3m");
    }
    if style.underline {
        output.push_str("\x1b[4m");
    }
    if style.blink {
        output.push_str("\x1b[5m");
    }
    if style.reverse {
        output.push_str("\x1b[7m");
    }
    if style.strikethrough {
        output.push_str("\x1b[9m");
    }
    if let Some(color) = style.foreground {
        push_color_escape(output, color, true);
    }
    if let Some(color) = style.background {
        push_color_escape(output, color, false);
    }
}

pub fn push_color_escape(output: &mut String, color: TerminalColor, foreground: bool) {
    let standard_code = match color {
        TerminalColor::Black => Some(if foreground { 30 } else { 40 }),
        TerminalColor::Red => Some(if foreground { 31 } else { 41 }),
        TerminalColor::Green => Some(if foreground { 32 } else { 42 }),
        TerminalColor::Yellow => Some(if foreground { 33 } else { 43 }),
        TerminalColor::Blue => Some(if foreground { 34 } else { 44 }),
        TerminalColor::Magenta => Some(if foreground { 35 } else { 45 }),
        TerminalColor::Cyan => Some(if foreground { 36 } else { 46 }),
        TerminalColor::White => Some(if foreground { 37 } else { 47 }),
        TerminalColor::BrightBlack => Some(if foreground { 90 } else { 100 }),
        TerminalColor::BrightRed => Some(if foreground { 91 } else { 101 }),
        TerminalColor::BrightGreen => Some(if foreground { 92 } else { 102 }),
        TerminalColor::BrightYellow => Some(if foreground { 93 } else { 103 }),
        TerminalColor::BrightBlue => Some(if foreground { 94 } else { 104 }),
        TerminalColor::BrightMagenta => Some(if foreground { 95 } else { 105 }),
        TerminalColor::BrightCyan => Some(if foreground { 96 } else { 106 }),
        TerminalColor::BrightWhite => Some(if foreground { 97 } else { 107 }),
        TerminalColor::Indexed(_) | TerminalColor::Rgb(_, _, _) => None,
    };
    if let Some(code) = standard_code {
        output.push_str(&format!("\x1b[{code}m"));
        return;
    }
    let channel = if foreground { 38 } else { 48 };
    match color {
        TerminalColor::Indexed(index) => output.push_str(&format!("\x1b[{channel};5;{index}m")),
        TerminalColor::Rgb(red, green, blue) => {
            output.push_str(&format!("\x1b[{channel};2;{red};{green};{blue}m"));
        }
        _ => unreachable!("standard colors returned above"),
    }
}

#[derive(Default)]
pub struct DiffRenderer {
    pub previous: Option<PhysicalTerminal>,
    pub layout: IndexedPhysicalLayout,
}

impl DiffRenderer {
    pub fn new() -> Self {
        Self {
            previous: None,
            layout: IndexedPhysicalLayout::default(),
        }
    }

    pub fn invalidate(&mut self) {
        self.previous = None;
    }

    pub fn render(
        &mut self,
        output: &mut impl Write,
        screen: &VirtualScreen,
        size: TerminalSize,
    ) -> io::Result<()> {
        let next = self.layout.layout(screen, size);
        let diff = diff_physical_terminal(self.previous.as_ref(), &next);
        apply_diff(output, &diff)?;
        output.flush()?;
        self.previous = Some(next);
        Ok(())
    }
}

fn clear_viewport(output: &mut impl Write) -> io::Result<()> {
    // ED2 (ClearType::All) pushes the visible frame into scrollback in VS Code
    // (xterm.js scrollOnEraseInDisplay) and some other terminals. That would
    // publish mutable previews and the editor outside our stable-prefix path.
    // ED0 from the top-left erases the same cells without scrolling them.
    queue!(output, MoveTo(0, 0), Clear(ClearType::FromCursorDown))
}

pub fn apply_diff(output: &mut impl Write, diff: &DiffPhysicalTerminal) -> io::Result<()> {
    for operation in &diff.operations {
        match operation {
            PhysicalOperation::ClearAll => {
                clear_viewport(output)?;
            }
            PhysicalOperation::ScrollUp(amount) => {
                queue!(output, ScrollUp((*amount).min(u16::MAX as usize) as u16))?;
            }
            PhysicalOperation::MoveCursor(position) => {
                queue!(output, MoveTo(position.column as u16, position.row as u16))?;
            }
            PhysicalOperation::Write(text) => {
                // Every write is self-contained: terminal style is reset at
                // both boundaries so a partial diff never depends on the
                // style left by an earlier row or an external application.
                queue!(output, Print("\x1b[0m"), Print(text), Print("\x1b[0m"))?;
            }
            PhysicalOperation::ClearToEndOfLine => {
                queue!(output, Clear(ClearType::UntilNewLine))?;
            }
            PhysicalOperation::SetCursorVisibility(true) => {
                queue!(output, Show)?;
            }
            PhysicalOperation::SetCursorVisibility(false) => {
                queue!(output, Hide)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str = "user> ";

    fn size(width: u16, height: u16) -> TerminalSize {
        TerminalSize::new(width, height)
    }

    fn visible_text(row: &PhysicalRow) -> String {
        row_text(row, 0, row.cells.len()).trim_end().to_string()
    }

    #[test]
    fn row_fill_survives_wrap_shrink_and_empty_rows_without_padding() {
        let mut parser = vt100::Parser::new(4, 6, 0);
        let mut previous = None;
        let color = TerminalColor::Rgb(234, 243, 255);
        for (text, filled) in [
            ("abcd界z", true),
            ("abcd界", true),
            ("ab", true),
            ("", true),
            ("", false),
            ("plain", false),
        ] {
            let mut screen = VirtualScreen::with_line("", text, 0);
            if filled {
                screen.line_styles[0].line_background = Some(color);
                screen.line_styles[0].map(|style| style.background = Some(color));
            }
            let next = layout_virtual_screen(&screen, size(6, 4));
            let mut bytes = Vec::new();
            apply_diff(
                &mut bytes,
                &diff_physical_terminal(previous.as_ref(), &next),
            )
            .unwrap();
            assert!(!bytes.contains(&b' '), "unexpected padding");
            parser.process(&bytes);
            let screen = parser.screen();
            assert_eq!(
                screen.rows(0, 6).next().unwrap(),
                text.trim_end_matches('z')
            );
            for row in 0..3 {
                let expected = if filled && (row == 0 || (row == 1 && text.ends_with('z'))) {
                    vt100::Color::Rgb(234, 243, 255)
                } else {
                    vt100::Color::Default
                };
                for col in 0..6 {
                    let cell = screen.cell(row, col).unwrap();
                    // vt100 stores the attributes of a wide glyph on its leading cell.
                    if cell.is_wide_continuation() {
                        assert_eq!((row, col), (0, 5));
                        continue;
                    }
                    assert_eq!(cell.bgcolor(), expected, "{text:?} at ({row}, {col})");
                }
            }
            previous = Some(next);
        }
    }

    #[test]
    fn initial_cursor_starts_after_prompt() {
        let terminal = layout_virtual_screen(&VirtualScreen::new(PROMPT), size(20, 5));

        assert_eq!(visible_text(&terminal.rows[0]), "user>");
        assert_eq!(
            terminal.cursor.position,
            PhysicalPosition { row: 0, column: 6 }
        );
    }

    #[test]
    fn wrapped_line_does_not_repeat_prompt() {
        let screen = VirtualScreen::with_line(PROMPT, "abcdefghij", 10);
        let terminal = layout_virtual_screen(&screen, size(10, 5));

        assert_eq!(visible_text(&terminal.rows[0]), "user> abcd");
        assert_eq!(visible_text(&terminal.rows[1]), "efghij");
    }

    #[test]
    fn wide_glyph_occupies_leading_and_continuation_cells() {
        let screen = VirtualScreen::with_line(PROMPT, "界", 1);
        let terminal = layout_virtual_screen(&screen, size(20, 5));

        assert!(matches!(
            terminal.rows[0].cells[6],
            PhysicalCell::Glyph { width: 2, .. }
        ));
        assert_eq!(
            terminal.rows[0].cells[7],
            PhysicalCell::Continuation { leading_column: 6 }
        );
    }

    #[test]
    fn changed_character_uses_incremental_write() {
        let previous =
            layout_virtual_screen(&VirtualScreen::with_line(PROMPT, "hello", 5), size(20, 5));
        let next =
            layout_virtual_screen(&VirtualScreen::with_line(PROMPT, "hallo", 5), size(20, 5));
        let diff = diff_physical_terminal(Some(&previous), &next);

        assert!(!diff.operations.contains(&PhysicalOperation::ClearAll));
        assert!(
            diff.operations.iter().any(
                |operation| matches!(operation, PhysicalOperation::Write(text) if text == "a")
            )
        );
    }

    #[test]
    fn geometry_change_forces_full_redraw() {
        let screen = VirtualScreen::with_line(PROMPT, "hello", 5);
        let previous = layout_virtual_screen(&screen, size(20, 5));
        let next = layout_virtual_screen(&screen, size(10, 5));

        assert!(
            diff_physical_terminal(Some(&previous), &next)
                .operations
                .contains(&PhysicalOperation::ClearAll)
        );
    }
}

#[cfg(test)]
mod compact_layout_tests {
    use super::*;

    #[test]
    fn lazy_rows_match_full_layout_for_unicode_tabs_styles_prefixes_and_cursor() {
        let red = CellStyle {
            foreground: Some(TerminalColor::Red),
            bold: true,
            ..Default::default()
        };
        for width in 1..=17 {
            for prefix in ["", "user> ", "界> ", "a\u{301}"] {
                for text in [
                    "",
                    "a\tb\t",
                    "a界🙂b",
                    "\u{301}a\u{301}界\u{301}b",
                    "0123456789abcdefghijk",
                    "界\t界\t尾",
                ] {
                    let mut styles = CellStyles::plain(char_len(text));
                    styles.set_range(1..4, red);
                    let prefix_styles = CellStyles::plain(char_len(prefix));
                    for cursor in 0..=char_len(text) {
                        let mut full = LayoutBuilder::new(width);
                        full.write_prompt(prefix, &prefix_styles);
                        full.write_line(text, Some(cursor), &styles);
                        let cached = CachedLogicalLayout::build(
                            prefix,
                            text,
                            &prefix_styles,
                            &styles,
                            Some(cursor),
                            width,
                        );
                        assert_eq!(cached.cursor, full.cursor);
                        assert_eq!(cached.row_count(), full.rows.len());
                        for (index, row) in full.rows.iter().enumerate() {
                            assert_eq!(
                                &cached.row(index),
                                row,
                                "width={width} prefix={prefix:?} text={text:?} cursor={cursor} row={index}"
                            );
                        }
                    }
                }
            }
        }
    }
}
