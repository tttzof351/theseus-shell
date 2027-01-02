mod output;
mod platform;
mod session;

use portable_pty::{PtyPair, PtySize, native_pty_system};

pub(crate) use output::PtyOutput;
#[cfg(unix)]
pub(crate) use session::ToolShell;
pub(crate) use session::{PersistentShellConfig, PersistentShellSession};

pub fn open_pty(size: PtySize) -> std::io::Result<PtyPair> {
    // Concurrent openpty calls can fail with errno -6 on macOS. Only guard
    // allocation, so spawning children and using their PTYs stay independent.
    #[cfg(target_os = "macos")]
    static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(target_os = "macos")]
    let _guard = OPEN.lock().unwrap_or_else(|err| err.into_inner());

    native_pty_system()
        .openpty(size)
        .map_err(std::io::Error::other)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    #[test]
    fn concurrent_pty_allocations_preserve_each_terminal_size() {
        const WORKERS: usize = 16;
        let start = Barrier::new(WORKERS);
        thread::scope(|scope| {
            for worker in 0..WORKERS {
                let start = &start;
                scope.spawn(move || {
                    let size = PtySize {
                        rows: 24 + worker as u16,
                        ..PtySize::default()
                    };
                    start.wait();
                    for _ in 0..64 {
                        let pair = open_pty(size).unwrap();
                        assert_eq!(pair.master.get_size().unwrap(), size);
                    }
                });
            }
        });
    }
}
