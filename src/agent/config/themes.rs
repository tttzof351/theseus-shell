//! Presets expand to ordinary JSONC fields. No theme name is persisted.
use super::{AgentConfig, ShellSettings, jsonc, palette::Palette};
use crate::terminal_renderer::TerminalColor;
pub use crate::terminal_renderer::UiColors;
use serde_json::{Map, Value, json};
use std::io;

pub(super) const FIELDS: [&str; 4] = ["foreground", "background", "cursor", "ui_colors"];
pub(crate) const UI_FIELDS: [&str; 6] = [
    "user",
    "directory",
    "error",
    "success",
    "inline_code",
    "muted",
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    // OSC 10, 11, 12 in protocol order.
    pub terminal: [Option<TerminalColor>; 3],
    pub ui: UiColors,
}

impl Appearance {
    pub(super) fn read(shell: &Map<String, Value>, palette: &mut Palette) -> io::Result<Self> {
        let mut read = |v: &Value, name: &str| -> io::Result<Option<TerminalColor>> {
            if v.is_null() {
                return Ok(None);
            }
            let field = format!("shell_settings.{name}");
            let invalid = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{field} must be #RRGGBB, a reference to RGB, or null"),
                )
            };
            let literal = palette.resolve(v.as_str().ok_or_else(invalid)?, &field)?;
            match TerminalColor::parse(&literal) {
                Some(c @ TerminalColor::Rgb(..)) => Ok(Some(c)),
                _ => Err(invalid()),
            }
        };
        let mut result = Self::default();
        for (slot, key) in result.terminal.iter_mut().zip(FIELDS) {
            if let Some(v) = shell.get(key) {
                *slot = read(v, key)?;
            }
        }
        if let Some(v) = shell.get("ui_colors") {
            let fields = v.as_object().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "shell_settings.ui_colors must be an object",
                )
            })?;
            let ui = &mut result.ui;
            for (slot, key) in [
                &mut ui.user,
                &mut ui.directory,
                &mut ui.error,
                &mut ui.success,
                &mut ui.inline_code,
                &mut ui.muted,
            ]
            .into_iter()
            .zip(UI_FIELDS)
            {
                if let Some(v) = fields.get(key) {
                    *slot = read(v, &format!("ui_colors.{key}"))?;
                }
            }
        }
        Ok(result)
    }
    pub(super) fn to_json(self, palette: &Palette) -> Value {
        let mut value = json!({"ui_colors":{}});
        for (slot, key) in self.terminal.into_iter().zip(FIELDS) {
            value[key] =
                json!(slot.map(|c| palette.encode(&format!("shell_settings.{key}"), &c.literal())));
        }
        let ui = self.ui;
        for (slot, key) in [
            ui.user,
            ui.directory,
            ui.error,
            ui.success,
            ui.inline_code,
            ui.muted,
        ]
        .into_iter()
        .zip(UI_FIELDS)
        {
            if let Some(c) = slot {
                value["ui_colors"][key] =
                    json!(palette.encode(&format!("shell_settings.ui_colors.{key}"), &c.literal()));
            }
        }
        value
    }
}

pub(crate) struct Preset {
    pub name: &'static str,
    pub detail: &'static str,
    // Canvas, text, accent, directory, error, success, code.
    colors: Option<[u32; 7]>,
    // User question, tool call, tool output, agent response.
    messages: Option<[u32; 4]>,
}

