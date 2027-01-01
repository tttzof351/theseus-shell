//! The PTY transport reports geometry through the same owner as its bytes.

use std::io::{self, Write};

pub(crate) trait PtyOutput: Write {
    /// Record source bytes after writing them. Managed terminals may release
    /// rows which are already in native scrollback.
    fn capture(&mut self, transcript: &mut Vec<u8>, bytes: &[u8]) {
        transcript.extend_from_slice(bytes);
    }

    fn resized(&mut self, size: portable_pty::PtySize) -> io::Result<()>;
}

pub(super) struct LegacyOutput<'a>(pub &'a mut dyn Write);

impl Write for LegacyOutput<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl PtyOutput for LegacyOutput<'_> {
    fn resized(&mut self, _: portable_pty::PtySize) -> io::Result<()> {
        Ok(())
    }
}
