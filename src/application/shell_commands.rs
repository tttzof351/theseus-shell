//! Shell execution through the terminal lease and adoption of its output.
use super::{
    Application, ShellPresentation,
    ansi::{ansi_render_lines, primary_screen_output, suffix_after_last_display_clear},
    ansi_decoder::AnsiDecoder,
    terminal,
};
use crate::{
    agent::ShellCommandContext,
    common,
    shell::pty::{PersistentShellConfig, SharedShell},
};
use crossterm::{
    cursor::Show,
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode},
};
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    time::Instant,
};

const MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES: usize = 32 * 1024;
const SCROLLBACK_BATCH: usize = 8192;

/// Native scrollback already owns published rows. Retain a recent publication
/// boundary for the renderer, plus the original prefix for the agent reminder.
#[derive(Default)]
pub(super) struct ShellCapture {
    prefix: Vec<u8>,
    discarded: usize,
    checkpoint: usize,
    style: crate::terminal_renderer::CellStyle,
}

impl ShellCapture {
    pub(super) fn record(
        &mut self,
        transcript: &mut Vec<u8>,
        bytes: &[u8],
        published: Option<usize>,
    ) {
        transcript.extend_from_slice(bytes);
        let Some(end) = published else { return };
        // Keep one batch of published source for the publication anchor. Only
        // split at a primary-screen row boundary reported by TerminalMotion.
        if end < self.checkpoint + SCROLLBACK_BATCH {
            return;
        }
        let cut = std::mem::replace(&mut self.checkpoint, end) - self.discarded;
        if cut == 0 || transcript.len() < MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES + 4 {
            return;
        }
        if self.discarded == 0 {
            // Include lookahead for a UTF-8 character straddling the limit.
            self.prefix
                .extend_from_slice(&transcript[..MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES + 4]);
        }
        if transcript[..cut].contains(&0x1b) {
            let primary = primary_screen_output(&String::from_utf8_lossy(&transcript[..cut]));
            self.style = self.decode(&primary).style();
        }
        transcript.drain(..cut);
        self.discarded += cut;
    }

    fn decode(&self, primary: &str) -> AnsiDecoder {
        let suffix = suffix_after_last_display_clear(primary);
        let mut decoder = if suffix.is_some() {
            AnsiDecoder::default()
        } else {
            AnsiDecoder::with_style(self.style)
        };
        decoder.push(suffix.unwrap_or(primary).as_bytes());
        decoder.finish();
        decoder
    }

    pub(super) fn published_byte(&self, absolute: usize) -> usize {
        absolute.saturating_sub(self.discarded)
    }

    fn context(&self, text: &str, retained: usize) -> String {
        if self.discarded == 0 {
            return common::text::truncate_utf8_to_bytes(
                text,
                MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES,
                common::text::TruncatePosition::End,
            );
        }
        common::text::truncate_utf8_prefix(
            &String::from_utf8_lossy(&self.prefix),
            MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES,
            self.discarded + retained,
        )
    }
}

struct ExternalTerminalGuard {
    was_raw: bool,
}
impl ExternalTerminalGuard {
    fn enter() -> io::Result<Self> {
        let was_raw = crossterm::terminal::is_raw_mode_enabled()?;
        if !was_raw {
            return Ok(Self { was_raw });
        }
        let mut stdout = io::stdout();
        execute!(stdout, DisableBracketedPaste, Show)?;
        write!(stdout, "\r\n")?;
        stdout.flush()?;
        disable_raw_mode()?;
        Ok(Self { was_raw })
    }
}

impl Drop for ExternalTerminalGuard {
    fn drop(&mut self) {
        if !self.was_raw {
            return;
        }
        let _ = enable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, EnableBracketedPaste);
    }
}

impl Application {
    pub(super) fn ensure_shell_session(&mut self) -> io::Result<()> {
        if self.shell_session.is_none() {
            let session = SharedShell::start(PersistentShellConfig {
                shell: self.shell_path.clone(),
                env_vars: self.shell_env.clone(),
                working_dir: self.working_dir.clone(),
            })?;
            self.shell_commands = session.lock()?.commands.clone();
            self.shell_session = Some(session);
        }
        Ok(())
    }

    pub(super) fn run_shell(&mut self, command: &str) -> io::Result<()> {
        if self.terminal.is_some() {
            self.pending_shell = Some(super::TerminalAction::Command(command.into()));
            return Ok(());
        }
        self.run_shell_now(command).map(|_| ())
    }

