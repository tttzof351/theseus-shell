//! Persistent semantic output with revisioned, disposable rendering caches.

use std::{collections::HashMap, io, sync::Arc};

use super::{ansi::markdown_lines_with_groups, ansi_decoder::AnsiDecoder};
use crate::agent::config::MessagePalette;
use crate::common::events::{BackendEvent, BlockId, BlockKind, OperationId, Outcome, OutputEvent};
use crate::terminal_renderer::managed::{LineOrigins, PublicationUnit, RowIdentity};
use crate::terminal_renderer::{RenderLine, TerminalColor};

#[derive(Debug, Clone)]
enum Source {
    Text { text: String, visible_from: usize },
    Ansi(AnsiDecoder),
    Prepared(Vec<RenderLine>),
}

#[derive(Debug, Clone)]
struct Block {
    appearance: crate::agent::config::themes::Appearance,
    identity: u64,
    groups: Vec<usize>,
    origins: Option<Vec<LineOrigins>>,
    operation: Option<OperationId>,
    id: BlockId,
    kind: BlockKind,
    background: Option<TerminalColor>,
    source: Source,
    // Source revision only: lifecycle changes don't reformat unchanged text.
    revision: u64,
    replacement_revision: u64,
    outcome: Option<Outcome>,
    cache: Option<BlockCache>,
}

