//! Tool commands inherit shell state, but never own the editor's terminal.
use super::{PersistentShellSession, handle_shell_event, parse_completed_command};
use crate::common::{cancellation::CancellationEvent, tmp_files::JobDirectory};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    sync::mpsc::RecvTimeoutError,
    time::Duration,
};

impl JobDirectory {
    fn pipe(&self, name: &str) -> io::Result<File> {
        let path = self.0.join(name);
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR)?;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
    }
}

impl PersistentShellSession {
    pub(crate) fn run_subshell(
        &mut self,
        command: &str,
        cancellation: &CancellationEvent,
        mut publish: impl FnMut(u8, &[u8]) -> io::Result<()>,
    ) -> io::Result<i32> {
        let mut statuses = self.run_subshells(&[command], cancellation, |_, stream, bytes| {
            publish(stream, bytes)
        })?;
        Ok(statuses.remove(0))
    }

    /// One foreground job owns the PTY. Each child has private pipes and a
    /// separate shell environment, including aliases and unexported variables.
    pub(crate) fn run_subshells(
        &mut self,
        commands: &[&str],
        cancellation: &CancellationEvent,
        mut publish: impl FnMut(usize, u8, &[u8]) -> io::Result<()>,
    ) -> io::Result<Vec<i32>> {
        self.ensure_shell_is_running()?;
        self.resize_to_current_terminal()?;
        let job = JobDirectory::new()?;
        let dir = job.0.display();
        let mut pipes = Vec::new();
        let mut script = String::new();
        let mut waits = String::new();
        for (i, command) in commands.iter().enumerate() {
            fs::write(job.0.join(format!("command{i}")), command)?;
            pipes.push(job.pipe(&format!("out{i}"))?);
            pipes.push(job.pipe(&format!("err{i}"))?);
            let child = format!(
                "( export TERM=dumb PAGER=cat GIT_PAGER=cat LESS=FRX; \
                 . {dir}/command{i}; __theseus_rc=$?; wait; exit \"$__theseus_rc\" ) \
                 </dev/null >{dir}/out{i} 2>{dir}/err{i}"
            );
            if commands.len() == 1 {
                script = child;
            } else {
                script.push_str(&format!("{child} & __theseus_pid_{i}=$!\n"));
                waits.push_str(&format!(
                    "__theseus_rc=0; wait \"$__theseus_pid_{i}\" || __theseus_rc=$?\n\
                     command printf '%s' \"$__theseus_rc\" >{dir}/status{i}\n"
                ));
            }
        }
        let group = if commands.len() == 1 {
            script
        } else {
            // Disable job control only inside the foreground group. Ctrl+C
            // then stops every child, without touching the user's shell.
            fs::write(job.0.join("batch"), format!("{script}{waits}"))?;
            format!("( set +m; . {dir}/batch ) </dev/null")
        };
        // A user can disable job control with "set +m". Restore that setting
        // before reporting the status, including on cancellation.
        let wrapper = format!(
            "case $- in\n\
             *m*) {group} ;;\n\
             *) set -m && {group}\n\
                __theseus_status=$?\n\
                set +m\n\
                (exit \"$__theseus_status\") ;;\n\
             esac"
        );
        if cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.write_to_shell(self.command_payload(&wrapper).as_bytes())?;
        let mut pending = self.read_until_command_ready(|| Ok(()))?;
        let mut buffer = [0; 8192];
        let mut error = None;
        let mut status = None;
        loop {
            if status.is_none()
                && let Some(done) = parse_completed_command(&pending, &self.nonce)
            {
                status = Some(done.status_code);
            }
            if cancellation.cancel_if_interrupted()
                && status.is_none()
                && let (Some(parent), Some(group)) =
                    (self.child.process_id(), self.master.process_group_leader())
                && group > 1
                && group != parent as i32
            {
                // The PTY is exclusively leased to this foreground job.
                unsafe {
                    libc::killpg(group, libc::SIGKILL);
                }
            }

            let mut received = false;
            for (index, pipe) in pipes.iter_mut().enumerate() {
                match pipe.read(&mut buffer) {
                    Ok(0) => {}
                    Ok(n) => {
                        received = true;
                        if error.is_none()
                            && let Err(err) = publish(index / 2, (index % 2) as u8, &buffer[..n])
                        {
                            error = Some(err);
                            cancellation.cancel();
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => received = true,
                    Err(err) => {
                        error.get_or_insert(err);
                        cancellation.cancel();
                    }
                }
            }
            if let Some(code) = status {
                if received {
                    continue;
                }
                self.drain_pending_output();
                if let Some(err) = error {
                    return Err(err);
                }
                if cancellation.cancel_if_interrupted() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if commands.len() == 1 {
                    return Ok(vec![code]);
                }
                return (0..commands.len())
                    .map(|i| {
                        let status = fs::read_to_string(job.0.join(format!("status{i}")))?;
                        status.parse().map_err(io::Error::other)
                    })
                    .collect();
            }

            // Only protocol traffic and shell diagnostics go through the PTY.
            // Poll for cancellation even if the command produces no output.
            let delay = if received {
                Duration::ZERO
            } else {
                Duration::from_millis(10)
            };
            match self.event_rx.recv_timeout(delay) {
                Ok(event) => {
                    if let Some(chunk) =
                        handle_shell_event(event, || self.resize_to_current_terminal())?
                    {
                        if chunk.is_empty() {
                            return Err(io::ErrorKind::UnexpectedEof.into());
                        }
                        let discard = pending.len().saturating_sub(super::STREAM_HOLD_BACK_BYTES);
                        pending.drain(..discard);
                        pending.extend_from_slice(&chunk);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
    }
}
