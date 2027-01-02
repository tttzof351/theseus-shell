//! Transient theme picker. Only Enter writes to the active workspace.
use super::{
    Application, Interaction, ansi,
    config_edit::{ConfigPatch, patch_config_jsonc_text},
    picker::{self, PickerItem, PickerOutcome, PickerState, truncate_for_width},
};
use crate::{
    agent::{
        AgentConfig,
        config::{
            ConfigUpdate, ShellSettings,
            themes::{self, PRESETS, UiColors},
        },
    },
    common::terminal_colors::ColorUpdate,
    terminal_renderer::{CellStyle, RenderLine, TerminalColor, TerminalSize, VirtualCursor},
};
use crossterm::event::KeyEvent;
use serde_json::Value;
use std::io::{self, Write};

impl UiColors {
    pub(super) fn style(self, line: &mut RenderLine) {
        for span in [&mut line.prefix_styles, &mut line.styles] {
            span.map(|s| {
                s.ui_foreground = s.foreground;
                s.foreground = s.foreground.map(|c| self.color(c));
            });
        }
    }
}

fn matches_patch(base: &Value, patch: &Value) -> bool {
    match patch {
        Value::Object(fields) => fields.iter().all(|(k, v)| matches_patch(&base[k], v)),
        Value::String(s) if s.starts_with('#') && s.len() == 7 => {
            base.as_str().is_some_and(|v| v.eq_ignore_ascii_case(s))
        }
        _ => base == patch,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Terminal,
    Messages,
}

impl Section {
    fn patch(self, base: &Value, id: &str) -> Value {
        if self == Self::Messages && id == "Off" {
            return serde_json::json!({"shell_settings":{"message_backgrounds":false}});
        }
        let preset = PRESETS.iter().find(|p| p.name == id).expect("known theme");
        match self {
            Self::Terminal => themes::changes(base, preset),
            Self::Messages => themes::message_changes(base, preset),
        }
    }

    fn current(self, base: &Value) -> &'static str {
        if self == Self::Messages && base["shell_settings"]["message_backgrounds"] == false {
            return "Off";
        }
        PRESETS
            .iter()
            .find(|p| match self {
                Self::Terminal => matches_patch(base, &themes::terminal_changes(base, p)),
                Self::Messages => matches_patch(base, &themes::message_changes(base, p)),
            })
            .map_or("Custom", |p| p.name)
    }

    fn picker(self, base: &Value) -> PickerState {
        let current = self.current(base);
        let title = match self {
            Self::Terminal => "Themes · Terminal · 1/2",
            Self::Messages => "Message backgrounds · 2/2",
        };
        let mut items = vec![PickerItem {
            id: "Current".into(),
            label: "Current".into(),
            detail: match (self, current) {
                (Self::Messages, "System") => "Classic",
                _ => current,
            }
            .into(),
        }];
        if self == Self::Messages {
            items.push(PickerItem {
                id: "Off".into(),
                label: "Off".into(),
                detail: "Keep saved colors".into(),
            });
        }
        for p in PRESETS {
            let (label, detail) = match (self, p.name) {
                (Self::Messages, "System") => ("Classic", "Uncolored questions"),
                _ => (p.name, p.detail),
            };
            items.push(PickerItem {
                id: p.name.into(),
                label: label.into(),
                detail: detail.into(),
            });
        }
        let picker = PickerState::new(title, items, true);
        if self == Self::Messages {
            picker.with_selected_id(Some(current))
        } else {
            picker
        }
    }
}

pub(super) struct ThemePicker {
    section: Section,
    picker: PickerState,
    base: Value,
    preview: Option<ShellSettings>,
    before_search: usize,
    confirm: Option<&'static str>,
    limited: bool,
}

