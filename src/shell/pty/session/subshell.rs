//! Tool commands inherit shell state, but never own the editor's terminal.
use super::PersistentShellSession;
use crate::common::{cancellation::CancellationEvent, tmp_files::JobDirectory};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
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

/// A fork of the live shell for one agent run. Only the editor owns the PTY.
/// Agent jobs share this private request/reply channel, including after Yield.
#[derive(Clone, Debug)]
pub(crate) struct ToolShell(Arc<Mutex<Worker>>);

#[derive(Debug)]
pub(crate) struct Worker {
    requests: File,
    replies: File,
    group: libc::pid_t,
}

impl PersistentShellSession {
    pub(crate) fn tool_shell(&mut self) -> io::Result<ToolShell> {
        let job = JobDirectory::new()?;
        let dir = job.0.display();
        // Hold a reader until the shell has opened its end. Neither side
        // should get stuck opening a FIFO if startup fails.
        let _reader = job.pipe("requests")?;
        let requests = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(job.0.join("requests"))?;
        let mut replies = job.pipe("replies")?;
        // Monitor mode gives the worker a private process group. Disable it
        // inside that group so cancellation also reaches parallel children.
        // Each batch runs in a fresh copy, even if it uses exit or exec.
        let script = format!(
            r#"
case $- in *m*) __theseus_monitor=on ;; *) __theseus_monitor=off; set -m ;; esac
(
  set +m
  if [ -n "${{BASH_VERSION-}}" ]; then builtin shopt -s expand_aliases; fi
  command printf R
  while IFS= read -r __theseus_batch; do
    ( . "$__theseus_batch" ) </dev/null
    command printf D
  done
) <{dir}/requests >{dir}/replies 2>/dev/null &
command printf '%s' "$!" >{dir}/pid
if [ -n "${{BASH_VERSION-}}${{ZSH_VERSION-}}" ]; then builtin disown %% 2>/dev/null || :; fi
if [ "$__theseus_monitor" = off ]; then set +m; fi
unset __theseus_monitor"#
        );
        self.run_internal_command(&script)?;
        let group = fs::read_to_string(job.0.join("pid"))?
            .parse()
            .map_err(io::Error::other)?;
        if !readable(&replies, 2000)? {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "tool shell startup",
            ));
        }
        let mut ready = [0];
        replies.read_exact(&mut ready)?;
        if ready != *b"R" || group <= 1 || unsafe { libc::getpgid(group) } != group {
            return Err(io::Error::other("tool shell has no private process group"));
        }
        // Both FIFOs can now be unlinked. Closing requests ends the worker.
        Ok(ToolShell(Arc::new(Mutex::new(Worker {
            requests,
            replies,
            group,
        }))))
    }
}

fn readable(file: &File, timeout_ms: u64) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, poll};
    let timeout = Duration::from_millis(timeout_ms)
        .try_into()
        .map_err(io::Error::other)?;
    let mut fd = [PollFd::new(file, PollFlags::IN)];
    loop {
        match poll(&mut fd, Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            result => return Ok(result? > 0),
        }
    }
}

impl ToolShell {
    pub(crate) fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, Worker>> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("tool shell poisoned"))
    }
}

impl Worker {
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

    /// Children have private pipes and inherit aliases and unexported variables.
    pub(crate) fn run_subshells(
        &mut self,
        commands: &[&str],
        cancellation: &CancellationEvent,
        mut publish: impl FnMut(usize, u8, &[u8]) -> io::Result<()>,
    ) -> io::Result<Vec<i32>> {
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
                script = format!("{child}\ncommand printf '%s' \"$?\" >{dir}/status{i}\n");
            } else {
                script.push_str(&format!("{child} & __theseus_pid_{i}=$!\n"));
                waits.push_str(&format!(
                    "__theseus_rc=0; wait \"$__theseus_pid_{i}\" || __theseus_rc=$?\n\
                     command printf '%s' \"$__theseus_rc\" >{dir}/status{i}\n"
                ));
            }
        }
        fs::write(job.0.join("batch"), format!("{script}{waits}"))?;
        if cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.requests
            .write_all(format!("{dir}/batch\n").as_bytes())?;
        let mut buffer = [0; 8192];
        let mut done = false;
        loop {
            if cancellation.cancel_if_interrupted() {
                self.stop();
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut received = false;
            for (index, pipe) in pipes.iter_mut().enumerate() {
                match pipe.read(&mut buffer) {
                    Ok(0) => {}
                    Ok(n) => {
                        received = true;
                        if let Err(err) = publish(index / 2, (index % 2) as u8, &buffer[..n]) {
                            self.stop();
                            return Err(err);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => received = true,
                    Err(err) => {
                        self.stop();
                        return Err(err);
                    }
                }
            }
            if done {
                if received {
                    continue;
                }
                return (0..commands.len())
                    .map(|i| {
                        let status = fs::read_to_string(job.0.join(format!("status{i}")))?;
                        status.parse().map_err(io::Error::other)
                    })
                    .collect();
            }
            if readable(&self.replies, if received { 0 } else { 10 })? {
                let mut reply = [0];
                self.replies.read_exact(&mut reply)?;
                if reply != *b"D" {
                    return Err(io::Error::other("invalid tool shell reply"));
                }
                done = true;
            }
        }
    }

    fn stop(&self) {
        // Never signal the foreground group: the user may be editing in Vim.
        unsafe {
            if libc::getpgid(self.group) == self.group {
                libc::killpg(self.group, libc::SIGKILL);
            }
        }
    }
}
