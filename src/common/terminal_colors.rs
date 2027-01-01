//! OSC 10–12 belong to the outer terminal, across workspace switches.
use crate::terminal_renderer::TerminalColor;
use std::{
    io::{self, Write},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_millis(220);

pub(crate) struct ColorUpdate {
    pub limited: bool,
    /// Only use the theme's foreground once the terminal can apply it.
    pub foreground: Option<TerminalColor>,
    /// A change to the terminal defaults can affect every visible cell,
    /// even when the application still has exactly the same logical frame.
    pub repaint: bool,
}

#[derive(Default)]
pub(crate) struct TerminalColors {
    asked: [bool; 3],
    original: [Option<String>; 3],
    applied: [Option<TerminalColor>; 3],
    deadline: Option<Instant>,
}

impl TerminalColors {
    pub(crate) fn queried(&self) -> bool {
        self.asked.contains(&true)
    }
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.map_or(Duration::ZERO, |end| {
            end.saturating_duration_since(Instant::now())
        })
    }

    pub(crate) fn sync(
        &mut self,
        out: &mut impl Write,
        mut wanted: [Option<TerminalColor>; 3],
        force: bool,
    ) -> io::Result<ColorUpdate> {
        let mut written = false;
        let mut repaint = false;
        for (i, target) in wanted.iter().enumerate() {
            if target.is_some() && !self.asked[i] {
                self.asked[i] = true;
                self.deadline = Some(Instant::now() + TIMEOUT);
                write!(out, "\x1b]{};?\x1b\\", 10 + i)?;
                written = true;
            }
        }
        let limited = self.remaining().is_zero()
            && wanted
                .iter()
                .enumerate()
                .any(|(i, c)| c.is_some() && self.original[i].is_none());
        if wanted[0].is_some()
            && wanted[1].is_some()
            && (self.original[0].is_none() || self.original[1].is_none())
        {
            wanted[..2].fill(None);
        }
        for (i, target) in wanted.into_iter().enumerate() {
            let Some(original) = &self.original[i] else {
                continue;
            };
            if self.applied[i] == target && (!force || target.is_none()) {
                continue;
            }
            repaint |= i < 2 && self.applied[i] != target;
            let value = target.map_or_else(|| original.clone(), TerminalColor::literal);
            // A partial write must still leave a restoration pending.
            if target.is_some() {
                self.applied[i] = target;
            }
            write!(out, "\x1b]{};{value}\x1b\\", 10 + i)?;
            written = true;
            self.applied[i] = target;
        }
        if written {
            out.flush()?;
        }
        Ok(ColorUpdate {
            limited,
            foreground: self.applied[0],
            repaint,
        })
    }

    // None: ordinary input. Some(0): incomplete reply. Otherwise skip that many bytes.
    pub(crate) fn reply(&mut self, bytes: &[u8]) -> Option<usize> {
        if !bytes.starts_with(b"\x1b]") {
            return None;
        }
        for (i, prefix) in [b"\x1b]10;", b"\x1b]11;", b"\x1b]12;"].iter().enumerate() {
            if !self.asked[i] {
                continue;
            }
            if prefix.starts_with(bytes) && bytes.len() < prefix.len() {
                return Some(0);
            }
            let Some(rest) = bytes.strip_prefix(*prefix) else {
                continue;
            };
            let Some(end) = rest.iter().take(32).position(|b| b.is_ascii_control()) else {
                return Some(if rest.len() < 32 {
                    0
                } else {
                    prefix.len() + 32
                });
            };
            let used = prefix.len() + end;
            let len = match &rest[end..] {
                [7, ..] => 1,
                [27, b'\\', ..] => 2,
                [27] => return Some(0),
                _ => return Some(used),
            };
            if !self.remaining().is_zero()
                && self.original[i].is_none()
                && let Ok(s) = std::str::from_utf8(&rest[..end])
                && let Some(rgb) = s.strip_prefix("rgb:")
                && rgb.split('/').count() == 3
                && rgb
                    .split('/')
                    .all(|v| (1..=4).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                self.original[i] = Some(format!("rgb:{rgb}"));
                if (0..3).all(|j| !self.asked[j] || self.original[j].is_some()) {
                    self.deadline = None;
                }
            }
            return Some(used + len);
        }
        None
    }
}

impl Drop for TerminalColors {
    fn drop(&mut self) {
        if self.applied == [None; 3] {
            return;
        }
        let mut out = io::stdout().lock();
        for (i, color) in self.applied.iter().enumerate() {
            if color.is_some()
                && let Some(rgb) = &self.original[i]
            {
                let _ = write!(out, "\x1b]{};{rgb}\x1b\\", 10 + i);
            }
        }
        let _ = out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeout_does_not_requery_or_apply_a_late_color() {
        let mut colors = TerminalColors::default();
        let target = [None, Some(TerminalColor::Rgb(1, 2, 3)), None];
        let mut out = Vec::new();
        colors.sync(&mut out, target, false).unwrap();
        colors.deadline = Some(Instant::now());
        out.clear();
        assert!(colors.reply(b"\x1b]11;rgb:a/b/c\x07").is_some());
        let update = colors.sync(&mut out, target, false).unwrap();
        assert!(update.limited && !update.repaint);
        assert!(out.is_empty());
    }

    #[test]
    fn pair_requires_both_replies_and_only_restores_changed_slots() {
        let mut colors = TerminalColors::default();
        let mut out = Vec::new();
        let desired = [
            Some(TerminalColor::Rgb(1, 2, 3)),
            Some(TerminalColor::Rgb(4, 5, 6)),
            None,
        ];
        assert!(!colors.sync(&mut out, desired, false).unwrap().repaint);
        assert_eq!(out, b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\");
        out.clear();
        assert_eq!(colors.reply(b"\x1b]12;rgb:a/b/c\x07"), None);
        assert_eq!(colors.reply(b"\x1b]10;rgb:a/b/c\x1b"), Some(0));
        colors.reply(b"\x1b]10;rgb:a/b/c\x1b\\");
        colors.reply(b"\x1b]11;rgb:1/g/ffff\x07");
        assert_eq!(
            colors.sync(&mut out, desired, false).unwrap().foreground,
            None
        );
        assert!(out.is_empty());
        colors.reply(b"\x1b]11;rgb:0/ab/ffff\x07");
        let update = colors.sync(&mut out, desired, false).unwrap();
        assert!(update.repaint);
        assert_eq!(update.foreground, desired[0]);
        let unchanged = colors.sync(&mut out, desired, false).unwrap();
        assert!(!unchanged.repaint);
        assert_eq!(unchanged.foreground, desired[0]);
        assert_eq!(out, b"\x1b]10;#010203\x1b\\\x1b]11;#040506\x1b\\");
        out.clear();
        let reset = colors.sync(&mut out, [None; 3], false).unwrap();
        assert!(reset.repaint);
        assert_eq!(reset.foreground, None);
        assert_eq!(out, b"\x1b]10;rgb:a/b/c\x1b\\\x1b]11;rgb:0/ab/ffff\x1b\\");
    }
}