fn group_heading(name: &str, width: usize, ui: UiColors) -> RenderLine {
    // Keep both rules the same length and close to the list on wide screens.
    let width = width.min(32);
    let label = if width >= 18 {
        format!("{name} themes")
    } else {
        name.to_owned()
    };
    let rule = "─".repeat(width.saturating_sub(4 + label.len()));
    let mut line = RenderLine::plain(truncate_for_width(&format!("── {label} {rule}"), width));
    line.styles.map(|style| style.foreground = ui.muted);
    line.style_range(
        3,
        3 + label.len(),
        CellStyle {
            bold: true,
            ..Default::default()
        },
    );
    line
}

impl ThemePicker {
    fn new(config: &AgentConfig) -> Self {
        let base = themes::snapshot(config);
        let section = Section::Terminal;
        Self {
            section,
            picker: section.picker(&base),
            base,
            preview: None,
            before_search: 0,
            confirm: None,
            limited: false,
        }
    }
    fn choose_backgrounds(&mut self, config: &AgentConfig) {
        self.base = themes::snapshot(config);
        self.section = Section::Messages;
        self.picker = self.section.picker(&self.base);
        self.preview = None;
        self.confirm = None;
        self.before_search = self.picker.selected;
    }

    fn refresh(&mut self) -> io::Result<()> {
        self.confirm = None;
        if self.picker.query.is_empty() {
            self.before_search = self.picker.selected;
        } else {
            self.picker.filtered.retain(|&i| {
                self.picker.items[i]
                    .label
                    .to_ascii_lowercase()
                    .contains(&self.picker.query.to_ascii_lowercase())
            });
        }
        let selected = self.picker.selected_item().map(|i| i.id.as_str());
        self.preview = selected
            .filter(|id| *id != "Current")
            .map(|id| themes::preview(&self.base, &self.section.patch(&self.base, id)))
            .transpose()?;
        Ok(())
    }
    pub(super) fn paste(&mut self, text: &str) -> io::Result<()> {
        self.picker
            .query
            .extend(text.trim().chars().filter(|c| !c.is_control()));
        self.picker.refresh();
        self.refresh()
    }
    pub(super) fn settings<'a>(&'a self, original: &'a ShellSettings) -> &'a ShellSettings {
        self.preview.as_ref().unwrap_or(original)
    }
    fn save(&mut self, path: &std::path::Path, id: &str) -> io::Result<Option<AgentConfig>> {
        let patch = self.section.patch(&self.base, id);
        if self.confirm.is_none() && id != "Off" && !matches_patch(&self.base, &patch) {
            let current = Section::Terminal.current(&self.base);
            let custom_terminal = self.section == Section::Terminal
                && (current == "Custom"
                    || (current == "System"
                        && id != "System"
                        && ["canvas", "text", "code", "caret"]
                            .iter()
                            .any(|k| self.base["palette"].get(k).is_some())));
            let custom_messages = !PRESETS.iter().any(|p| {
                let mut expected = themes::message_changes(&self.base, p);
                let shell = &self.base["shell_settings"];
                expected["shell_settings"]["message_backgrounds"] =
                    shell["message_backgrounds"].clone();
                // Previous versions omitted the user fill from every preset.
                if shell["message_palette"]["user"].is_null() {
                    let user = &mut expected["shell_settings"]["message_palette"]["user"];
                    if let Some(name) = user
                        .take()
                        .as_str()
                        .and_then(|s| s.strip_prefix("#palette:"))
                    {
                        expected["palette"].as_object_mut().unwrap().remove(name);
                    }
                }
                matches_patch(&self.base, &expected)
            });
            if custom_terminal || custom_messages {
                self.confirm = Some(match self.section {
                    Section::Terminal => "Replace custom colors and message backgrounds?",
                    Section::Messages => "Replace custom message backgrounds?",
                });
                return Ok(None);
            }
        }
        let update = ConfigUpdate::start(path)?;
        let text = update.read_settings()?;
        let latest = AgentConfig::from_jsonc(&text)?;
        let snapshot = themes::snapshot(&latest);
        if snapshot != self.base {
            self.base = snapshot;
            self.picker.items[0].detail = self.section.current(&self.base).into();
            self.refresh()?;
            self.confirm = Some("Colors changed on disk. Replace them with this preview?");
            return Ok(None);
        }
        if matches_patch(&self.base, &patch) {
            return Ok(Some(latest));
        }
        let patched = patch_config_jsonc_text(&text, ConfigPatch::Theme(patch))?;
        update.commit(&patched).map(Some)
    }