pub(crate) const PRESETS: &[Preset] = &[
    Preset {
        name: "System",
        detail: "Terminal defaults",
        colors: None,
        messages: None,
    },
    Preset {
        name: "Light",
        detail: "White",
        colors: Some([
            0xFFFFFF, 0x202A34, 0x006789, 0x862CAC, 0xA6273D, 0x14643A, 0x485C73,
        ]),
        messages: Some([0xF2EBFF, 0xFFF0DF, 0xEAF3FF, 0xEAF8EE]),
    },
    Preset {
        name: "Paper",
        detail: "Warm ivory",
        colors: Some([
            0xFAF3E5, 0x382E26, 0x176256, 0x864124, 0x9B2634, 0x285C32, 0x615240,
        ]),
        messages: Some([0xF1E3E7, 0xF7E0C3, 0xEAE6DB, 0xE3EDDA]),
    },
    Preset {
        name: "Mist",
        detail: "Cool gray",
        colors: Some([
            0xE9EFF5, 0x1D3045, 0x07596B, 0x574194, 0x9F2438, 0x135B43, 0x40566B,
        ]),
        messages: Some([0xE6DEF2, 0xF3E3D5, 0xD8E4F5, 0xD5EBE6]),
    },
    Preset {
        name: "Porcelain",
        detail: "Soft lilac",
        colors: Some([
            0xFCF8FF, 0x30233C, 0x673192, 0x943263, 0x9A1C43, 0x145C51, 0x644A71,
        ]),
        messages: Some([0xF4EBDA, 0xFAE5EB, 0xEAE2FA, 0xE0F2EF]),
    },
    Preset {
        name: "Sage",
        detail: "Pale eucalyptus",
        colors: Some([
            0xEEF5E9, 0x20342E, 0x006053, 0x774321, 0x9B263F, 0x245A25, 0x455D52,
        ]),
        messages: Some([0xE0ECCF, 0xF7E5CB, 0xD9EBEE, 0xD1EADB]),
    },
    Preset {
        name: "Blossom",
        detail: "Rose quartz",
        colors: Some([
            0xFFF2F4, 0x3E2531, 0x972752, 0x593C8B, 0xA11F25, 0x116043, 0x69485C,
        ]),
        messages: Some([0xFADCE8, 0xFFE5D6, 0xEBE1F7, 0xE2EFEB]),
    },
    Preset {
        name: "Glacier",
        detail: "Ice blue",
        colors: Some([
            0xEDF9FF, 0x102F46, 0x005591, 0x00635F, 0xA42340, 0x14613A, 0x365771,
        ]),
        messages: Some([0xDBE8FF, 0xF3E6FC, 0xD0EAF6, 0xD1F2F0]),
    },
    Preset {
        name: "Dark",
        detail: "Graphite",
        colors: Some([
            0x1E1E2E, 0xE2E5F2, 0x94E2D5, 0xF5C2E7, 0xFF96AA, 0xA6E3A1, 0xB1B8D1,
        ]),
        messages: Some([0x352E49, 0x403029, 0x233249, 0x203732]),
    },
    Preset {
        name: "Ocean",
        detail: "Deep blue",
        colors: Some([
            0x091F34, 0xD6EDFA, 0x5DE4DB, 0xACC3FF, 0xFF97A6, 0x84E5BE, 0xA5C3DB,
        ]),
        messages: Some([0x282F51, 0x353441, 0x103552, 0x0C3B41]),
    },
    Preset {
        name: "Ember",
        detail: "Warm charcoal",
        colors: Some([
            0x261F1D, 0xF0E5D4, 0xFFC57A, 0xE7AB9A, 0xFF9186, 0xBCE694, 0xC8B8A6,
        ]),
        messages: Some([0x422C35, 0x483121, 0x30313A, 0x2D382A]),
    },
    Preset {
        name: "Ink",
        detail: "High contrast",
        colors: Some([
            0x07090B, 0xF9FAFB, 0x70E6FF, 0xFBDC6A, 0xFF94AD, 0x81FFC1, 0xC8CCD2,
        ]),
        messages: Some([0x281D39, 0x36260E, 0x122740, 0x0D3123]),
    },
    Preset {
        name: "Forest",
        detail: "Deep pine",
        colors: Some([
            0x10241E, 0xDEF3E4, 0x8DE5BD, 0xF2D383, 0xFF9F96, 0xADE58B, 0xA6C9BD,
        ]),
        messages: Some([0x264433, 0x3D3720, 0x183C41, 0x174336]),
    },
    Preset {
        name: "Nebula",
        detail: "Midnight violet",
        colors: Some([
            0x211731, 0xF1E7FF, 0xD9A4FF, 0x83DDF9, 0xFFA5BF, 0x84E5BF, 0xC9B3E6,
        ]),
        messages: Some([0x42274F, 0x49253D, 0x282D55, 0x2C2248]),
    },
    Preset {
        name: "Espresso",
        detail: "Roasted coffee",
        colors: Some([
            0x251914, 0xF8E8D6, 0xF5BF83, 0xEDAED5, 0xFF9D93, 0xBBDD8D, 0xCFBAA7,
        ]),
        messages: Some([0x482932, 0x462F1C, 0x323037, 0x333721]),
    },
];

