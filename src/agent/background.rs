//! Session-owned bash jobs. Only the supervisor touches the OS process.
//! The UI can request a stop, but never sends a signal to a user-supplied PID.
use crate::common::{
    cancellation::CancellationEvent, shell_history::History, tmp_files::JobDirectory,
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::process::{CommandExt, ExitStatusExt},
    path::PathBuf,
    process::{Child, Command, ExitStatus},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_JOBS: usize = 8;
const LOG_BYTES: usize = 1024 * 1024;
const TICK: Duration = Duration::from_millis(50);
const GRACE: Duration = Duration::from_millis(500);

#[derive(Clone, Default)]
pub(crate) struct Jobs(Arc<Mutex<Registry>>);

impl std::fmt::Debug for Jobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jobs").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Registry {
    jobs: Vec<Job>,
    closed: bool,
}

impl Registry {
    fn running(&self) -> Vec<RunningJob> {
        self.jobs
            .iter()
            .filter(|job| !job.stop.is_cancelled() && job.state.lock().unwrap().finished.is_none())
            .map(|job| RunningJob {
                pid: job.pid,
                elapsed: job.started.elapsed(),
                command: job.command.clone(),
                log: job.dir.0.join("output.log"),
            })
            .collect()
    }
}

struct Job {
    task: super::jobs::Job,
    scope: uuid::Uuid,
    pid: u32,
    command: String,
    started: Instant,
    dir: JobDirectory,
    state: Arc<Mutex<State>>,
    stop: CancellationEvent,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    finished: Option<String>,
    preview: Option<Vec<u8>>,
}

impl State {
    fn status(&self, stop: &CancellationEvent) -> &str {
        self.finished.as_deref().unwrap_or(if stop.is_cancelled() {
            "stopping"
        } else {
            "running"
        })
    }
}

impl Job {
    fn join(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        for job in &self.jobs {
            job.stop.cancel();
        }
        for job in &mut self.jobs {
            job.join();
        }
    }
}

pub(crate) struct RunningJob {
    pub pid: u32,
    pub elapsed: Duration,
    pub command: String,
    pub log: PathBuf,
}

pub(super) struct Started {
    pub job_id: String,
    pub pid: u32,
    pub status: String,
    pub path: PathBuf,
    pub output: Vec<u8>,
}

impl Jobs {
    pub(super) fn has_jobs(&self, c: &super::AgentRunContext) -> bool {
        self.0
            .lock()
            .unwrap()
            .jobs
            .iter()
            .any(|job| job.scope == c.job_scope)
    }
    pub(super) fn lookup(&self, c: &super::AgentRunContext, id: &str) -> Option<super::jobs::Job> {
        self.0
            .lock()
            .unwrap()
            .jobs
            .iter()
            .find(|job| job.scope == c.job_scope && job.task.id == id)
            .map(|job| job.task.clone())
    }