    pub(super) fn render(
        &mut self,
        size: TerminalSize,
        original: &ShellSettings,
    ) -> (Vec<RenderLine>, VirtualCursor, bool) {
        // Reserve space for the example, section labels and the invoking prompt.
        let rows = size.height.saturating_sub(14).max(1);
        let (mut lines, _, _) = self.picker.render_lines(rows, size.width);
        lines.pop();
        let settings = self.settings(original);
        let width = size.width.saturating_sub(1);
        let plain = |s: &str| RenderLine::plain(truncate_for_width(s, width));
        let ui = settings.appearance.ui;
        if self.picker.query.is_empty() {
            let visible = self.picker.visible_range(rows);
            if visible.len() < self.picker.items.len() {
                let current = if visible.start > 0 {
                    format!(" · Current — {}", self.picker.items[0].detail)
                } else {
                    String::new()
                };
                lines[0] = plain(&format!(
                    "{} ({}/{}){current}",
                    self.picker.title,
                    self.picker.selected + 1,
                    self.picker.items.len()
                ));
            }
            // Light and Dark lead their groups. Anchor the heading to the first
            // visible member even when the start of the group is above the viewport.
            let items = &self.picker.items;
            let mut end = items.len();
            for label in ["Dark", "Light"] {
                let Some(start) = items.iter().position(|p| p.id == label) else {
                    continue;
                };
                let first = visible.start.max(start);
                if first < end.min(visible.end) {
                    lines.insert(2 + first - visible.start, group_heading(label, width, ui));
                }
                end = start;
            }
        }
        let [fg, bg, _] = settings.appearance.terminal;
        let palette = settings.message_palette;
        let enabled = super::colors_enabled();
        let colored = settings.message_backgrounds && enabled;
        let mut sample = Vec::new();
        let mut prompt = plain("alex mail> Run the tests");
        for (start, end, color) in [
            (0, 4, TerminalColor::Cyan),
            (5, 9, TerminalColor::Magenta),
            (18, 24, TerminalColor::BrightBlack),
        ] {
            prompt.style_range(
                start,
                end,
                CellStyle {
                    bold: start < 9,
                    foreground: Some(color),
                    ..Default::default()
                },
            );
        }
        sample.push((prompt, palette.user));
        let mut reasoning = plain("Checking the timeout…");
        reasoning.styles.map(|style| {
            style.italic = true;
            style.foreground = ui.muted.or(Some(TerminalColor::BrightBlack));
        });
        sample.push((reasoning, palette.llm_reasoning));
        let mut command = plain("cargo test --locked");
        ansi::style_shell_lines(
            std::slice::from_mut(&mut command),
            "cargo test --locked",
            &settings.shell_highlight,
        );
        sample.push((command, palette.tool_call));
        for (text, c) in [
            ("- timeout = 60", TerminalColor::Red),
            ("+ timeout = 120", TerminalColor::Green),
        ] {
            let mut line = plain(text);
            line.styles.map(|style| style.foreground = Some(c));
            sample.push((line, palette.tool_output));
        }
        let answer = if width >= 27 {
            ansi::ansi_render_lines(&ansi::render_markdown(
                "Timeout set to `120 minutes`.",
                ui.inline_code,
            ))
            .into_iter()
            .next()
            .unwrap_or_else(|| plain("120 minutes"))
        } else {
            plain("120 minutes")
        };
        sample.push((answer, palette.llm_content));
        if let Some(warning) = self.confirm {
            lines.push(plain(warning));
        }
        if self.limited {
            lines.push(plain(
                "Terminal colors unavailable or limited. Preview only where supported.",
            ));
        }
        let room = size.height.saturating_sub(lines.len() + 2);
        if room < sample.len() {
            // Keep the response visible when there is only space for part of the demo.
            // Drop reasoning before the tool preview on short screens.
            sample.remove(1);
            let last = sample.pop().unwrap();
            sample.truncate(room.saturating_sub(1));
            sample.push(last);
        }
        for (mut line, tint) in sample.into_iter().take(room) {
            if !enabled {
                lines.push(RenderLine::plain(line.text));
                continue;
            }
            line.styles.map(|style| {
                style.foreground = style.foreground.map(|c| ui.color(c)).or(fg);
            });
            if let Some(fill) = tint.filter(|_| colored) {
                super::output_document::style_message(
                    std::slice::from_mut(&mut line),
                    fill,
                    fg,
                    false,
                    false,
                );
            } else {
                line.styles.line_background = bg;
                line.styles.map(|style| style.background = bg);
            }
            lines.push(line);
        }
        lines.push(plain(if self.confirm.is_some() {
            "Enter: confirm · Esc/Ctrl+C: cancel"
        } else {
            match self.section {
                Section::Terminal => "↑/↓ Preview · Enter Apply & continue · Esc Cancel",
                Section::Messages => "↑/↓ Preview · Enter Apply · Esc Keep current",
            }
        }));
        picker::frame(lines)
    }
}

