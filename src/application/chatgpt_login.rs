//! Transient remote sign-in UI. Neither URL goes through the command editor,
//! agent output document, persisted history or command logger.
use super::{ansi::is_plain_text_key, interaction::is_key_action};
use crate::{
    agent::chatgpt::{LoginUpdate, RemoteLogin},
    terminal_renderer::{RenderLine, TerminalColor, TerminalSize, VirtualCursor},
};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use qrcode::{EcLevel, QrCode, render::unicode::Dense1x2};
use std::sync::mpsc;
use tokio::sync::mpsc as channel;

pub(super) struct LoginPrompt {
    updates: mpsc::Receiver<LoginUpdate>,
    redirects: channel::Sender<String>,
    link: String,
    qr: Vec<RenderLine>,
    show_link: bool,
    input: String,
    status: &'static str,
}

impl LoginPrompt {
    pub(super) fn new() -> (Self, RemoteLogin) {
        let (updates, incoming) = mpsc::channel();
        let (outgoing, redirects) = channel::channel(1);
        (
            Self {
                updates: incoming,
                redirects: outgoing,
                link: String::new(),
                qr: vec![],
                show_link: false,
                input: String::new(),
                status: "Preparing ChatGPT sign-in…",
            },
            RemoteLogin { updates, redirects },
        )
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(update) = self.updates.try_recv() {
            changed = true;
            match update {
                LoginUpdate::Link(link) => {
                    self.qr = qr_lines(&link);
                    self.link = link;
                    self.status = "";
                }
                LoginUpdate::Retry => {
                    self.status = "Invalid redirect URL. Copy the full address and try again."
                }
                LoginUpdate::Exchanging => {
                    self.qr.clear();
                    self.link.clear();
                    self.input.clear();
                    self.status = "Completing ChatGPT sign-in…";
                }
            }
        }
        changed
    }

    pub(super) fn input(&mut self, event: Event) -> bool {
        if self.link.is_empty() {
            return false;
        }
        match event {
            Event::Paste(text) => self.input = text.trim().to_owned(),
            Event::Key(key) if is_key_action(key.kind) => match key.code {
                KeyCode::Tab => self.show_link = !self.show_link,
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.input.clear()
                }
                KeyCode::Char(ch) if is_plain_text_key(key) && !ch.is_control() => {
                    self.input.push(ch)
                }
                KeyCode::Enter if !self.input.is_empty() => {
                    if self
                        .redirects
                        .try_send(std::mem::take(&mut self.input))
                        .is_ok()
                    {
                        self.status = "Checking redirect…";
                    }
                }
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    pub(super) fn render(&self, size: TerminalSize) -> (Vec<RenderLine>, VirtualCursor, bool) {
        let mut lines = Vec::new();
        if !self.link.is_empty() {
            let width = self.qr.first().map_or(0, |row| row.styles.len());
            // Reserve space for the spinner, instructions, feedback and input.
            let height = self.qr.len() + 5;
            let fits = width > 0 && width <= size.width && height <= size.height;
            let instruction = if fits && !self.show_link {
                lines.extend_from_slice(&self.qr);
                "Scan with another device · Tab for link".to_owned()
            } else {
                lines.push(RenderLine::plain(&self.link));
                if fits {
                    "Open the link on another device · Tab for QR".to_owned()
                } else if width > 0 {
                    format!("Open the link on another device · QR needs {width}×{height}")
                } else {
                    "Open the link on another device".to_owned()
                }
            };
            lines.push(RenderLine::plain(instruction));
            lines.push(RenderLine::plain(
                "After sign-in, paste the full 127.0.0.1 URL even if the page fails to load.",
            ));
        }
        if !self.status.is_empty() {
            lines.push(RenderLine::plain(self.status));
        }
        let visible = !self.link.is_empty();
        if visible {
            let mask = if self.input.is_empty() {
                ""
            } else {
                "********"
            };
            lines.push(RenderLine::plain(format!(
                "Enter to submit · Esc to cancel · Redirect URL (hidden): {mask}"
            )));
        }
        let cursor = VirtualCursor {
            line: lines.len() - 1,
            char_offset: lines.last().unwrap().styles.len(),
        };
        (lines, cursor, visible)
    }
}

fn qr_lines(link: &str) -> Vec<RenderLine> {
    let Ok(code) = QrCode::with_error_correction_level(link, EcLevel::L) else {
        return vec![];
    };
    code.render::<Dense1x2>()
        .build()
        .lines()
        .map(|row| {
            let mut line = RenderLine::plain(row);
            line.styles.map(|style| {
                style.foreground = Some(TerminalColor::Rgb(0, 0, 0));
                style.background = Some(TerminalColor::Rgb(255, 255, 255));
            });
            line
        })
        .collect()
}