impl Preset {
    pub fn patch(&self) -> Value {
        let mut palette = Palette::default().to_json();
        let mut shell = json!({"background":null,"foreground":null,"cursor":null,"ui_colors":{}});
        for key in UI_FIELDS {
            shell["ui_colors"][key] = Value::Null;
        }
        if let Some([bg, fg, user, dir, red, green, code]) = self.colors {
            for (name, rgb) in [
                ("canvas", bg),
                ("text", fg),
                ("caret", fg),
                ("code", code),
                ("cyan", user),
                ("bright-cyan", user),
                ("magenta", dir),
                ("bright-magenta", dir),
                ("green", green),
                ("bright-green", green),
                ("red", red),
                ("bright-red", red),
                ("bright-black", code),
                ("yellow", dir),
                ("bright-yellow", dir),
                ("blue", user),
                ("bright-blue", user),
                ("orange", dir),
            ] {
                palette[name] = json!(format!("#{rgb:06X}"));
            }
            for (key, name) in FIELDS.iter().zip(["text", "canvas", "caret"]) {
                shell[*key] = json!(format!("#palette:{name}"));
            }
            for (key, name) in UI_FIELDS.into_iter().zip([
                "cyan",
                "magenta",
                "red",
                "green",
                "code",
                "bright-black",
            ]) {
                shell["ui_colors"][key] = json!(format!("#palette:{name}"));
            }
        }
        // Keep unrelated, possibly user-defined palette names untouched.
        for name in [
            "white",
            "bright-white",
            "black",
            "pale-orange",
            "pale-blue",
            "pale-green",
        ] {
            palette.as_object_mut().unwrap().remove(name);
        }
        json!({"palette":palette,"shell_settings":shell})
    }
}

// Compare only owned keys, including their references. A custom alias must
// never be silently replaced just because it currently resolves to the same RGB.
pub(crate) fn snapshot(config: &AgentConfig) -> Value {
    let settings = &config.shell_settings;
    let colors = &config.palette;
    let mut shell = settings.appearance.to_json(colors);
    shell["message_backgrounds"] = json!(settings.message_backgrounds);
    shell["message_palette"] = settings.message_palette.to_json(colors);
    shell["shell_highlight"] =
        jsonc::shell_highlight_palette_json(&settings.shell_highlight, colors);
    let palette = colors.to_json();
    json!({"shell_settings":shell,"palette":palette})
}

// Replace color tags only. Keep attributes, disabled tokens and user-only styles.
pub(crate) fn terminal_changes(base: &Value, preset: &Preset) -> Value {
    let mut patch = preset.patch();
    let defaults = jsonc::shell_highlight_palette_json(
        &ShellSettings::default().shell_highlight,
        &Palette::default(),
    );
    let mut highlights = json!({});
    for (key, default) in defaults.as_object().unwrap() {
        let Some(target) = default.as_str().or_else(|| {
            default
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .find(|s| s.starts_with("#palette:"))
        }) else {
            continue;
        };
        if !target.starts_with("#palette:") {
            continue;
        }
        let mut value = base["shell_settings"]["shell_highlight"][key].clone();
        let replace = |v: &mut Value| {
            if v.as_str()
                .is_some_and(|s| s.starts_with("#palette:") || TerminalColor::parse(s).is_some())
            {
                *v = json!(target);
            }
        };
        if let Some(array) = value.as_array_mut() {
            array.iter_mut().for_each(replace);
        } else {
            replace(&mut value);
        }
        highlights[key] = value;
    }
    patch["shell_settings"]["shell_highlight"] = highlights;
    patch
}

// A theme applies both layers together. A later message-only change
// cannot affect the terminal, even when a palette name is shared.
pub(crate) fn changes(base: &Value, preset: &Preset) -> Value {
    let mut patch = terminal_changes(base, preset);
    let mut updated = base.clone();
    merge(&mut updated, &patch);
    merge(&mut patch, &message_changes(&updated, preset));
    patch
}

