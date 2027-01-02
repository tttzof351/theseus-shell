//! Terminal ownership changes only at the managed/shell boundary.

use super::terminal_motion::{MotionSnapshot, TerminalMotion};
use crate::common::terminal_input::{SharedInput, TerminalInput};
use crossterm::{
    cursor::{MoveTo, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste, Event},
    execute,
    style::Print,
    terminal::{self, Clear, ClearType},
};
use std::{
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

// OSC 7 is terminal metadata. Keep it outside the shell transcript and the
// renderer's document so it never gets replayed as command output.
pub(super) fn report_working_directory(output: &mut impl Write, path: &Path) -> io::Result<()> {
    let system = rustix::system::uname();
    let Ok(host) = system.nodename().to_str() else {
        return Ok(());
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Ok(());
    }
    // Preserve hostname case for terminals that compare it to gethostname()
    // exactly. The URL encoder escapes path delimiters and control bytes.
    if let Ok(url) = reqwest::Url::from_file_path(path) {
        write!(output, "\x1b]7;file://{host}{}\x1b\\", url.path())?;
        output.flush()?;
    }
    Ok(())
}

pub(super) fn start_output(output: &mut impl Write) -> io::Result<()> {
    output.write_all(b"\x1b]133;C\x07")?;
    output.flush()
}

fn supports_title(term: &str) -> bool {
    const FAMILIES: &[&str] = &[
        "xterm",
        "screen",
        "tmux",
        "rxvt",
        "alacritty",
        "foot",
        "ghostty",
        "kitty",
        "wezterm",
        "st",
        "vte",
        "konsole",
        "contour",
        "iterm2",
    ];
    let family = term.split_once('-').map_or(term, |(family, _)| family);
    FAMILIES.contains(&family)
}

fn terminal_title(workspace: &str, path: &Path) -> String {
    let mut title = if workspace == crate::workspace::DEFAULT {
        String::new()
    } else {
        format!("[{workspace}]")
    };
    let directory = path.file_name().unwrap_or(path.as_os_str());
    title.push_str(&directory.to_string_lossy());
    // A filename can contain BEL or ESC, including a complete OSC terminator.
    title.replace(char::is_control, "�")
}

impl super::Application {
    pub(super) fn sync_title(&mut self, out: &mut impl Write) -> io::Result<()> {
        let (Some(terminal), Some(path)) = (&mut self.terminal, &self.working_dir) else {
            return Ok(());
        };
        if !terminal.title_saved {
            if !std::env::var("TERM").is_ok_and(|term| supports_title(&term)) {
                return Ok(());
            }
            // Save once for the outer terminal, even across workspace switches.
            out.write_all(b"\x1b[22;0t")?;
            terminal.title_saved = true;
        }
        write!(
            out,
            "\x1b]0;{}\x1b\\",
            terminal_title(&self.workspace.name, path)
        )?;
        out.flush()
    }
}

pub(super) struct TerminalController {
    input: SharedInput,
    leased: Arc<AtomicBool>,
    output: Arc<Mutex<TerminalOutput>>,
    title_saved: bool,
}

struct TerminalOutput {
    stdout: io::Stdout,
    motion: TerminalMotion,
}

pub(super) struct TerminalWriter {
    output: Arc<Mutex<TerminalOutput>>,
    leased: Arc<AtomicBool>,
    shell: bool,
    pub(super) capture: super::shell_commands::ShellCapture,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ShellDisplay {
    pub scrolled: usize,
    pub cleared: bool,
    pub published_byte: Option<usize>,
}

impl Write for TerminalWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.leased.load(Ordering::Acquire) != self.shell {
            return Err(io::Error::other("terminal writer used outside its lease"));
        }
        let mut output = self
            .output
            .lock()
            .map_err(|_| io::Error::other("terminal output poisoned"))?;
        let (cols, rows) = terminal::size()?;
        output.motion.resize(usize::from(rows), usize::from(cols));
        let count = output.stdout.write(bytes)?;
        output.motion.process(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output
            .lock()
            .map_err(|_| io::Error::other("terminal output poisoned"))?
            .stdout
            .flush()
    }
}

impl crate::shell::pty::PtyOutput for TerminalWriter {
    fn capture(&mut self, transcript: &mut Vec<u8>, bytes: &[u8]) {
        let published = self
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .motion
            .state
            .snapshot
            .published_byte;
        self.capture.record(transcript, bytes, published);
    }

    fn resized(&mut self, size: portable_pty::PtySize) -> io::Result<()> {
        if !self.shell || !self.leased.load(Ordering::Acquire) {
            return Err(io::Error::other("PTY resize reported outside shell lease"));
        }
        self.output
            .lock()
            .map_err(|_| io::Error::other("terminal output poisoned"))?
            .motion
            .resize(usize::from(size.rows), usize::from(size.cols));
        Ok(())
    }
}

impl TerminalController {
    pub(super) fn is_leased(&self) -> bool {
        self.leased.load(Ordering::Acquire)
    }

    pub(super) fn enter() -> io::Result<Self> {
        let input = TerminalInput::open()?;
        let (cols, rows) = terminal::size()?;
        terminal::enable_raw_mode()?;
        let controller = Self {
            input,
            title_saved: false,
            leased: Arc::new(AtomicBool::new(false)),
            output: Arc::new(Mutex::new(TerminalOutput {
                stdout: io::stdout(),
                motion: TerminalMotion::new(usize::from(rows), usize::from(cols)),
            })),
        };
        execute!(
            controller.writer(),
            EnableBracketedPaste,
            Clear(ClearType::All),
            MoveTo(0, 0)
        )?;
        Ok(controller)
    }

    pub(super) fn sync_colors(
        &self,
        out: &mut impl Write,
        wanted: [Option<crate::terminal_renderer::TerminalColor>; 3],
        force: bool,
    ) -> io::Result<crate::common::terminal_colors::ColorUpdate> {
        self.input
            .lock()
            .map_err(|_| io::Error::other("terminal input poisoned"))?
            .colors
            .sync(out, wanted, force)
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        execute!(self.writer(), Clear(ClearType::All), MoveTo(0, 0))
    }

    pub(super) fn writer(&self) -> TerminalWriter {
        TerminalWriter {
            output: self.output.clone(),
            leased: self.leased.clone(),
            shell: false,
            capture: Default::default(),
        }
    }

    pub(super) fn next_event(&self, timeout: Duration) -> io::Result<Option<Event>> {
        if self.leased.load(Ordering::Acquire) {
            return Err(io::Error::other(
                "managed input requested during shell lease",
            ));
        }
        self.input
            .lock()
            .map_err(|_| io::Error::other("terminal input poisoned"))?
            .next_event(timeout)
    }

    pub(super) fn lease_shell(&self) -> io::Result<ShellLease> {
        if self.is_leased() {
            return Err(io::Error::other("terminal is already leased"));
        }
        self.input
            .lock()
            .map_err(|_| io::Error::other("terminal input poisoned"))?
            .before_lease()?;
        if self.leased.swap(true, Ordering::AcqRel) {
            return Err(io::Error::other("terminal is already leased"));
        }
        let start = self
            .output
            .lock()
            .map_err(|_| io::Error::other("terminal output poisoned"))?
            .motion
            .state
            .snapshot;
        let mut lease = ShellLease {
            input: self.input.clone(),
            leased: self.leased.clone(),
            writer: TerminalWriter {
                output: self.output.clone(),
                leased: self.leased.clone(),
                shell: true,
                capture: Default::default(),
            },
            start,
        };
        // Keep raw mode throughout hand-off: a cooked-mode interval could echo
        // or transform bytes arriving between Enter and the PTY forwarder.
        execute!(lease.writer, DisableBracketedPaste, Show, Print("\r\n"))?;
        lease.writer.flush()?;
        lease
            .writer
            .output
            .lock()
            .map_err(|_| io::Error::other("terminal output poisoned"))?
            .motion
            .begin_source();
        Ok(lease)
    }
}

impl Drop for TerminalController {
    fn drop(&mut self) {
        let mut output = io::stdout();
        let _ = execute!(output, DisableBracketedPaste, Print("\x1b[0m"), Show);
        if self.title_saved {
            // Clear our title on terminals without a title stack, then pop it
            // on terminals that support restoring the previous title.
            let _ = output.write_all(b"\x1b]0;\x1b\\\x1b[23;0t");
        }
        let _ = terminal::disable_raw_mode();
        let _ = write!(output, "\r\n");
        let _ = output.flush();
    }
}

pub(super) struct ShellLease {
    pub(super) input: SharedInput,
    pub(super) writer: TerminalWriter,
    leased: Arc<AtomicBool>,
    start: MotionSnapshot,
}

impl ShellLease {
    pub(super) fn display(&self) -> ShellDisplay {
        let mut output = self.writer.output.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = output.motion.state.snapshot;
        output.motion.end_source();
        let cleared = snapshot.clears != self.start.clears;
        ShellDisplay {
            scrolled: snapshot.scrolled
                - if cleared {
                    snapshot.scroll_at_clear
                } else {
                    self.start.scrolled
                },
            cleared,
            published_byte: snapshot
                .published_byte
                .map(|end| self.writer.capture.published_byte(end)),
        }
    }
}

impl Drop for ShellLease {
    fn drop(&mut self) {
        self.writer
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .motion
            .end_source();
        let alternate = self
            .writer
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .motion
            .alternate_screen();
        if alternate {
            let _ = self.writer.write_all(b"\x1b[?1049l");
        }
        // A failed TUI may leave cursor origin, margins or autowrap altered.
        // Restore the renderer's coordinate system before the managed repaint.
        let _ = execute!(
            self.writer,
            Print("\x1b[r\x1b[?6l\x1b[?7h\x1b[20l\x1b[0m"),
            EnableBracketedPaste
        );
        self.leased.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_uses_only_the_last_component_and_cannot_inject_terminal_controls() {
        assert_eq!(terminal_title("default", Path::new("/")), "/");
        assert_eq!(
            terminal_title("work", Path::new("/private/a\x07\x1b]2;other\u{9c}\n")),
            "[work]a��]2;other��"
        );
    }

    #[test]
    fn title_requires_a_known_terminal_family() {
        for term in ["xterm-ghostty", "xterm-256color", "tmux-256color", "screen"] {
            assert!(supports_title(term));
        }
        for term in ["dumb", "linux", "vt100", "unknown", ""] {
            assert!(!supports_title(term));
        }
    }
}