    pub(super) fn run_shell_now(&mut self, command: &str) -> io::Result<Option<ShellPresentation>> {
        self.ensure_shell_session()?;
        let mut lease = self
            .terminal
            .as_ref()
            .map(terminal::TerminalController::lease_shell)
            .transpose()?;
        let _external = if lease.is_none() {
            Some(ExternalTerminalGuard::enter()?)
        } else {
            None
        };
        self.physical_invalidated = true;
        let mut session = self
            .shell_session
            .as_ref()
            .expect("shell initialized")
            .lock()?;
        let started = Instant::now();
        let output = match lease.as_mut() {
            Some(lease) => session.run_command_with_terminal(
                command,
                lease.input.clone(),
                &mut lease.writer,
            )?,
            None => session.run_command(command)?,
        };
        let elapsed = started.elapsed();
        self.history.finish(output.status_code);
        self.last_output_streamed = output.streamed;
        self.last_command_status = output.status_code.unwrap_or(1);
        if let Ok(working_dir) = session.current_working_dir()
            && env::set_current_dir(&working_dir).is_ok()
            && self.working_dir.as_ref() != Some(&working_dir)
        {
            self.history.visit(&working_dir);
            self.working_dir = Some(working_dir);
        }
        self.shell_commands = session.commands.clone();
        drop(session);
        if self.terminal.is_some() {
            self.prompt.last_command = Some((output.status_code, elapsed));
            self.refresh_prompt();
        }
        let text = output.transcript_lossy();
        let primary = primary_screen_output(&text);
        let display = lease.as_ref().map(|lease| lease.display());
        let empty = ShellCapture::default();
        let capture = lease.as_ref().map_or(&empty, |lease| &lease.writer.capture);
        let suffix = suffix_after_last_display_clear(&primary);
        if suffix.is_some() || display.is_some_and(|display| display.cleared) {
            // The streamed terminal has already discarded everything that
            // preceded ED 2. Mirror that state transition in the
            // persistent virtual scene so the recovery frame cannot bring
            // the old transcript back.
            self.clear_output();
        }
        let shell_block = self.document.append_lines(capture.decode(&primary).lines());
        let published = shell_block.and_then(|block| {
            let end = display?.published_byte?.min(output.transcript.len());
            let prefix = primary_screen_output(&String::from_utf8_lossy(&output.transcript[..end]));
            let prefix = suffix_after_last_display_clear(&prefix).unwrap_or(&prefix);
            let lines = ansi_render_lines(prefix);
            let last = lines.last()?;
            Some(crate::terminal_renderer::managed::PublicationAnchor {
                id: crate::terminal_renderer::managed::RowIdentity {
                    block,
                    group: lines.len() - 1,
                },
                characters: last.text.chars().count(),
            })
        });
        self.last_shell_command = Some(ShellCommandContext {
            command: command.to_string(),
            output: capture.context(&text, output.transcript.len()),
        });
        Ok(display.map(|display| ShellPresentation { display, published }))
    }
}

pub(super) fn default_shell_path() -> PathBuf {
    #[cfg(unix)]
    {
        env::var_os("SHELL")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/bin/sh"))
    }
    #[cfg(windows)]
    {
        env::var_os("COMSPEC")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("cmd.exe"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollback_keeps_the_original_reminder_and_visible_style() {
        let mut capture = ShellCapture::default();
        let mut tail = Vec::new();
        let mut source = String::from("\x1b[1m");
        source.push_str(&"x".repeat(MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES - source.len() - 1));
        source.push_str("猫\r\n");
        source.push_str(&"y\r\n".repeat(100_000));
        let mut total = 0;
        for bytes in source.as_bytes().chunks(4000) {
            total += bytes.len();
            let end = source.as_bytes()[..total].iter().rposition(|&b| b == b'\n');
            capture.record(&mut tail, bytes, end.map(|i| i + 1));
        }
        assert!(tail.len() < 2 * MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES);
        assert_eq!(&source.as_bytes()[capture.discarded..], tail);
        assert_eq!(capture.published_byte(total), tail.len());
        assert!(capture.style.bold);
        assert_eq!(
            capture.context(&String::from_utf8_lossy(&tail), tail.len()),
            common::text::truncate_utf8_to_bytes(
                &source,
                MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES,
                common::text::TruncatePosition::End
            )
        );
        assert!(!capture.decode("\x1b[2Jclear").style().bold);
    }

    #[test]
    fn unpublished_source_is_never_evicted() {
        let mut capture = ShellCapture::default();
        let mut tail = Vec::new();
        let bytes = "x".repeat(MAX_AGENT_SHELL_CONTEXT_OUTPUT_BYTES * 2);
        for chunk in bytes.as_bytes().chunks(4096) {
            capture.record(&mut tail, chunk, None);
        }
        assert_eq!(tail, bytes.as_bytes());
    }
}