impl Preset {
    pub(super) fn message_colors(
        &self,
    ) -> [(&'static str, &'static str, Option<TerminalColor>); 5] {
        let [user, call, output, answer] = match self.messages {
            Some(fills) => fills.map(|rgb| {
                let [_, r, g, b] = rgb.to_be_bytes();
                Some(TerminalColor::Rgb(r, g, b))
            }),
            None => {
                let classic = super::MessagePalette::default();
                [
                    None,
                    classic.tool_call,
                    classic.tool_output,
                    classic.llm_content,
                ]
            }
        };
        [
            ("user", "message-user", user),
            ("tool_call", "message-tool-call", call),
            ("tool_output", "message-tool-output", output),
            ("llm_content", "message-llm-content", answer),
            ("llm_reasoning", "message-llm-reasoning", answer),
        ]
    }
}

fn uses_reference(value: &Value, reference: &str) -> bool {
    match value {
        Value::Object(fields) => fields.values().any(|v| uses_reference(v, reference)),
        Value::Array(items) => items.iter().any(|v| uses_reference(v, reference)),
        _ => value == reference,
    }
}

pub(crate) fn message_changes(base: &Value, preset: &Preset) -> Value {
    let shell = &base["shell_settings"];
    let mut colors = json!({});
    let mut refs = json!({});
    for (index, (field, name, fill)) in preset.message_colors().into_iter().enumerate() {
        let Some(fill) = fill else {
            refs[field] = Value::Null;
            continue;
        };
        let rgb = fill.literal();
        // Classic uses the original default references when available.
        if preset.messages.is_none() {
            let pale = match field {
                "tool_call" => "pale-orange",
                "tool_output" => "pale-blue",
                _ => "pale-green",
            };
            if base["palette"][pale]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&rgb))
            {
                refs[field] = json!(format!("#palette:{pale}"));
                continue;
            }
        }
        // A user may already own this name or share it with terminal styles.
        // Reuse our slot on subsequent selections, otherwise allocate a free one.
        let mut key = name.to_owned();
        let mut suffix = 2;
        loop {
            let reference = format!("#palette:{key}");
            // Classic leaves the previous preset's slots unused. They can
            // be reused unless a terminal setting now refers to them.
            let reusable = shell["message_palette"][field] == reference
                || PRESETS.iter().any(|p| {
                    p.message_colors()[index]
                        .2
                        .is_some_and(|c| base["palette"][&key] == c.literal())
                });
            if base["palette"].get(&key).is_none()
                || (reusable
                    && !shell
                        .as_object()
                        .unwrap()
                        .iter()
                        .any(|(k, v)| k != "message_palette" && uses_reference(v, &reference)))
            {
                colors[&key] = json!(rgb);
                refs[field] = json!(reference);
                break;
            }
            key = format!("{name}-{suffix}");
            suffix += 1;
        }
    }
    json!({"palette":colors,"shell_settings":{
        "message_backgrounds":true,
        "message_palette":refs
    }})
}

fn merge(base: &mut Value, patch: &Value) {
    if let Some(fields) = patch.as_object() {
        if !base.is_object() {
            *base = json!({});
        }
        for (k, v) in fields {
            merge(&mut base[k], v);
        }
    } else {
        *base = patch.clone();
    }
}

pub(crate) fn preview(base: &Value, patch: &Value) -> io::Result<ShellSettings> {
    let mut v = base.clone();
    merge(&mut v, patch);
    let root = v.as_object().unwrap();
    jsonc::read_shell_settings(root, &mut Palette::read(root)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_text_contrast_on_the_canvas_and_each_message_background() {
        fn luminance(rgb: u32) -> f64 {
            let linear = |v: u8| {
                let x = f64::from(v) / 255.0;
                if x <= 0.04045 {
                    x / 12.92
                } else {
                    ((x + 0.055) / 1.055).powf(2.4)
                }
            };
            let [_, r, g, b] = rgb.to_be_bytes();
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b) + 0.05
        }
        for preset in PRESETS {
            let Some([bg, text, user, dir, red, green, code]) = preset.colors else {
                continue;
            };
            let [question, call, out, content] = preset.messages.unwrap();
            for foreground in [text, user, dir, red, green, code] {
                for background in [bg, question, call, out, content] {
                    let (a, b) = (luminance(foreground), luminance(background));
                    assert!(
                        a.max(b) / a.min(b) >= 4.5,
                        "{} {foreground:06X} on {background:06X}",
                        preset.name
                    );
                }
            }
        }
    }
}