impl Application {
    pub(super) fn open_themes(&mut self) {
        self.interaction = Interaction::Themes(Box::new(ThemePicker::new(&self.config)));
    }
    pub(super) fn sync_colors(
        &mut self,
        out: &mut impl Write,
        force: bool,
    ) -> io::Result<ColorUpdate> {
        let original = &self.config.shell_settings;
        let settings = match &self.interaction {
            Interaction::Themes(m) => m.settings(original),
            _ => original,
        };
        if !super::colors_enabled() {
            return Ok(ColorUpdate {
                limited: true,
                foreground: None,
                repaint: false,
            });
        }
        self.terminal
            .as_ref()
            .unwrap()
            .sync_colors(out, settings.appearance.terminal, force)
    }

    pub(super) fn set_theme_limited(&mut self, limited: bool) -> bool {
        let Interaction::Themes(menu) = &mut self.interaction else {
            return false;
        };
        std::mem::replace(&mut menu.limited, limited) != limited
    }
    pub(super) fn theme_key(&mut self, key: KeyEvent) -> io::Result<bool> {
        let Interaction::Themes(menu) = &mut self.interaction else {
            unreachable!()
        };
        let searching = !menu.picker.query.is_empty();
        match menu.picker.handle_key(key) {
            PickerOutcome::Changed => {
                if searching && menu.picker.query.is_empty() {
                    menu.picker.selected = menu.before_search;
                }
                menu.refresh()?;
                return Ok(true);
            }
            PickerOutcome::Unchanged => return Ok(false),
            PickerOutcome::Cancel => {}
            PickerOutcome::Submit(id) if id == "Current" => {
                if menu.section == Section::Terminal {
                    menu.choose_backgrounds(&self.config);
                    return Ok(true);
                }
            }
            PickerOutcome::Submit(id) => match menu.save(&self.config_path, &id) {
                Ok(None) => return Ok(true),
                Ok(Some(config)) => {
                    self.config.palette = config.palette;
                    let shell = &mut self.config.shell_settings;
                    shell.appearance = config.shell_settings.appearance;
                    shell.message_backgrounds = config.shell_settings.message_backgrounds;
                    shell.message_palette = config.shell_settings.message_palette;
                    shell.shell_highlight = config.shell_settings.shell_highlight;
                    let first_step = menu.section == Section::Terminal;
                    if first_step {
                        menu.choose_backgrounds(&self.config);
                    }
                    self.refresh_prompt();
                    if first_step {
                        return Ok(true);
                    }
                }
                Err(e) => self.append_text(&format!("Cannot save theme: {e}\n")),
            },
        }
        if self.active_operation.is_some() {
            self.interaction =
                Interaction::Editor(super::editor::UnifiedEditor::command(&self.history.entries));
        } else {
            self.return_to_command_editor();
            self.finish_pending_command_log();
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn theme_group_headings_stand_apart_and_fit_narrow_windows() {
        let config = AgentConfig::default_empty();
        let mut menu = ThemePicker::new(&config);
        for cols in [80, 24, 12] {
            let (lines, _, _) = menu.render(TerminalSize::new(cols, 24), &config.shell_settings);
            for (index, label) in [(4, "Light"), (12, "Dark")] {
                let line = &lines[index];
                assert!(line.text.starts_with(&format!("── {label}")));
                assert!(line.text.chars().count() < usize::from(cols));
                assert!(line.styles[3].bold);
                assert!(!line.styles[0].bold);
            }
        }
        menu.paste("porcelain").unwrap();
        let (lines, _, _) = menu.render(TerminalSize::new(80, 24), &config.shell_settings);
        assert!(lines[2].text.starts_with("> Porcelain"));
        assert!(!lines.iter().any(|line| line.text.starts_with("──")));
    }

    #[test]
    fn theme_scroll_keeps_groups_selection_and_preview_on_both_steps() {
        let config = AgentConfig::default_empty();
        let mut menu = ThemePicker::new(&config);
        for section in [Section::Terminal, Section::Messages] {
            if section == Section::Messages {
                menu.choose_backgrounds(&config);
            }
            for height in [16, 24, 40] {
                for index in 0..menu.picker.items.len() {
                    menu.picker.selected = index;
                    menu.refresh().unwrap();
                    let (lines, _, _) =
                        menu.render(TerminalSize::new(80, height), &config.shell_settings);
                    let selected = &menu.picker.items[index].label;
                    let row = lines
                        .iter()
                        .position(|l| l.text.starts_with(&format!("> {selected} —")))
                        .unwrap();
                    let heading = lines[..row].iter().rev().find(|l| l.text.starts_with("──"));
                    match selected.as_str() {
                        "Sage" | "Blossom" | "Glacier" => {
                            assert!(heading.unwrap().text.contains("Light themes"))
                        }
                        "Forest" | "Nebula" | "Espresso" => {
                            assert!(heading.unwrap().text.contains("Dark themes"))
                        }
                        _ => {}
                    }
                    assert!(lines.len() < usize::from(height));
                    assert!(lines.iter().any(|l| l.text.contains("120 minutes")));
                }
            }
        }
    }

    // Inspect the file written by /themes, before loading resolves references.
    fn assert_rgb_only_in_palette(text: &str, terminal: &str, messages: &str) {
        fn check(value: &Value, path: &str) {
            match value {
                Value::Object(map) => {
                    for (name, value) in map {
                        check(value, &format!("{path}.{name}"));
                    }
                }
                Value::Array(items) => {
                    for (i, value) in items.iter().enumerate() {
                        check(value, &format!("{path}[{i}]"));
                    }
                }
                Value::String(s) => assert!(
                    !matches!(TerminalColor::parse(s), Some(TerminalColor::Rgb(..))),
                    "unexpected RGB literal {s} at {path}"
                ),
                _ => {}
            }
        }
        let mut root: Value = serde_json::from_str(text).unwrap();
        let palette = root.as_object_mut().unwrap().remove("palette").unwrap();
        assert!(palette.as_object().is_some_and(|map| !map.is_empty()));
        check(&root, &format!("{terminal}/{messages}"));
    }

    #[test]
    fn applying_any_theme_writes_rgb_only_in_the_root_palette() {
        let config = AgentConfig::default_empty();
        let base = themes::snapshot(&config);
        for preset in PRESETS {
            let patch = Section::Terminal.patch(&base, preset.name);
            let text =
                patch_config_jsonc_text(&config.to_jsonc(), ConfigPatch::Theme(patch)).unwrap();
            assert_rgb_only_in_palette(&text, preset.name, preset.name);
        }
    }

    #[test]
    fn theme_message_colors_are_independent_and_do_not_overwrite_shared_names() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        root["palette"]["message-user"] = "#abcdef".into();
        root["palette"]["message-tool-call"] = "#123456".into();
        root["shell_settings"]["message_palette"]["tool_call"] =
            "#palette:message-tool-call".into();
        root["shell_settings"]["shell_highlight"]["command"] =
            serde_json::json!(["bold", "#palette:message-tool-call"]);
        let snapshot = themes::snapshot(&AgentConfig::from_jsonc(&root.to_string()).unwrap());
        let patch = Section::Messages.patch(&snapshot, "Mist");
        let text = patch_config_jsonc_text(&root.to_string(), ConfigPatch::Theme(patch)).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["palette"]["message-user"], "#abcdef");
        assert_eq!(saved["palette"]["message-tool-call"], "#123456");
        assert_eq!(saved["palette"]["message-user-2"], "#E6DEF2");
        assert_eq!(saved["palette"]["message-tool-call-2"], "#F3E3D5");
        let config = AgentConfig::from_jsonc(&text).unwrap();
        let base = themes::snapshot(&config);
        assert_eq!(Section::Messages.current(&base), "Mist");
        saved["palette"]["message-llm-reasoning"] = "#abcdef".into();
        let edited = AgentConfig::from_jsonc(&saved.to_string()).unwrap();
        let fills = edited.shell_settings.message_palette;
        assert_eq!(fills.llm_reasoning, TerminalColor::parse("#abcdef"));
        assert_eq!(fills.llm_content, TerminalColor::parse("#D5EBE6"));
        assert_eq!(
            Section::Messages.current(&themes::snapshot(&edited)),
            "Custom"
        );
        let mut picker = ThemePicker::new(&edited);
        picker.choose_backgrounds(&edited);
        assert!(
            picker
                .save(std::path::Path::new("unused"), "Mist")
                .unwrap()
                .is_none()
        );
        assert_eq!(picker.confirm, Some("Replace custom message backgrounds?"));
    }

