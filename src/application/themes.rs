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

fn current(base: &Value) -> &'static str {
    PRESETS
        .iter()
        .find(|p| matches_patch(base, &themes::changes(base, p)))
        .map_or("Custom", |p| p.name)
}

pub(super) struct ThemePicker {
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
        let mut items = vec![PickerItem {
            id: "Current".into(),
            label: "Current".into(),
            detail: current(&base).into(),
        }];
        items.extend(PRESETS.iter().map(|p| PickerItem {
            id: p.name.into(),
            label: p.name.into(),
            detail: p.detail.into(),
        }));
        Self {
            picker: PickerState::new("Themes", items, true),
            base,
            preview: None,
            before_search: 0,
            confirm: None,
            limited: false,
        }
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
        self.preview = PRESETS
            .iter()
            .find(|p| Some(p.name) == selected)
            .map(|p| themes::preview(&self.base, &themes::changes(&self.base, p)))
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
        let preset = PRESETS
            .iter()
            .find(|p| p.name == id)
            .expect("known picker item");
        let patch = themes::changes(&self.base, preset);
        let previous = self.picker.items[0].detail.as_str();
        if self.confirm.is_none()
            && (previous == "Custom"
                || (previous == "System"
                    && ["canvas", "text", "code", "caret"]
                        .iter()
                        .any(|k| self.base["palette"].get(k).is_some())
                    && id != "System"))
        {
            self.confirm = Some("Replace custom terminal, UI, syntax and shared palette colors?");
            return Ok(None);
        }
        let update = ConfigUpdate::start(path)?;
        let text = update.read_settings()?;
        let latest = AgentConfig::from_jsonc(&text)?;
        let snapshot = themes::snapshot(&latest);
        if snapshot != self.base {
            self.base = snapshot;
            self.picker.items[0].detail = current(&self.base).into();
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
        let rows = size.height.saturating_sub(12).max(1);
        let (mut lines, _, _) = self.picker.render_lines(rows, size.width);
        lines.pop();
        let settings = self.settings(original);
        let width = size.width.saturating_sub(1);
        let plain = |s: &str| RenderLine::plain(truncate_for_width(s, width));
        let ui = settings.appearance.ui;
        if self.picker.query.is_empty() && rows >= self.picker.items.len() {
            lines.insert(8, group_heading("Dark", width, ui));
            lines.insert(4, group_heading("Light", width, ui));
        }
        let [fg, bg, _] = settings.appearance.terminal;
        let palette = settings.message_palette;
        let enabled = super::colors_enabled();
        let colored = original.message_backgrounds && enabled;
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
        sample.push((prompt, None));
        let mut command = plain("cargo test --locked");
        ansi::style_shell_lines(
            std::slice::from_mut(&mut command),
            "cargo test --locked",
            &settings.shell_highlight,
        );
        sample.push((command, palette.tool_call));
        for (text, c) in [
            ("error: timeout too short", TerminalColor::Red),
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
            let last = sample.pop().unwrap();
            sample.truncate(room.saturating_sub(1));
            sample.push(last);
        }
        for (mut line, tint) in sample.into_iter().take(room) {
            if !enabled {
                lines.push(RenderLine::plain(line.text));
                continue;
            }
            let fill = tint.filter(|_| colored).or(bg);
            line.styles.line_background = fill;
            line.styles.map(|style| {
                style.background = fill;
                style.foreground = style.foreground.map(|c| ui.color(c)).or(fg);
            });
            lines.push(line);
        }
        lines.push(plain(if self.confirm.is_some() {
            "Enter: confirm · Esc/Ctrl+C: cancel"
        } else {
            "↑/↓ Preview · Enter Apply · Esc/Ctrl+C Cancel"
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
            PickerOutcome::Submit(id) if id == "Current" => {}
            PickerOutcome::Submit(id) => match menu.save(&self.config_path, &id) {
                Ok(None) => return Ok(true),
                Ok(Some(config)) => {
                    self.config.palette = config.palette;
                    let shell = &mut self.config.shell_settings;
                    shell.appearance = config.shell_settings.appearance;
                    shell.message_palette = config.shell_settings.message_palette;
                    shell.shell_highlight = config.shell_settings.shell_highlight;
                    self.refresh_prompt();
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
            for (index, label) in [(4, "Light"), (9, "Dark")] {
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
    fn themes_preview_matches_saved_config_across_all_transitions() {
        let mut names = HashSet::new();
        let config = AgentConfig::default_empty();
        let initial = themes::snapshot(&config);
        assert_eq!(current(&initial), "System");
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
            assert_eq!(current(&snapshot), preset.name);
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
        assert_eq!(current(&base), "Custom");
        let patch = themes::changes(&base, &PRESETS[1]);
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