    pub(super) fn launch(
        &self,
        mut cmd: Command,
        command: &str,
        wait: Duration,
        context: &super::AgentRunContext,
        preview_limit: usize,
    ) -> io::Result<Started> {
        let mut registry = self.0.lock().unwrap();
        if registry.closed {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let jobs = &mut registry.jobs;
        if jobs.len() == MAX_JOBS {
            let index = jobs
                .iter()
                .position(|j| j.state.lock().unwrap().finished.is_some())
                .ok_or_else(|| {
                    io::Error::other("All background slots are busy. Use /ps and /stop PID.")
                })?;
            jobs.remove(index).join();
        }
        let dir = JobDirectory::new()?;
        let path = dir.0.join("output.log");
        let log = Log::new(path.clone())?;
        let (reader, writer) = io::pipe()?;
        rustix::io::ioctl_fionbio(&reader, true)?;
        cmd.process_group(0)
            .stdout(writer.try_clone()?)
            .stderr(writer);
        if context.cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let started = Instant::now();
        let group = Group(Some(cmd.spawn()?));
        drop(cmd); // Close both parent copies of the write end.
        let pid = group.pid();
        let state = Arc::new(Mutex::new(State {
            preview: Some(Vec::new()),
            finished: None,
        }));
        let stop = CancellationEvent::new();
        let task = super::jobs::Job::new("bash", None);
        let limit = context.max_tool_bash_bytes.min(LOG_BYTES);
        let inbox = context.inbox.clone();
        let worker = {
            let state = state.clone();
            let task = task.clone();
            let path = path.clone();
            let stop = stop.clone();
            let history = context.shell_history.clone();
            let logger = context.logger.clone();
            let command = command.to_owned();
            thread::Builder::new()
                .name(format!("bash-{pid}"))
                .spawn(move || {
                    let mut supervisor = Supervisor {
                        group,
                        reader,
                        log,
                        stop,
                        state: &state,
                        preview_limit,
                    };
                    let result = supervisor.run(history.as_ref(), &command, logger.as_ref());
                    drop(supervisor); // Reap on I/O errors before announcing completion.
                    let status = match result {
                        Ok(code) => format!("exited {code}"),
                        Err(e) => format!("failed ({e})"),
                    };
                    // Read only the final bounded segment after the process has
                    // been reaped. A rotated log may omit older output.
                    let tail =
                        read_tail(&path, limit).unwrap_or_else(|e| format!("Log unavailable: {e}"));
                    let header = format!(
                        "Background PID {pid} ({status})\nCommand output log: {}\nLast output:\n",
                        path.display()
                    );
                    task.complete(Ok(super::tools::ToolOutput::receipt(header, &tail)));
                    state.lock().unwrap().finished = Some(status);
                    inbox.wake();
                })?
        };
        jobs.push(Job {
            scope: context.job_scope,
            task: task.clone(),
            pid,
            command: command.to_owned(),
            started,
            dir,
            state: state.clone(),
            stop: stop.clone(),
            worker: Some(worker),
        });
        drop(registry);

        loop {
            if context.cancellation.cancel_if_interrupted() {
                self.stop(pid);
                return Err(io::ErrorKind::Interrupted.into());
            }
            let rev = context.inbox.revision();
            let left = wait.saturating_sub(started.elapsed());
            if left.is_zero()
                || context.inbox.has_input()
                || state.lock().unwrap().finished.is_some()
            {
                break;
            }
            context.inbox.wait(rev, &context.cancellation, left);
        }
        let mut state = state.lock().unwrap();
        if state.finished.is_some() {
            task.mark_delivered();
        }
        Ok(Started {
            job_id: task.id,
            pid,
            path,
            status: state.status(&stop).to_owned(),
            output: state.preview.take().unwrap_or_default(),
        })
    }

    pub(crate) fn running(&self) -> Vec<RunningJob> {
        self.0.lock().unwrap().running()
    }

    // A job can start while the user is deciding or the target config is
    // loading. Check the confirmed set and close admission under the spawn lock.
    pub(crate) fn close_for_switch(&self, confirmed: &[u32]) -> Result<(), Vec<RunningJob>> {
        let mut registry = self.0.lock().unwrap();
        let running = registry.running();
        if running.iter().any(|j| !confirmed.contains(&j.pid)) {
            return Err(running);
        }
        registry.closed = true;
        for job in &registry.jobs {
            job.stop.cancel();
        }
        Ok(())
    }

    // The editor must remain responsive throughout the TERM grace period.
    pub(crate) fn request_stop(&self, pid: Option<u32>) -> Vec<u32> {
        let registry = self.0.lock().unwrap();
        let mut targets = Vec::new();
        for job in &registry.jobs {
            if pid.is_none_or(|id| id == job.pid) && job.state.lock().unwrap().finished.is_none() {
                job.stop.cancel();
                targets.push(job.pid);
            }
        }
        targets
    }

    // Cancellation of a launch must reap the child before returning to the agent.
    pub(super) fn stop(&self, pid: u32) {
        let worker = {
            let mut registry = self.0.lock().unwrap();
            let Some(job) = registry.jobs.iter_mut().rev().find(|j| j.pid == pid) else {
                return;
            };
            job.stop.cancel();
            job.worker.take()
        };
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

// Keep the session's process group ID reserved until after the final signal.
// try_wait would reap the leader, making the PID eligible for reuse.
struct Group(Option<Child>);

impl Group {
    fn pid(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    fn exited(&self) -> io::Result<bool> {
        // SAFETY: initialized siginfo and a direct child exclusively owned here.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                self.pid() as _,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(info.si_pid() != 0)
        }
    }

    fn signal(&self, signal: i32) {
        // SAFETY: process_group(0) made this child the group leader.
        unsafe {
            libc::killpg(self.pid() as i32, signal);
        }
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        self.signal(libc::SIGKILL);
        let status = self.0.as_mut().unwrap().wait()?;
        self.0.take();
        Ok(status)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.0.is_some() {
            let _ = self.reap();
        }
    }
}

struct Supervisor<'a> {
    group: Group,
    reader: io::PipeReader,
    log: Log,
    stop: CancellationEvent,
    state: &'a Mutex<State>,
    preview_limit: usize,
}

impl Supervisor<'_> {
    fn run(
        &mut self,
        history: Option<&History>,
        command: &str,
        logger: Option<&crate::logging::AppLogger>,
    ) -> io::Result<i32> {
        use rustix::event::{PollFd, PollFlags, poll};
        let execution = history.map(History::start_bash);
        let mut capture = history.and_then(History::capture);
        let mut stopping = None;
        let mut eof = false;
        let mut buffer = [0; 16384];
        // A daemon escaping the group could keep a writer open forever.
        // Limit post-exit draining to one log segment.
        let mut drain_left = LOG_BYTES;
        let mut status = None;
        loop {
            if status.is_none() {
                if self.stop.is_cancelled() && stopping.is_none() {
                    self.group.signal(libc::SIGTERM);
                    stopping = Some(Instant::now());
                }
                if self.group.exited()? || stopping.is_some_and(|t| t.elapsed() >= GRACE) {
                    let exit = self.group.reap()?;
                    status = Some(
                        exit.code()
                            .unwrap_or_else(|| 128 + exit.signal().unwrap_or(0)),
                    );
                }
            }
            if !eof && drain_left > 0 {
                match self.reader.read(&mut buffer) {
                    Ok(0) => eof = true,
                    Ok(n) => {
                        if status.is_some() {
                            drain_left = drain_left.saturating_sub(n);
                        }
                        let bytes = &buffer[..n];
                        self.log.append(bytes)?;
                        if let Some(capture) = &mut capture {
                            capture.push(bytes);
                        }
                        if let Some(out) = &mut self.state.lock().unwrap().preview {
                            out.extend_from_slice(
                                &bytes[..n.min(self.preview_limit.saturating_sub(out.len()))],
                            );
                        }
                        continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
            if let Some(code) = status {
                if let Some(execution) = execution
                    && let Err(error) =
                        execution.finish(command, Some(code), capture.map(|c| c.finish()).as_ref())
                    && let Some(logger) = logger
                {
                    let _ = logger.event(
                        "warn",
                        "shell_history_write_failed",
                        serde_json::json!({"error": error.to_string()}),
                    );
                }
                return Ok(code);
            }
            if eof {
                // A server may close both streams long before it exits.
                thread::sleep(TICK);
            } else {
                let mut fd = [PollFd::new(&self.reader, PollFlags::IN)];
                match poll(&mut fd, Some(&TICK.try_into().unwrap())) {
                    Ok(_) if fd[0].revents().contains(PollFlags::NVAL) => {
                        return Err(io::Error::other("invalid background output pipe"));
                    }
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
}

fn read_tail(path: &std::path::Path, limit: usize) -> io::Result<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(limit as u64);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

struct Log {
    path: PathBuf,
    file: File,
    size: usize,
}

impl Log {
    fn new(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            file: File::create_new(&path)?,
            path,
            size: 0,
        })
    }

    fn append(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            if self.size == LOG_BYTES {
                fs::rename(&self.path, self.path.with_extension("log.1"))?;
                self.file = File::create_new(&self.path)?;
                self.size = 0;
            }
            let n = data.len().min(LOG_BYTES - self.size);
            self.file.write_all(&data[..n])?;
            self.size += n;
            data = &data[n..];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentRunContext;
    use std::process::Stdio;

    fn launch(context: &AgentRunContext, script: &str, seconds: u64) -> io::Result<Started> {
        let mut cmd = Command::new("/bin/sh");
        cmd.stdin(Stdio::null()).args(["-c", script]);
        context
            .background
            .launch(cmd, script, Duration::from_secs(seconds), context, 128)
    }

    fn until(mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn assert_reaped(pid: u32) {
        // kill(pid, 0) also sees zombies. The supervisor must have waited.
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    fn finished(jobs: &Jobs, pid: u32) -> Option<String> {
        let registry = jobs.0.lock().unwrap();
        let job = registry.jobs.iter().find(|job| job.pid == pid).unwrap();
        job.state.lock().unwrap().finished.clone()
    }

    #[test]
    fn background_ps_only_lists_running_jobs_and_keeps_completed_logs() {
        let c = AgentRunContext::default();
        let done = launch(&c, "echo built", 2).unwrap();
        let live = launch(&c, "exec sleep 30", 0).unwrap();
        let listing = c.background.running();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].pid, live.pid);
        assert_eq!(listing[0].log, live.path);
        assert_eq!(listing[0].command, "exec sleep 30");

        assert_eq!(c.background.request_stop(Some(live.pid)), [live.pid]);
        assert!(c.background.running().is_empty());
        until(|| finished(&c.background, live.pid).is_some());
        assert!(c.background.running().is_empty());
        assert_eq!(fs::read(done.path).unwrap(), b"built\n");
    }

    #[test]
    fn background_early_failure_returns_both_streams_and_exit_status() {
        let c = AgentRunContext::default();
        let job = launch(&c, "echo OUT; echo ERR >&2; exit 17", 3).unwrap();
        assert_eq!(job.status, "exited 17");
        assert_eq!(job.output, b"OUT\nERR\n");
        assert_eq!(fs::read(job.path).unwrap(), job.output);
        assert_reaped(job.pid);
        assert!(c.background.request_stop(Some(job.pid)).is_empty());
    }

    #[test]
    fn background_stop_is_scoped_and_shutdown_removes_logs() {
        let c = AgentRunContext::default();
        let a = launch(&c, "exec sleep 30", 0).unwrap();
        let b = launch(&c, "exec >/dev/null 2>&1; exec sleep 30", 0).unwrap();
        assert!(
            c.background
                .request_stop(Some(std::process::id()))
                .is_empty()
        );
        assert!(Jobs::default().request_stop(Some(a.pid)).is_empty());
        assert_eq!(c.background.request_stop(Some(a.pid)), [a.pid]);
        until(|| finished(&c.background, a.pid).is_some());
        assert_reaped(a.pid);
        assert_eq!(unsafe { libc::kill(b.pid as i32, 0) }, 0);
        assert!(a.path.exists());
        drop(c);
        assert_reaped(b.pid);
        assert!(!a.path.exists() && !b.path.exists());
    }

    #[test]
    fn background_cancel_during_preview_stops_stubborn_process_group() {
        let c = AgentRunContext::default();
        let dir = JobDirectory::new().unwrap();
        let pids = dir.0.join("pids");
        let cmd = format!(
            "trap '' TERM; sleep 30 & echo $$ $! > {}; wait",
            pids.display()
        );
        thread::scope(|s| {
            let worker = s.spawn(|| launch(&c, &cmd, 30));
            until(|| fs::read_to_string(&pids).is_ok_and(|s| s.ends_with('\n')));
            c.cancellation.cancel();
            assert_eq!(
                worker.join().unwrap().err().unwrap().kind(),
                io::ErrorKind::Interrupted
            );
        });
        let ids = fs::read_to_string(pids)
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse::<u32>().unwrap())
            .collect::<Vec<_>>();
        assert_reaped(ids[0]);
        until(|| unsafe { libc::kill(ids[1] as i32, 0) } != 0);
        assert_eq!(
            finished(&c.background, ids[0]).as_deref(),
            Some("exited 137")
        );
    }

    #[test]
    fn background_server_releases_listening_port_on_stop() {
        use std::net::{TcpListener, TcpStream};
        let c = AgentRunContext::default();
        let job = launch(
            &c,
            r#"exec python3 -u -c 'import socket, time
s = socket.socket()
s.bind(("127.0.0.1", 0))
s.listen()
print(s.getsockname()[1])
time.sleep(30)'"#,
            0,
        )
        .unwrap();
        until(|| fs::read_to_string(&job.path).is_ok_and(|s| s.ends_with('\n')));
        let port: u16 = fs::read_to_string(&job.path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let address = ("127.0.0.1", port);
        let client = TcpStream::connect(address).unwrap();
        assert!(TcpListener::bind(address).is_err());
        assert_eq!(c.background.request_stop(Some(job.pid)), [job.pid]);
        until(|| finished(&c.background, job.pid).is_some());
        assert_reaped(job.pid);
        drop(client);
        let _rebound = TcpListener::bind(address).unwrap();
    }

    #[test]
    fn background_capacity_never_evicts_live_jobs_and_stop_all_reaps() {
        let c = AgentRunContext::default();
        let done = launch(&c, "exit 0", 2).unwrap();
        let mut ids = Vec::new();
        for _ in 0..MAX_JOBS {
            ids.push(launch(&c, "exec sleep 30", 0).unwrap().pid);
        }
        assert!(!done.path.exists());
        assert!(launch(&c, "exit 0", 0).is_err());
        assert_eq!(c.background.request_stop(None), ids);
        until(|| {
            ids.iter()
                .all(|&pid| finished(&c.background, pid).is_some())
        });
        for pid in ids {
            assert_reaped(pid);
        }
    }

    #[test]
    fn background_flood_can_be_stopped_and_history_is_written_only_on_exit() {
        let dir = JobDirectory::new().unwrap();
        let path = dir.0.join("persist.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE history(id INTEGER PRIMARY KEY, cwd, session_id,source,kind,mode,shared,started_ms,duration_ms,exit_code,command,output,output_bytes,draft DEFAULT 0);").unwrap();
        let c = AgentRunContext {
            shell_history: History::new(&path, &dir.0, "test".into(), true, Default::default()),
            ..Default::default()
        };
        let job = launch(&c, "exec yes", 0).unwrap();
        until(|| job.path.with_extension("log.1").exists());
        assert_eq!(
            db.query_row("SELECT count(*) FROM history", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        c.background.stop(job.pid);
        assert_reaped(job.pid);
        assert!(job.path.metadata().unwrap().len() <= LOG_BYTES as u64);
        let (code, size): (i64, i64) = db
            .query_row(
                "SELECT exit_code, length(output) FROM history WHERE command='exec yes'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(code, 143);
        assert!((1..=65536).contains(&size));
    }

    #[test]
    fn background_log_rolls_over_even_inside_a_write() {
        let dir = JobDirectory::new().unwrap();
        let path = dir.0.join("output.log");
        let mut log = Log::new(path.clone()).unwrap();
        log.append(&vec![b'a'; LOG_BYTES - 1]).unwrap();
        log.append(&vec![b'b'; LOG_BYTES + 7]).unwrap();
        assert_eq!(
            fs::read(path.with_extension("log.1")).unwrap(),
            vec![b'b'; LOG_BYTES]
        );
        assert_eq!(fs::read(path).unwrap(), b"bbbbbb");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }
}