    #[test]
    fn themes_preview_matches_saved_config_across_all_transitions() {
        let mut names = HashSet::new();
        let config = AgentConfig::default_empty();
        let initial = themes::snapshot(&config);
        assert_eq!(Section::Terminal.current(&initial), "System");
        for preset in PRESETS {
            assert!(names.insert(preset.name));
            let patch = themes::changes(&initial, preset);
            let text =
                patch_config_jsonc_text(&config.to_jsonc(), ConfigPatch::Theme(patch.clone()))
                    .unwrap();
            let saved = AgentConfig::from_jsonc(&text).unwrap();
            let snapshot = themes::snapshot(&saved);
            let preview = themes::preview(&initial, &patch).unwrap();
            assert_eq!(saved.shell_settings.appearance, preview.appearance);
            assert_eq!(
                saved.shell_settings.shell_highlight,
                preview.shell_highlight
            );
            assert_eq!(
                saved.shell_settings.message_palette,
                preview.message_palette
            );
            assert_eq!(saved.shell_settings.tool_output_lines, Some(5));
            assert_eq!(Section::Terminal.current(&snapshot), preset.name);
            assert_eq!(
                themes::snapshot(&AgentConfig::from_jsonc(&saved.to_jsonc()).unwrap()),
                snapshot
            );
            for next in PRESETS {
                let from_preset =
                    themes::preview(&snapshot, &themes::changes(&snapshot, next)).unwrap();
                let direct = themes::preview(&initial, &themes::changes(&initial, next)).unwrap();
                assert_eq!(from_preset, direct, "{} to {}", preset.name, next.name);
            }
        }
    }