#[derive(Debug, Clone)]
struct BlockCache {
    revision: u64,
    width: usize,
    lines: Arc<[RenderLine]>,
    before: PreviewBudget,
    after: PreviewBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewBudget {
    Unlimited,
    Rows(usize),
    Truncated,
}

impl PreviewBudget {
    fn apply(&mut self, lines: &mut Vec<RenderLine>, width: usize) {
        let remaining = match self {
            Self::Unlimited => return,
            Self::Truncated => return lines.clear(),
            Self::Rows(remaining) => remaining,
        };
        for (i, line) in lines.iter_mut().enumerate() {
            if *remaining == 0 {
                lines.truncate(i);
            } else if line.truncate_to_rows(width, remaining) {
                lines.truncate(i + 1);
            } else {
                continue;
            }
            lines.push(RenderLine::plain("…"));
            *self = Self::Truncated;
            break;
        }
    }
}

fn message_background(kind: BlockKind, palette: MessagePalette) -> Option<TerminalColor> {
    match kind {
        BlockKind::ToolPreview => palette.tool_call,
        BlockKind::ToolOutput(_) => palette.tool_output,
        BlockKind::Markdown => palette.llm_content,
        BlockKind::Reasoning => palette.llm_reasoning,
        BlockKind::Notice | BlockKind::Diagnostic => None,
    }
}

fn luminance(r: u8, g: u8, b: u8) -> f64 {
    let linear = |value: u8| {
        let c = f64::from(value) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

// A light terminal and dark message fills (or vice versa) can make
// otherwise readable text disappear. Check runs, not individual cells.
pub(super) fn style_message(
    lines: &mut [RenderLine],
    background: TerminalColor,
    text: Option<TerminalColor>,
    reasoning: bool,
    external: bool,
) {
    use TerminalColor::*;
    let lightness = match background {
        Rgb(r, g, b) => Some(luminance(r, g, b)),
        _ => None,
    };
    let readable = |color: TerminalColor| match (lightness, color) {
        (Some(bg), Rgb(r, g, b)) => {
            let fg = luminance(r, g, b);
            (fg.max(bg) + 0.05) >= 4.5 * (fg.min(bg) + 0.05)
        }
        _ => true,
    };
    let fallback = match lightness {
        Some(bg) if reasoning && bg > 0.7 => BrightBlack,
        Some(_) if readable(Rgb(32, 42, 52)) => Rgb(32, 42, 52),
        Some(_) if readable(Rgb(255, 255, 255)) => Rgb(255, 255, 255),
        Some(_) => Rgb(0, 0, 0),
        None => match background {
            Black | Blue | Red | Magenta | BrightBlack => BrightWhite,
            _ => Black,
        },
    };
    let foreground = text.filter(|c| readable(*c)).unwrap_or(fallback);
    for line in lines {
        line.styles.line_background = Some(background);
        for span in [&mut line.prefix_styles, &mut line.styles] {
            span.map(|style| {
                if style.background.is_some() {
                    return;
                }
                style.background = Some(background);
                // Preserve explicit colors supplied by external programs.
                if !external && style.foreground.is_some_and(|c| !readable(c)) {
                    style.foreground = None;
                }
                style.foreground.get_or_insert(foreground);
                // A prompt on a fixed fill must keep its contrasting accents
                // when the terminal theme is subsequently previewed.
                style.ui_foreground = None;
            });
        }
    }
}

impl Block {
    fn lines(
        &mut self,
        width: usize,
        budget: &mut PreviewBudget,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<&[RenderLine]> {
        check()?;
        if self.cache.as_ref().is_none_or(|cache| {
            cache.revision != self.revision || cache.width != width || cache.before != *budget
        }) {
            let before = *budget;
            let mut lines = match &self.source {
                Source::Prepared(lines) => {
                    self.groups = (0..lines.len()).collect();
                    lines.clone()
                }
                Source::Ansi(decoder) => {
                    let mut lines = decoder.lines();
                    budget.apply(&mut lines, width);
                    self.groups = (0..lines.len()).collect();
                    lines
                }
                Source::Text { text, visible_from } => {
                    let visible_from = (*visible_from).min(text.len());
                    let visible = &text[visible_from..];
                    // Source text is never trusted to move the physical cursor.
                    let keep = |ch: &char| !ch.is_control() || matches!(ch, '\n' | '\t');
                    let source = if self.kind == BlockKind::Markdown {
                        text.as_str()
                    } else {
                        visible
                    };
                    let safe = source.chars().filter(keep).collect::<String>();
                    if self.kind == BlockKind::Markdown {
                        let visible_offset = text[..visible_from]
                            .chars()
                            .filter(keep)
                            .map(char::len_utf8)
                            .sum();
                        let (lines, groups, origins) = markdown_lines_with_groups(
                            &safe,
                            visible_offset,
                            width,
                            self.appearance.ui.inline_code,
                            check,
                        )?;
                        self.groups = groups;
                        self.origins = Some(origins);
                        lines
                    } else {
                        let lines = safe.lines().map(RenderLine::plain).collect::<Vec<_>>();
                        self.groups = (0..lines.len()).collect();
                        lines
                    }
                }
            };
            if self.kind == BlockKind::Notice {
                for line in &mut lines {
                    super::ansi::style_notice(line);
                    self.appearance.ui.style(line);
                }
            }
            let reasoning = self.kind == BlockKind::Reasoning;
            let foreground = if reasoning {
                self.appearance.ui.muted
            } else {
                self.appearance.terminal[0]
            };
            if let Some(background) = self.background {
                style_message(
                    &mut lines,
                    background,
                    foreground,
                    reasoning,
                    matches!(self.kind, BlockKind::ToolOutput(_)),
                );
            }
            if reasoning {
                for line in &mut lines {
                    line.styles.map(|style| {
                        style.italic = true;
                        if style.background.is_none() {
                            style.foreground = style
                                .foreground
                                .or(foreground)
                                .or(Some(TerminalColor::BrightBlack));
                        }
                    });
                }
            }
            self.cache = Some(BlockCache {
                revision: self.revision,
                width,
                lines: lines.into(),
                before,
                after: *budget,
            });
        }
        let cache = self.cache.as_ref().unwrap();
        *budget = cache.after;
        Ok(&cache.lines)
    }
}

#[derive(Debug, Clone, Default)]
struct OperationState {
    palette: Option<MessagePalette>,
    paused: HashMap<BlockId, (BlockKind, Source)>,
    sequence: u64,
    finished: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct OutputDocument {
    pub(super) appearance: crate::agent::config::themes::Appearance,
    blocks: Vec<Block>,
    next_identity: u64,
    operations: HashMap<OperationId, OperationState>,
    pub(super) activity: Option<(String, String)>,
    pub(super) rejected_events: usize,
    dirty: bool,
    rendered_width: Option<usize>,
    version: u64,
    generation: u64,
}

pub(super) struct RenderedDocument {
    pub(super) lines: Vec<RenderLine>,
    pub(super) stable_lines: usize,
    pub(super) publication: Vec<PublicationUnit>,
}

impl OutputDocument {
    pub(super) fn version(&self) -> u64 {
        self.version
    }
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
    pub(super) fn source_bytes(&self) -> usize {
        self.blocks
            .iter()
            .map(|block| match &block.source {
                Source::Text { text, .. } => text.len(),
                Source::Prepared(lines) => lines.iter().map(|line| line.text.len()).sum(),
                Source::Ansi(_) => 0,
            })
            .sum()
    }
    pub(super) fn requires_background_layout(&self) -> bool {
        // Byte size does not bound Markdown formatting time. Keep even small
        // streamed blocks and their final cancellation layout off the UI thread.
        self.blocks
            .iter()
            .any(|block| block.kind == BlockKind::Markdown)
            || self.source_bytes() >= 128 * 1024
    }
    pub(super) fn reuse_caches(&mut self, previous: &Self) {
        let previous = previous
            .blocks
            .iter()
            .map(|block| (block.identity, block))
            .collect::<HashMap<_, _>>();
        for block in &mut self.blocks {
            if let Some(old) = previous
                .get(&block.identity)
                .filter(|old| old.revision == block.revision)
            {
                block.cache = old.cache.clone();
                block.groups = old.groups.clone();
                block.origins = old.origins.clone();
            }
        }
    }
    /// Reserve the position of the shell transcript before agent events
    /// resume. Even a terminal clear only affects the pre-lease document.
    pub(super) fn shell_boundary(&self) -> usize {
        self.blocks.len()
    }

    pub(super) fn insert_shell_output(
        &mut self,
        boundary: usize,
        lines: Vec<RenderLine>,
        cleared: bool,
    ) -> Option<u64> {
        let deferred = self.blocks.split_off(boundary);
        if cleared {
            self.clear_visible();
        }
        let id = self.append_lines(lines);
        self.blocks.extend(deferred);
        id
    }

    pub(super) fn append_lines(&mut self, lines: Vec<RenderLine>) -> Option<u64> {
        if lines.is_empty() {
            return None;
        }
        self.dirty = true;
        self.version += 1;
        self.next_identity += 1;
        self.blocks.push(Block {
            appearance: self.appearance,
            identity: self.next_identity,
            groups: Vec::new(),
            origins: None,
            operation: None,
            id: BlockId(0),
            kind: BlockKind::Diagnostic,
            background: None,
            source: Source::Prepared(lines),
            revision: 0,
            replacement_revision: 0,
            outcome: Some(Outcome::Completed),
            cache: None,
        });
        Some(self.next_identity)
    }

    pub(super) fn start_operation(
        &mut self,
        operation: OperationId,
        palette: Option<MessagePalette>,
    ) {
        self.operations
            .entry(operation)
            .or_insert_with(|| OperationState {
                palette,
                ..Default::default()
            });
    }

    pub(super) fn finish_operation(&mut self, operation: OperationId, outcome: Outcome) {
        let Some(state) = self.operations.get_mut(&operation) else {
            return;
        };
        if state.finished {
            return;
        }
        state.finished = true;
        state.paused.clear();
        self.version += 1;
        self.dirty = true;
        self.activity = None;
        for block in &mut self.blocks {
            if block.operation == Some(operation) && block.outcome.is_none() {
                if let Source::Ansi(decoder) = &mut block.source {
                    decoder.finish();
                    block.revision += 1;
                }
                block.outcome = Some(outcome.clone());
            }
        }
    }

    // Seal the stable prefix now. Reopen lazily so silent tools never
    // pin a later answer in the mutable part of the document.
    pub(super) fn split_tool_previews(&mut self, operation: OperationId) {
        self.split_output(operation, false);
    }

    // A local command does not interrupt the HTTP request. Seal its visible
    // prefix so later deltas appear below the command, even after a long /help.
    pub(super) fn split_for_command(&mut self, operation: OperationId) {
        self.split_output(operation, true);
    }

    fn split_output(&mut self, operation: OperationId, include_response: bool) {
        let Some(state) = self.operations.get_mut(&operation) else {
            return;
        };
        for b in &mut self.blocks {
            if b.operation != Some(operation) || b.outcome.is_some() {
                continue;
            }
            let continuation = match (&mut b.source, b.kind) {
                (Source::Ansi(decoder), BlockKind::ToolOutput(_)) => {
                    Source::Ansi(decoder.continuation())
                }
                (Source::Text { .. }, BlockKind::Markdown | BlockKind::Reasoning)
                    if include_response =>
                {
                    Source::Text {
                        text: String::new(),
                        visible_from: 0,
                    }
                }
                _ => continue,
            };
            state.paused.insert(b.id, (b.kind, continuation));
            b.outcome = Some(Outcome::Completed);
            self.dirty = true;
            self.version += 1;
        }
    }

    fn start_block(
        &mut self,
        operation: OperationId,
        id: BlockId,
        kind: BlockKind,
        source: Source,
    ) {
        self.next_identity += 1;
        self.blocks.push(Block {
            appearance: self.appearance,
            identity: self.next_identity,
            groups: Vec::new(),
            origins: None,
            operation: Some(operation),
            id,
            kind,
            background: self.operations[&operation]
                .palette
                .and_then(|palette| message_background(kind, palette)),
            source,
            revision: 0,
            replacement_revision: 0,
            outcome: None,
            cache: None,
        });
    }

    pub(super) fn apply(&mut self, envelope: BackendEvent) -> bool {
        let Some(state) = self.operations.get_mut(&envelope.operation) else {
            self.rejected_events += 1;
            return false;
        };
        if state.finished || envelope.sequence != state.sequence + 1 {
            self.rejected_events += 1;
            return false;
        }
        state.sequence = envelope.sequence;
        let operation = envelope.operation;
        match envelope.event {
            OutputEvent::Started => return true,
            OutputEvent::Activity { phase, detail } => {
                self.activity = Some((
                    super::ansi::terminal_label(&phase),
                    super::ansi::terminal_label(&detail),
                ));
                return true;
            }
            OutputEvent::Finished { outcome } => {
                self.finish_operation(operation, outcome);
            }
            OutputEvent::BlockStarted { id, kind } => {
                if self
                    .blocks
                    .iter()
                    .any(|b| b.operation == Some(operation) && b.id == id)
                {
                    self.rejected_events += 1;
                    return false;
                }
                if matches!(kind, BlockKind::Markdown | BlockKind::Reasoning) {
                    self.split_tool_previews(operation);
                }
                let source = if kind.is_ansi() {
                    Source::Ansi(AnsiDecoder::default())
                } else {
                    Source::Text {
                        text: String::new(),
                        visible_from: 0,
                    }
                };
                self.start_block(operation, id, kind, source);
            }
            event => {
                let id = match &event {
                    OutputEvent::TextAppended { id, .. }
                    | OutputEvent::BytesAppended { id, .. }
                    | OutputEvent::BlockReplaced { id, .. }
                    | OutputEvent::BlockFinished { id, .. } => *id,
                    _ => unreachable!(),
                };
                if let Some((kind, source)) = state.paused.remove(&id) {
                    self.start_block(operation, id, kind, source);
                }
                let Some(block) = self
                    .blocks
                    .iter_mut()
                    .find(|b| b.operation == Some(operation) && b.id == id && b.outcome.is_none())
                else {
                    self.rejected_events += 1;
                    return false;
                };
                let source_changed = match (event, &mut block.source) {
                    (OutputEvent::TextAppended { text: delta, .. }, Source::Text { text, .. }) => {
                        text.push_str(&delta);
                        true
                    }
                    (OutputEvent::BytesAppended { bytes, stream, .. }, Source::Ansi(decoder)) => {
                        decoder.push_stream(stream, &bytes);
                        true
                    }
                    (
                        OutputEvent::BlockReplaced {
                            revision,
                            text: replacement,
                            ..
                        },
                        Source::Text { text, visible_from },
                    ) if revision > block.replacement_revision => {
                        self.generation += 1;
                        *visible_from = rebase_clear_anchor(text, &replacement, *visible_from);
                        *text = replacement;
                        block.replacement_revision = revision;
                        true
                    }
                    (OutputEvent::BlockFinished { outcome, .. }, source) => {
                        if let Source::Ansi(decoder) = source {
                            decoder.finish();
                        }
                        block.outcome = Some(outcome);
                        matches!(source, Source::Ansi(_))
                    }
                    _ => {
                        self.rejected_events += 1;
                        return false;
                    }
                };
                if source_changed {
                    block.revision += 1;
                }
            }
        }
        self.dirty = true;
        self.version += 1;
        true
    }

    pub(super) fn clear_visible(&mut self) {
        self.dirty = true;
        self.version += 1;
        self.generation += 1;
        self.operations.retain(|_, operation| !operation.finished);
        for state in self.operations.values_mut() {
            for (_, source) in state.paused.values_mut() {
                if let Source::Ansi(decoder) = source {
                    decoder.clear_visible();
                }
            }
        }
        self.blocks.retain(|b| b.outcome.is_none());
        for block in &mut self.blocks {
            match &mut block.source {
                Source::Text { text, visible_from } => *visible_from = text.len(),
                Source::Ansi(decoder) => decoder.clear_visible(),
                Source::Prepared(lines) => lines.clear(),
            }
            block.revision += 1;
        }
    }

    pub(super) fn needs_render(&self, width: usize) -> bool {
        self.dirty || self.rendered_width != Some(width)
    }

    pub(super) fn render(&mut self, width: usize) -> RenderedDocument {
        self.render_checked(width, &|| Ok(()))
            .expect("uncancelled layout")
    }

    pub(super) fn render_checked(
        &mut self,
        width: usize,
        check: &impl Fn() -> io::Result<()>,
    ) -> io::Result<RenderedDocument> {
        check()?;
        let mut lines = Vec::new();
        let mut stable_lines = 0;
        let mut publication = Vec::new();
        let mut stable_prefix = true;
        // A follow-up or local command may split a single tool's output
        // across several blocks. Recompute its shared budget on each resize.
        let mut previews = HashMap::new();
        for block in &mut self.blocks {
            stable_prefix &= block.outcome.is_some();
            let start = lines.len();
            let budget = match block.kind {
                BlockKind::ToolOutput(Some(limit)) => previews
                    .entry((block.operation, block.id))
                    .or_insert(PreviewBudget::Rows(limit)),
                _ => &mut PreviewBudget::Unlimited,
            };
            lines.extend_from_slice(block.lines(width, budget, check)?);
            let mut group_start = 0;
            for (index, group) in block.groups.iter().enumerate() {
                check()?;
                if block.groups.get(index + 1) != Some(group) {
                    publication.push(PublicationUnit {
                        id: RowIdentity {
                            block: block.identity,
                            group: *group,
                        },
                        end: start + index + 1,
                        stable: stable_prefix,
                        origins: block
                            .origins
                            .as_ref()
                            .map(|origins| origins[group_start..=index].to_vec().into()),
                    });
                    group_start = index + 1;
                }
            }
            // Outcome presentation has its own publication group. Keep it out
            // of the source cache so finishing doesn't invalidate Markdown.
            let diagnostic = match &block.outcome {
                Some(Outcome::Cancelled) => Some(RenderLine::plain("[interrupted]")),
                Some(Outcome::Failed(error)) => Some(RenderLine::plain(format!(
                    "[failed: {}]",
                    super::ansi::terminal_label(error)
                ))),
                _ => None,
            };
            if let Some(diagnostic) = diagnostic {
                lines.push(diagnostic);
                publication.push(PublicationUnit {
                    id: RowIdentity {
                        block: block.identity,
                        group: block.groups.last().copied().unwrap_or(0) + 1,
                    },
                    end: lines.len(),
                    stable: stable_prefix,
                    origins: None,
                });
            }
            if stable_prefix {
                stable_lines = lines.len();
            }
        }
        self.dirty = false;
        self.rendered_width = Some(width);
        Ok(RenderedDocument {
            lines,
            stable_lines,
            publication,
        })
    }
}

/// Preserve the boundary between hidden and visible source across edits. Inserts
/// before it belong to the hidden prefix; inserts at it belong to new output.
fn rebase_clear_anchor(previous: &str, next: &str, anchor: usize) -> usize {
    if anchor == 0 {
        return 0;
    }
    let mut old_offset = 0;
    let mut new_offset = 0;
    for change in similar::TextDiff::from_chars(previous, next).iter_all_changes() {
        if old_offset >= anchor {
            break;
        }
        let bytes = change.value().len();
        match change.tag() {
            similar::ChangeTag::Equal => {
                let before_anchor = bytes.min(anchor - old_offset);
                old_offset += before_anchor;
                new_offset += before_anchor;
            }
            similar::ChangeTag::Delete => old_offset += bytes,
            similar::ChangeTag::Insert => new_offset += bytes,
        }
    }
    new_offset
}

#[cfg(test)]
#[path = "output_document_streaming_tests.rs"]
mod streaming_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{cancellation::CancellationEvent, events::EventSink};

    #[test]
    fn preview_wraps_decoded_cells_and_keeps_styles_at_the_boundary() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), Some(MessagePalette::default()));
        let tool = sink.start_block(BlockKind::ToolOutput(Some(2))).unwrap();
        sink.bytes(tool, 1, "\x1b[31ma\t界界界界\u{301}".as_bytes())
            .unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let exact = doc.render(8);
        assert_eq!(exact.lines.len(), 1);
        assert_eq!(exact.lines[0].text, "a\t界界界界\u{301}");
        sink.bytes(tool, 2, b"overflow\nmore\n").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let clipped = doc.render(8);
        assert_eq!(clipped.lines.len(), 2);
        assert_eq!(clipped.lines[0], exact.lines[0]);
        assert_eq!(
            clipped.lines[0].styles[5].foreground,
            Some(TerminalColor::Red)
        );
        assert_eq!(clipped.lines[1].text, "…");
        assert_eq!(
            clipped.lines[1].styles.line_background,
            MessagePalette::default().tool_output
        );
    }

    #[test]
    fn split_previews_share_rows_and_a_single_marker_per_tool() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let kind = BlockKind::ToolOutput(Some(2));
        let tool = sink.start_block(kind).unwrap();
        sink.bytes(tool, 1, b"12345678\n").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        doc.split_for_command(sink.operation());
        doc.append_lines(vec![RenderLine::plain("command")]);
        sink.bytes(tool, 2, b"next\n").unwrap();
        sink.message(kind, "other").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        doc.split_tool_previews(sink.operation());
        sink.bytes(tool, 1, b"last").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let mut text = |width| {
            doc.render(width)
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(text(4), ["12345678", "command", "…", "other"]);
        assert_eq!(text(4), ["12345678", "command", "…", "other"]);
        assert_eq!(text(8), ["12345678", "command", "next", "other", "…"]);
    }

    #[test]
    fn palette_can_disable_a_single_message_background() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(
            sink.operation(),
            Some(MessagePalette {
                tool_output: None,
                ..Default::default()
            }),
        );
        sink.message(BlockKind::ToolPreview, "command").unwrap();
        sink.message(BlockKind::ToolOutput(None), "result").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let rendered = doc.render(80);
        assert!(rendered.lines[0].styles.line_background.is_some());
        assert_eq!(rendered.lines[1], RenderLine::plain("result"));
    }

