//! Named colors are resolved before settings reach either renderer.
use crate::input::{ShellHighlightPalette, ShellHighlightStyle, default_shell_highlight_palette};
use crate::terminal_renderer::TerminalColor;
use serde_json::{Map, Value};
use std::{collections::BTreeMap, io};

const PREFIX: &str = "#palette:";

// Ghostty's Apple System Colors Light, plus ANSI index 208 for orange.
// These are fixed defaults, independent of the installed terminal.
const RGB_DEFAULTS: &[(&str, &str)] = &[
    ("black", "#1A1A1A"),
    ("red", "#CC372E"),
    ("green", "#26A439"),
    ("yellow", "#CDAC08"),
    ("blue", "#0869CB"),
    ("magenta", "#9647BF"),
    ("cyan", "#479EC2"),
    ("white", "#98989D"),
    ("bright-black", "#464646"),
    ("bright-red", "#FF453A"),
    ("bright-green", "#32D74B"),
    ("bright-yellow", "#E5BC00"),
    ("bright-blue", "#0A84FF"),
    ("bright-magenta", "#BF5AF2"),
    ("bright-cyan", "#69C9F2"),
    ("bright-white", "#FFFFFF"),
    ("orange", "#FF8700"),
];

pub(super) fn default_highlights() -> ShellHighlightPalette {
    let mut highlights = default_shell_highlight_palette();
    for ShellHighlightStyle::Tags(tags) in highlights.values_mut().flatten() {
        for tag in tags {
            if let Some((_, hex)) = RGB_DEFAULTS.iter().find(|(name, _)| name == tag) {
                *tag = hex.to_ascii_lowercase();
            }
        }
    }
    highlights
}

pub(super) const PALE_GREEN: TerminalColor = TerminalColor::Rgb(234, 248, 238);
pub(super) const PALE_BLUE: TerminalColor = TerminalColor::Rgb(234, 243, 255);
pub(super) const PALE_ORANGE: TerminalColor = TerminalColor::Rgb(255, 240, 223);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    colors: BTreeMap<String, String>,
    // A literal or a second name for the same color must survive save_at.
    overrides: BTreeMap<String, String>,
}

impl Default for Palette {
    fn default() -> Self {
        let mut colors: BTreeMap<_, _> = RGB_DEFAULTS
            .iter()
            .map(|&(name, hex)| (name.to_owned(), hex.to_owned()))
            .collect();
        for (name, color) in [
            ("pale-green", PALE_GREEN),
            ("pale-blue", PALE_BLUE),
            ("pale-orange", PALE_ORANGE),
        ] {
            colors.insert(name.to_owned(), color.literal());
        }
        Self {
            colors,
            overrides: BTreeMap::new(),
        }
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

impl Palette {
    pub(super) fn read(root: &Map<String, Value>) -> io::Result<Self> {
        let Some(value) = root.get("palette") else {
            return Ok(Self::default());
        };
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("palette must be an object"))?;
        let mut colors = BTreeMap::new();
        for (name, value) in fields {
            if name.trim().is_empty() || name.chars().any(char::is_control) {
                return Err(invalid("Invalid palette name"));
            }
            let literal = value
                .as_str()
                .filter(|s| TerminalColor::parse(s).is_some())
                .ok_or_else(|| {
                    invalid(format!(
                        "palette.{name} must be a terminal color or #RRGGBB"
                    ))
                })?;
            colors.insert(name.clone(), literal.to_owned());
        }
        Ok(Self {
            colors,
            overrides: BTreeMap::new(),
        })
    }

    pub(super) fn to_json(&self) -> Value {
        serde_json::json!(self.colors)
    }

    pub(super) fn resolve(&mut self, value: &str, field: &str) -> io::Result<String> {
        let resolved = if let Some(name) = value.strip_prefix(PREFIX) {
            self.colors.get(name).map(String::as_str).ok_or_else(|| {
                invalid(format!("{field} references unknown palette color {name:?}"))
            })?
        } else {
            value
        };
        if self
            .reference(resolved)
            .as_deref()
            .is_some_and(|canonical| canonical != value)
        {
            self.overrides.insert(field.to_owned(), value.to_owned());
        }
        Ok(resolved.to_owned())
    }

    pub(super) fn encode(&self, field: &str, literal: &str) -> String {
        if let Some(original) = self.overrides.get(field) {
            let resolved = original
                .strip_prefix(PREFIX)
                .and_then(|name| self.colors.get(name))
                .unwrap_or(original);
            if resolved.eq_ignore_ascii_case(literal) {
                return original.clone();
            }
        }
        self.reference(literal)
            .unwrap_or_else(|| literal.to_owned())
    }

    pub(super) fn legacy_reference(&self, literal: &str) -> Option<String> {
        RGB_DEFAULTS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(literal))
            .map(|(name, _)| format!("{PREFIX}{name}"))
            .or_else(|| self.reference(literal))
    }

    fn reference(&self, literal: &str) -> Option<String> {
        self.colors
            .iter()
            .find(|(_, v)| v.eq_ignore_ascii_case(literal))
            .map(|(name, _)| format!("{PREFIX}{name}"))
    }
}