    #[test]
    fn theme_pairs_preselect_their_backgrounds_and_allow_independent_overrides() {
        let config = AgentConfig::default_empty();
        let base = themes::snapshot(&config);
        for theme in PRESETS {
            let text = patch_config_jsonc_text(
                &config.to_jsonc(),
                ConfigPatch::Theme(themes::changes(&base, theme)),
            )
            .unwrap();
            let saved = AgentConfig::from_jsonc(&text).unwrap();
            let mut menu = ThemePicker::new(&config);
            menu.paste("light").unwrap();
            menu.choose_backgrounds(&saved);
            assert!(menu.picker.query.is_empty());
            assert_eq!(menu.picker.selected_item().unwrap().id, theme.name);
            assert_eq!(menu.settings(&saved.shell_settings), &saved.shell_settings);
            for fills in PRESETS {
                let patch = menu.section.patch(&menu.base, fills.name);
                let preview = themes::preview(&menu.base, &patch).unwrap();
                let updated = patch_config_jsonc_text(&text, ConfigPatch::Theme(patch)).unwrap();
                assert_rgb_only_in_palette(&updated, theme.name, fills.name);
                let applied = AgentConfig::from_jsonc(&updated).unwrap();
                let snapshot = themes::snapshot(&applied);
                for (name, value) in menu.base["palette"].as_object().unwrap() {
                    if !name.starts_with("message-") {
                        assert_eq!(&snapshot["palette"][name], value);
                    }
                }
                for value in snapshot["shell_settings"]["message_palette"]
                    .as_object()
                    .unwrap()
                    .values()
                {
                    if !value.is_null() {
                        let name = value.as_str().unwrap().strip_prefix("#palette:").unwrap();
                        assert!(snapshot["palette"][name].is_string());
                    }
                }
                assert_eq!(
                    applied.shell_settings.appearance,
                    saved.shell_settings.appearance
                );
                assert_eq!(
                    applied.shell_settings.shell_highlight,
                    saved.shell_settings.shell_highlight
                );
                assert_eq!(
                    applied.shell_settings.message_palette,
                    preview.message_palette
                );
                assert_eq!(Section::Terminal.current(&snapshot), theme.name);
                assert_eq!(Section::Messages.current(&snapshot), fills.name);
            }
            let off = themes::preview(&menu.base, &menu.section.patch(&menu.base, "Off")).unwrap();
            assert!(!off.message_backgrounds);
            assert_eq!(off.message_palette, saved.shell_settings.message_palette);
        }
    }