    #[test]
    fn message_backgrounds_preserve_ansi_overrides_and_leave_notices_alone() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), Some(MessagePalette::default()));
        sink.message(BlockKind::ToolOutput(None), "\x1b[1;31mA\x1b[44mB\x1b[0mC")
            .unwrap();
        sink.message(BlockKind::Notice, "Skill read").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let rendered = doc.render(80);
        let styles = &rendered.lines[0].styles;
        assert_eq!(
            styles.line_background,
            Some(TerminalColor::Rgb(234, 243, 255))
        );
        assert!(styles[0].bold);
        assert_eq!(styles[0].foreground, Some(TerminalColor::Red));
        assert_eq!(styles[0].background, styles.line_background);
        assert_eq!(styles[1].background, Some(TerminalColor::Blue));
        assert_eq!(styles[2].background, styles.line_background);
        assert_eq!(rendered.lines[1].styles.line_background, None);
    }

    #[test]
    fn subthreshold_markdown_stays_in_background_layout_after_cancellation() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut document = OutputDocument::default();
        document.append_lines(vec![RenderLine::plain("user> prompt")]);
        assert!(!document.requires_background_layout());
        document.start_operation(sink.operation(), None);
        let block = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(
            block,
            &format!("```rust\n{}", "let x = \"界\";\n".repeat(1000)),
        )
        .unwrap();
        for event in events.try_iter() {
            assert!(document.apply(event));
        }
        assert!(document.source_bytes() < 128 * 1024);
        assert!(document.requires_background_layout());

        // Accepted tail events still need formatting when cancellation arrives;
        // completing the block must not return that work to the input thread.
        sink.text(block, &"let tail = 1;\n".repeat(1000)).unwrap();
        sink.finish(Outcome::Cancelled).unwrap();
        for event in events.try_iter() {
            assert!(document.apply(event));
        }
        assert!(document.source_bytes() < 128 * 1024);
        assert!(document.requires_background_layout());
    }

    #[test]
    fn activity_updates_status_without_invalidating_source_or_layout() {
        let (sink, events) = crate::common::events::EventSink::channel(
            crate::common::cancellation::CancellationEvent::new(),
        );
        let mut document = OutputDocument::default();
        document.start_operation(sink.operation(), None);
        let block = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(block, "**unchanged**").unwrap();
        for event in events.try_iter() {
            assert!(document.apply(event));
        }
        document.render(60);
        let key = super::super::document_layout::Key::of(&document, 60);
        let revision = document.blocks[0].revision;
        let cache = document.blocks[0].cache.as_ref().unwrap().lines.clone();
        sink.activity("Waiting for response", "attempt 2/3")
            .unwrap();
        for event in events.try_iter() {
            assert!(document.apply(event));
        }
        assert_eq!(
            document.activity,
            Some(("Waiting for response".into(), "attempt 2/3".into()))
        );
        assert_eq!(super::super::document_layout::Key::of(&document, 60), key);
        assert!(!document.needs_render(60));
        sink.finish_block(block, Outcome::Completed).unwrap();
        for event in events.try_iter() {
            assert!(document.apply(event));
        }
        assert_ne!(super::super::document_layout::Key::of(&document, 60), key);
        assert!(document.needs_render(60));
        document.render(60);
        assert_eq!(document.blocks[0].revision, revision);
        assert!(Arc::ptr_eq(
            &document.blocks[0].cache.as_ref().unwrap().lines,
            &cache
        ));
    }

    #[test]
    fn finishing_text_reuses_preview_cache_and_adds_outcome_once() {
        for outcome in [
            Outcome::Completed,
            Outcome::Cancelled,
            Outcome::Failed("oops".into()),
        ] {
            for finish_operation in [false, true] {
                let (sink, events) = EventSink::channel(CancellationEvent::new());
                let mut doc = OutputDocument::default();
                doc.start_operation(sink.operation(), None);
                let id = sink.start_block(BlockKind::Markdown).unwrap();
                sink.text(id, "**FIRST**\n\n```rust\nlet value = 1;")
                    .unwrap();
                for event in events.try_iter() {
                    assert!(doc.apply(event));
                }
                // Model UI snapshots: the previous worker owns the cache, but
                // the new document snapshot was made before it was available.
                let mut previous = doc.clone();
                let preview = previous.render(40);
                let cache = previous.blocks[0].cache.as_ref().unwrap().lines.clone();
                assert!(preview.publication.iter().all(|unit| !unit.stable));
                if finish_operation {
                    sink.finish(outcome.clone()).unwrap();
                } else {
                    sink.finish_block(id, outcome.clone()).unwrap();
                }
                for event in events.try_iter() {
                    assert!(doc.apply(event));
                }
                doc.reuse_caches(&previous);
                let completed = doc.render(40);
                assert!(Arc::ptr_eq(
                    &cache,
                    &doc.blocks[0].cache.as_ref().unwrap().lines
                ));
                assert_eq!(&completed.lines[..preview.lines.len()], preview.lines);
                assert_eq!(completed.stable_lines, completed.lines.len());
                assert!(completed.publication.iter().all(|unit| unit.stable));
                assert!(
                    completed
                        .publication
                        .iter()
                        .any(|unit| unit.origins.is_some())
                );
                let marker = match outcome {
                    Outcome::Completed => None,
                    Outcome::Cancelled => Some("[interrupted]"),
                    Outcome::Failed(_) => Some("[failed: oops]"),
                };
                assert_eq!(
                    completed.lines.len(),
                    preview.lines.len() + usize::from(marker.is_some())
                );
                if let Some(marker) = marker {
                    assert_eq!(completed.lines.last().unwrap().text, marker);
                }
                assert_eq!(doc.render(40).lines, completed.lines);
                assert_eq!(previous.render(40).lines, preview.lines);
                assert_eq!(previous.render(40).stable_lines, 0);
                // A width change must still invalidate the source cache.
                doc.render(20);
                assert!(!Arc::ptr_eq(
                    &cache,
                    &doc.blocks[0].cache.as_ref().unwrap().lines
                ));
            }
        }
    }

    #[test]
    fn finishing_ansi_invalidates_cache_to_flush_incomplete_utf8() {
        for finish_operation in [false, true] {
            let (sink, events) = EventSink::channel(CancellationEvent::new());
            let mut doc = OutputDocument::default();
            doc.start_operation(sink.operation(), None);
            let id = sink.start_block(BlockKind::ToolOutput(None)).unwrap();
            sink.emit(OutputEvent::BytesAppended {
                id,
                stream: 0,
                bytes: b"TOOL \xe2".to_vec(),
            })
            .unwrap();
            for event in events.try_iter() {
                assert!(doc.apply(event));
            }
            doc.render(40);
            let cache = doc.blocks[0].cache.as_ref().unwrap().lines.clone();
            if finish_operation {
                sink.finish(Outcome::Cancelled).unwrap();
            } else {
                sink.finish_block(id, Outcome::Cancelled).unwrap();
            }
            for event in events.try_iter() {
                assert!(doc.apply(event));
            }
            let finished = doc.render(40);
            assert!(
                finished
                    .lines
                    .iter()
                    .any(|line| line.text == "TOOL \u{fffd}")
            );
            assert_eq!(finished.lines.last().unwrap().text, "[interrupted]");
            assert!(!Arc::ptr_eq(
                &cache,
                &doc.blocks[0].cache.as_ref().unwrap().lines
            ));
        }
    }

    #[test]
    fn backend_activity_and_failure_cannot_inject_terminal_controls() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "preserved answer").unwrap();
        sink.activity("\x1b[2JWaiting", "\x1b]0;TITLE\x07remote\nstep\t2")
            .unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        assert_eq!(
            doc.activity,
            Some(("Waiting".into(), "remote step 2".into()))
        );
        sink.finish(Outcome::Failed(
            "\x1b[?1049h\x1b[31mremote failed\x1b[0m\nretry later\x07".into(),
        ))
        .unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let rendered = doc.render(60);
        assert!(
            rendered
                .lines
                .iter()
                .any(|line| line.text == "preserved answer")
        );
        assert!(
            rendered
                .lines
                .iter()
                .any(|line| line.text == "[failed: remote failed retry later]")
        );
        assert!(
            rendered
                .lines
                .iter()
                .all(|line| !line.text.chars().any(char::is_control))
        );
        assert!(doc.activity.is_none());
    }

    #[test]
    fn clear_anchor_follows_hidden_source_edits_and_leaves_new_suffix_visible() {
        for (previous, next, anchor, visible) in [
            ("OLD\n", "PREFIX OLD\nNEW", 4, "NEW"),
            ("OLD\nNEW", "PREFIX OLD\nNEW", 4, "NEW"),
            ("前文\n", "追加前文\n新文", "前文\n".len(), "新文"),
            ("REMOVED OLD\nNEW", "OLD\nNEW", "REMOVED OLD\n".len(), "NEW"),
        ] {
            let offset = rebase_clear_anchor(previous, next, anchor);
            assert_eq!(&next[offset..], visible);
        }
    }

    #[test]
    fn live_markdown_replaces_same_block_and_finish_preserves_source_and_style() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "**Hello**\n\n```rust\nlet n = 1;").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let open = doc.render(40);
        assert_eq!(open.stable_lines, 0);
        assert!(
            open.lines
                .iter()
                .any(|line| line.text.contains("Hello")
                    && line.styles.iter().any(|style| style.bold))
        );
        sink.text(id, "\n```\n\nWorld").unwrap();
        sink.finish_block(id, Outcome::Completed).unwrap();
        sink.finish(Outcome::Completed).unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let completed = doc.render(40);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(completed.stable_lines, completed.lines.len());
        assert_eq!(
            completed
                .lines
                .iter()
                .filter(|line| line.text.contains("Hello"))
                .count(),
            1
        );
        assert!(
            completed
                .lines
                .iter()
                .any(|line| line.text.contains("World"))
        );
    }

    #[test]
    fn growing_nested_list_keeps_indentation_styles_and_source_across_widths() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "* **PARENT**\n * CHILD").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let first = doc.render(40);
        assert!(first.publication.iter().all(|unit| !unit.stable));
        sink.text(id, "\n  * `LEAF`").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let source = "* **PARENT**\n * CHILD\n  * `LEAF`";
        for width in [40, 20, 60] {
            let rendered = doc.render(width);
            let offsets = ["PARENT", "CHILD", "LEAF"].map(|marker| {
                let matching = rendered
                    .lines
                    .iter()
                    .filter(|line| line.text.contains(marker))
                    .collect::<Vec<_>>();
                assert_eq!(matching.len(), 1, "width {width}, {marker}");
                matching[0].text.find(marker).unwrap()
            });
            assert!(
                offsets[0] < offsets[1] && offsets[1] < offsets[2],
                "width {width}: {offsets:?}"
            );
            assert!(
                rendered
                    .lines
                    .iter()
                    .any(|line| line.text.contains("PARENT")
                        && line.styles.iter().any(|style| style.bold))
            );
            assert_eq!(rendered.stable_lines, 0);
            assert!(matches!(&doc.blocks[0].source, Source::Text { text, .. } if text == source));
        }
        sink.finish_block(id, Outcome::Completed).unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let finished = doc.render(20);
        assert_eq!(finished.stable_lines, finished.lines.len());
        assert!(matches!(&doc.blocks[0].source, Source::Text { text, .. } if text == source));
    }

    #[test]
    fn late_reference_definition_reformats_open_block_without_changing_source() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        let source = "[**GUIDE**][doc]\n\n[doc]: https://example.test/guide\n";
        sink.text(id, "[**GUIDE**][doc]").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        assert!(
            doc.render(60)
                .lines
                .iter()
                .any(|line| line.text.contains("[doc]"))
        );
        sink.text(id, "\n\n[doc]: https://example.test/guide\n")
            .unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        for width in [60, 20, 80] {
            let rendered = doc.render(width);
            let visible = rendered
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert!(
                visible.contains("GUIDE") && visible.contains("https://example.test/guide"),
                "{visible}"
            );
            assert!(!visible.contains("[doc]"), "{visible}");
            assert!(
                rendered.lines.iter().any(|line| line.text.contains("GUIDE")
                    && line.styles.iter().any(|style| style.bold))
            );
            assert_eq!(rendered.stable_lines, 0);
            assert!(matches!(&doc.blocks[0].source, Source::Text { text, .. } if text == source));
        }
        sink.finish_block(id, Outcome::Completed).unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let finished = doc.render(60);
        assert_eq!(finished.stable_lines, finished.lines.len());
        assert_eq!(
            finished
                .lines
                .iter()
                .filter(|line| line.text.contains("GUIDE"))
                .count(),
            1
        );
        doc.clear_visible();
        assert!(doc.render(60).lines.is_empty());
    }

    #[test]
    fn clear_retains_reference_context_without_restoring_hidden_output() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "[doc]: https://example.test/guide\n\nHIDDEN\n\n")
            .unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        doc.clear_visible();
        sink.text(id, "[VISIBLE][doc]").unwrap();
        for event in events.try_iter() {
            assert!(doc.apply(event));
        }
        let rendered = doc
            .render(80)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(
            rendered.contains("VISIBLE (https://example.test/guide)"),
            "{rendered}"
        );
        assert!(!rendered.contains("HIDDEN") && !rendered.contains("[doc]:"));
    }

    #[test]
    fn cancel_preserves_prefix_and_rejects_late_or_duplicate_events() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "before cancel").unwrap();
        sink.finish(Outcome::Cancelled).unwrap();
        let events = events.try_iter().collect::<Vec<_>>();
        for event in &events {
            assert!(doc.apply(event.clone()));
        }
        assert!(!doc.apply(events[1].clone()));
        let lines = doc.render(40).lines;
        assert!(lines.iter().any(|line| line.text.contains("before cancel")));
        assert!(lines.iter().any(|line| line.text.contains("interrupted")));
    }

    #[test]
    fn clear_during_update_hides_old_source_without_sealing_open_block() {
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut doc = OutputDocument::default();
        doc.start_operation(sink.operation(), None);
        let id = sink.start_block(BlockKind::Markdown).unwrap();
        sink.text(id, "OLD\n").unwrap();
        for event in events.try_iter() {
            doc.apply(event);
        }
        doc.clear_visible();
        sink.text(id, "NEW").unwrap();
        for event in events.try_iter() {
            doc.apply(event);
        }
        let rendered = doc.render(40);
        assert!(!rendered.lines.iter().any(|line| line.text.contains("OLD")));
        assert!(rendered.lines.iter().any(|line| line.text.contains("NEW")));
        assert_eq!(rendered.stable_lines, 0);
    }
}