    #[test]
    fn themes_patch_preserves_comments_disabled_roles_attributes_and_unrelated_settings() {
        let text = AgentConfig::default_empty()
            .to_jsonc()
            .replace(
                "\"#palette:bright-red\"",
                r##"["bold", /* keep */ "#123456"]"##,
            )
            .replace("\"#palette:pale-blue\"", "null")
            .replace(
                "\"message_backgrounds\": true",
                "\"message_backgrounds\": false",
            )
            .replace("\"palette\": {", r##""palette": {"accent":"#123456","##)
            .replace(
                "\"ui_colors\": {}",
                r##""ui_colors": {"future": "#123456"}"##,
            );
        let base = themes::snapshot(&AgentConfig::from_jsonc(&text).unwrap());
        assert_eq!(Section::Terminal.current(&base), "Custom");
        let patch = themes::terminal_changes(&base, &PRESETS[1]);
        let patched = patch_config_jsonc_text(&text, ConfigPatch::Theme(patch)).unwrap();
        assert!(patched.contains("/* keep */"));
        assert!(patched.contains("\"future\"") && patched.contains("\"accent\""));
        let settings = AgentConfig::from_jsonc(&patched).unwrap().shell_settings;
        assert!(!settings.message_backgrounds);
        assert_eq!(settings.message_palette.tool_output, None);
        assert!(patched.contains(r##"["bold", /* keep */ "#palette:bright-red"]"##));
    }

    #[test]
    fn themes_validate_terminal_fields() {
        for value in [
            r##""#palette:missing""##,
            r#""red""#,
            r##""#notrgb""##,
            "false",
            "42",
        ] {
            let text = AgentConfig::default_empty()
                .to_jsonc()
                .replace("\"cursor\": null", &format!("\"cursor\": {value}"));
            assert!(
                AgentConfig::from_jsonc(&text)
                    .unwrap_err()
                    .to_string()
                    .contains("shell_settings.cursor")
            );
        }
    }
}
