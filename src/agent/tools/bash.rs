use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

use super::{AgentTool, ToolOutput, args::string_arg};
use crate::{
    agent::AgentRunContext,
    common::{
        output::CommandOutput,
        system_tools::{SearchToolAvailability, search_tool_availability},
        terminal_output,
        tmp_files::create_tmp_log_file,
    },
    input::{DEFAULT_SHELL_PROMPT_CONTINUATION_PREFIX, highlight_shell_command_with_palette},
};

pub(super) struct BashTool;

impl AgentTool for BashTool {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn schema(&self) -> Value {
        let description = bash_description(search_tool_availability());

        json!({
            "type": "function",
            "function": {
                "name": self.name(),
                "description": description,
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Command to execute with the system shell." },
                        "background": {
                            "type": "boolean", "default": false,
                            "description": "For long-running services, start a separate process in the current directory with exported environment only. Run in the foreground without & or daemonizing. Returns PID, job_id for wait, rotating log path and initial output. Running does not imply ready. Jobs stop when Theseus exits."
                        },
                        "wait_seconds": {
                            "type": "integer", "minimum": 0, "maximum": 30, "default": 2,
                            "description": "Only for background jobs. Seconds of initial output to collect before returning. Use read_file or tail on the log for later output."
                        },
                        "independent": {
                            "type": "boolean", "default": false,
                            "description": "Set true on each independent bash call to run them together. Only do this if order does not matter and there are no conflicting changes or dependencies. Omit when unsure."
                        }
                    },
                    "required": ["command"],
                    "additionalProperties": false
                }
            }
        })
    }

    fn execute(&self, arguments: &Value, context: &AgentRunContext) -> io::Result<ToolOutput> {
        let command = string_arg(arguments, "command")?;
        let background = match arguments.get("background") {
            None => false,
            Some(Value::Bool(enabled)) => *enabled,
            _ => return Err(io::Error::other("background must be a boolean")),
        };
        let wait = super::args::optional_usize_arg(arguments, "wait_seconds")?;
        if wait.is_some() && !background {
            return Err(io::Error::other("wait_seconds requires background: true"));
        }
        if background {
            let seconds = wait.unwrap_or(2);
            if seconds > 30 {
                return Err(io::Error::other("wait_seconds must be between 0 and 30"));
            }
            show_command(command, context)?;
            return run_background(command, context, Duration::from_secs(seconds as u64));
        }
        show_command(command, context)?;
        run_agent_shell_command(command, context).map(BashCommandOutput::into_tool_output)
    }
}

fn show_command(command: &str, context: &AgentRunContext) -> io::Result<()> {
    if let Some(output) = &context.output {
        output.message(
            crate::common::events::BlockKind::ToolPreview,
            &format_bash_command_preview(command, context),
        )?;
    } else {
        terminal_output::with_stdout(|stdout| {
            write!(stdout, "{}", format_bash_command_preview(command, context))?;
            stdout.flush()
        })?;
    }

    Ok(())
}

fn format_bash_command_preview(command: &str, context: &AgentRunContext) -> String {
    let highlighted = highlight_shell_command_with_palette(command, &context.shell_highlight);
    let mut result = String::new();
    for (index, line) in highlighted.iter().enumerate() {
        if index == 0 {
            result.push_str(&context.shell_prompt);
        } else {
            result.push_str(DEFAULT_SHELL_PROMPT_CONTINUATION_PREFIX);
        }
        result.push_str(line);
        result.push('\n');
    }
    result
}

fn bash_description(availability: SearchToolAvailability) -> String {
    let mut description =
        "Run a shell command. By default wait for exit and return stdout, stderr and exit status. Foreground calls inherit the session shell state. Combine dependent commands in one call. Filesystem changes persist.".to_string();

    match (availability.rg, availability.jq) {
        (true, true) => description.push_str(
            " ripgrep (rg) is available for fast text/file search; jq is available for JSON filtering and transformation.",
        ),
        (true, false) => description
            .push_str(" ripgrep (rg) is available for fast text/file search."),
        (false, true) => {
            description.push_str(" jq is available for JSON filtering and transformation.");
        }
        (false, false) => {}
    }

    description
}

struct BashCommandOutput {
    command_output: CommandOutput,
    log_path: PathBuf,
}

impl BashCommandOutput {
    fn into_tool_output(self) -> ToolOutput {
        let mut result = ToolOutput::text(format!(
            "status: {}\nCommand output log: {}\nOutput:\n{}",
            self.command_output.status_code.unwrap_or(1),
            self.log_path.display(),
            self.command_output.transcript_lossy()
        ));
        result.exit_code = self.command_output.status_code;
        result
    }
}

struct BashJob<'a> {
    command: &'a str,
    execution: Option<crate::common::shell_history::Execution<'a>>,
    log: Arc<Mutex<BashStreamLog>>,
    output: Option<EventOutput>,
}

impl<'a> BashJob<'a> {
    fn prepare(command: &'a str, context: &'a AgentRunContext, defer: bool) -> io::Result<Self> {
        if context.cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (path, file) = create_bash_log_file(context)?;
        let output = context
            .output
            .as_ref()
            .filter(|_| context.tool_output_lines != Some(0))
            .map(|sink| {
                sink.start_block(crate::common::events::BlockKind::ToolOutput(
                    context.tool_output_lines,
                ))
                .map(|block| (sink.clone(), block))
            })
            .transpose()?;
        let log = Arc::new(Mutex::new(BashStreamLog {
            capture: context.shell_history.as_ref().and_then(|h| h.capture()),
            file,
            path,
            displayed: 0,
            remaining_lines: context.tool_output_lines,
            preview_finished: defer || context.tool_output_lines == Some(0),
        }));
        Ok(Self {
            command,
            log,
            output,
            execution: context.shell_history.as_ref().map(|h| h.start_bash()),
        })
    }

    fn publish(&self, stream: u8, bytes: &[u8]) -> io::Result<()> {
        self.log
            .lock()
            .map_err(|_| io::Error::other("tool spool poisoned"))?
            .append(self.output.as_ref(), stream, bytes)
    }

    fn finish(
        self,
        status: io::Result<Option<i32>>,
        context: &AgentRunContext,
        defer: bool,
    ) -> io::Result<BashCommandOutput> {
        use crate::common::events::Outcome;
        if let Some((output, block)) = self.output {
            output.finish_block(block, Outcome::Completed)?;
        }
        let status_code = status?;
        let mut log = self
            .log
            .lock()
            .map_err(|_| io::Error::other("tool spool poisoned"))?;
        if let Some(execution) = self.execution {
            let saved = log.capture.take().map(|c| c.finish());
            if let Err(error) = execution.finish(self.command, status_code, saved.as_ref())
                && let Some(logger) = &context.logger
            {
                let _ = logger.event(
                    "warn",
                    "shell_history_write_failed",
                    json!({"error":error.to_string()}),
                );
            }
        }
        let log_path = log.path.clone();
        drop(log);
        // Library callers without an event sink have no per-command blocks.
        // Replay bounded previews in request order instead of mixing pipe bytes.
        if defer {
            show_command(self.command, context)?;
            if context.tool_output_lines != Some(0) {
                let mut bytes = Vec::new();
                fs::File::open(&log_path)?
                    .take(MAX_TOOL_PREVIEW_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
                let mut lines = context.tool_output_lines;
                let prefix = super::preview_prefix(
                    &bytes[..bytes.len().min(MAX_TOOL_PREVIEW_BYTES)],
                    &mut lines,
                );
                terminal_output::with_stdout(|stdout| {
                    stdout.write_all(prefix)?;
                    if prefix.len() < bytes.len() {
                        writeln!(stdout, "…")?;
                    }
                    stdout.flush()
                })?;
            }
        }
        let transcript = read_log_preview(&log_path, context.max_tool_bash_bytes)?.into_bytes();
        Ok(BashCommandOutput {
            command_output: CommandOutput::streamed(transcript, status_code),
            log_path,
        })
    }
}

fn run_agent_shell_command(
    command: &str,
    context: &AgentRunContext,
) -> io::Result<BashCommandOutput> {
    let job = BashJob::prepare(command, context, false)?;
    #[cfg(unix)]
    if let Some(session) = &context.shell_session {
        let result = session
            .lock()?
            .run_subshell(command, &context.cancellation, |stream, bytes| {
                job.publish(stream, bytes)
            })
            .map(Some);
        return job.finish(result, context, false);
    }
    let result = run_standalone(command, context, &job.log, &job.output);
    job.finish(result, context, false)
}

pub(super) fn run_parallel(
    commands: &[&str],
    context: &AgentRunContext,
) -> io::Result<Vec<io::Result<ToolOutput>>> {
    let defer = context.output.is_none();
    // Reserve command and output blocks in model order before any pipe starts.
    let jobs = commands
        .iter()
        .map(|cmd| {
            if !defer {
                show_command(cmd, context)?;
            }
            BashJob::prepare(cmd, context, defer)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let statuses = run_jobs(commands, &jobs, context)?;
    Ok(jobs
        .into_iter()
        .zip(statuses)
        .map(|(job, status)| {
            job.finish(status, context, defer)
                .map(BashCommandOutput::into_tool_output)
        })
        .collect())
}

fn run_jobs(
    commands: &[&str],
    jobs: &[BashJob<'_>],
    context: &AgentRunContext,
) -> io::Result<Vec<io::Result<Option<i32>>>> {
    #[cfg(unix)]
    if let Some(session) = &context.shell_session {
        let statuses = session.lock()?.run_subshells(
            commands,
            &context.cancellation,
            |index, stream, bytes| jobs[index].publish(stream, bytes),
        )?;
        return Ok(statuses
            .into_iter()
            .map(|status| Ok(Some(status)))
            .collect());
    }
    Ok(super::batch::parallel_map(jobs, |job| {
        if context.cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        run_standalone(job.command, context, &job.log, &job.output)
    }))
}

type EventOutput = (
    crate::common::events::EventSink,
    crate::common::events::BlockId,
);

fn shell_command(command: &str, context: &AgentRunContext) -> Command {
    let mut cmd = Command::new(&context.shell);
    cmd.args(shell_command_args(command)).stdin(Stdio::null());
    for (key, value) in &context.env_vars {
        cmd.env(key, value);
    }
    if let Some(working_dir) = &context.working_dir {
        cmd.current_dir(working_dir);
    }
    cmd
}

fn tool_environment(cmd: &mut Command) {
    cmd.env("TERM", "dumb")
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("LESS", "FRX");
}

fn run_background(
    command: &str,
    context: &AgentRunContext,
    wait: Duration,
) -> io::Result<ToolOutput> {
    use crate::common::{
        events::BlockKind,
        text::{TruncatePosition, truncate_utf8_to_bytes},
    };
    let mut cmd = shell_command(command, context);
    if let Some(session) = &context.shell_session {
        // Use a private pipe so credentials never enter the transcript or logs.
        use std::os::unix::ffi::OsStrExt;
        let mut env = Vec::new();
        let code = session.lock()?.run_subshell(
            "command -p env -0",
            &context.cancellation,
            |stream, bytes| {
                if stream == 0 {
                    env.extend_from_slice(bytes);
                }
                Ok(())
            },
        )?;
        if code != 0 || !env.ends_with(&[0]) {
            return Err(io::Error::other("could not read the shell environment"));
        }
        cmd.env_clear();
        for entry in env.split(|&b| b == 0) {
            if let Some(i) = entry.iter().position(|&b| b == b'=') {
                cmd.env(
                    std::ffi::OsStr::from_bytes(&entry[..i]),
                    std::ffi::OsStr::from_bytes(&entry[i + 1..]),
                );
            }
        }
    }
    tool_environment(&mut cmd);
    let started =
        context
            .background
            .launch(cmd, command, wait, context, MAX_TOOL_PREVIEW_BYTES + 1)?;
    let header = format!(
        "Background PID {} ({})\nCommand output log: {}\n",
        started.pid,
        started.status,
        started.path.display()
    );
    let publish = |text: &str, limit| {
        if let Some(output) = &context.output {
            output.message(BlockKind::ToolOutput(limit), text)
        } else {
            terminal_output::with_stdout(|stdout| {
                stdout.write_all(text.as_bytes())?;
                stdout.flush()
            })
        }
    };
    let bytes = &started.output;
    let mut lines = context.tool_output_lines;
    let preview = super::preview_prefix(
        &bytes[..bytes.len().min(MAX_TOOL_PREVIEW_BYTES)],
        &mut lines,
    );
    let displayed = (|| {
        publish(&header, None)?;
        if !preview.is_empty() {
            let mut text = String::from_utf8_lossy(preview).into_owned();
            if preview.len() < bytes.len() {
                text.push_str("…\n");
            }
            publish(&text, context.tool_output_lines)?;
        }
        if context.cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    })();
    if let Err(err) = displayed {
        context.background.stop(started.pid);
        return Err(err);
    }
    let mut text = truncate_utf8_to_bytes(
        &String::from_utf8_lossy(bytes),
        context.max_tool_bash_bytes.min(MAX_TOOL_PREVIEW_BYTES),
        TruncatePosition::End,
    );
    if bytes.len() > MAX_TOOL_PREVIEW_BYTES {
        text.push_str("\n[initial output capped at 256 KiB]");
    }
    Ok(ToolOutput::receipt(
        format!("{header}job_id: {}\nInitial output:\n", started.job_id),
        &text,
    ))
}

fn run_standalone(
    command: &str,
    context: &AgentRunContext,
    log_file: &Arc<Mutex<BashStreamLog>>,
    event_output: &Option<EventOutput>,
) -> io::Result<Option<i32>> {
    let mut child_command = shell_command(command, context);
    child_command.stdout(Stdio::piped()).stderr(Stdio::piped());
    tool_environment(&mut child_command);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        child_command.process_group(0);
    }
    let mut child = CommandProcess {
        child: child_command.spawn()?,
        readers: Vec::new(),
    };
    let stdout = child.child.stdout.take();
    let stderr = child.child.stderr.take();

    for (stream, reader) in [
        stdout.map(|reader| Box::new(reader) as Box<dyn Read + Send>),
        stderr.map(|reader| Box::new(reader) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(reader) = reader {
            child.readers.push(read_command_stream(
                reader,
                Arc::clone(log_file),
                event_output.clone(),
                context.cancellation.clone(),
                stream as u8,
            ));
        }
    }

    let mut exit_status = None;
    let status_code = loop {
        if context.cancellation.cancel_if_interrupted() {
            child.terminate();
            let _ = child.child.wait();
            child.join_readers()?;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "interrupted by user",
            ));
        }

        if exit_status.is_none() {
            exit_status = child.child.try_wait()?;
        }
        // A shell can exit while its descendants still hold the pipes. Keep
        // servicing cancellation until both readers have actually reached EOF.
        if let Some(status) = exit_status
            && child.readers.iter().all(thread::JoinHandle::is_finished)
        {
            break status.code();
        }

        thread::sleep(Duration::from_millis(50));
    };

    child.join_readers()?;
    Ok(status_code)
}

/// Own the command's process group even on an early error or unwinding path.
struct CommandProcess {
    child: std::process::Child,
    readers: Vec<thread::JoinHandle<io::Result<()>>>,
}

impl CommandProcess {
    fn join_readers(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for handle in self.readers.drain(..) {
            let reader = handle
                .join()
                .map_err(|_| io::Error::other("command reader thread panicked"))
                .and_then(|result| result);
            if result.is_ok() {
                result = reader;
            }
        }
        result
    }

    fn terminate(&mut self) {
        #[cfg(unix)]
        unsafe {
            // This group was created for this command by process_group(0).
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        #[cfg(not(unix))]
        let _ = self.child.kill();
    }
}

impl Drop for CommandProcess {
    fn drop(&mut self) {
        // On normal completion all readers and the child have finished already.
        if self.child.try_wait().ok().flatten().is_none()
            || self.readers.iter().any(|reader| !reader.is_finished())
        {
            self.terminate();
            let _ = self.child.wait();
        }
        let _ = self.join_readers();
    }
}

fn create_bash_log_file(context: &AgentRunContext) -> io::Result<(PathBuf, fs::File)> {
    if let Some(tmp_dir) = context.tmp_dir.as_deref() {
        return crate::common::tmp_files::create_tmp_log_file_in(tmp_dir);
    }

    create_tmp_log_file()
}

const MAX_TOOL_PREVIEW_BYTES: usize = 256 * 1024;

struct BashStreamLog {
    capture: Option<crate::common::shell_history::Capture>,
    file: fs::File,
    path: PathBuf,
    displayed: usize,
    remaining_lines: Option<usize>,
    preview_finished: bool,
}

/// Read a bounded head/tail from the full spool instead of retaining the full
/// tool transcript in memory and truncating it only after the process exits.
fn read_log_preview(path: &std::path::Path, budget: usize) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let length = file.metadata()?.len();
    if length <= budget as u64 {
        let mut bytes = Vec::with_capacity(length as usize);
        file.read_to_end(&mut bytes)?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let mut prefix = vec![0; budget / 2];
    file.read_exact(&mut prefix)?;
    // An incomplete scalar at the cut belongs to the omitted middle.
    if let Err(err) = std::str::from_utf8(&prefix)
        && err.error_len().is_none()
    {
        prefix.truncate(err.valid_up_to());
    }
    let suffix_budget = budget - budget / 2;
    file.seek(SeekFrom::End(-(suffix_budget as i64)))?;
    let mut suffix = vec![0; suffix_budget];
    file.read_exact(&mut suffix)?;
    let cut = suffix
        .iter()
        .take_while(|byte| **byte & 0xc0 == 0x80)
        .count();
    let suffix = &suffix[cut..];
    let removed = length - prefix.len() as u64 - suffix.len() as u64;
    if budget == 0 {
        return Ok(format!("[truncated {removed} bytes]"));
    }
    Ok(format!(
        "{}\n[truncated {removed} bytes]\n{}",
        String::from_utf8_lossy(&prefix),
        String::from_utf8_lossy(suffix)
    ))
}

impl BashStreamLog {
    fn append(&mut self, output: Option<&EventOutput>, stream: u8, bytes: &[u8]) -> io::Result<()> {
        if let Some(capture) = &mut self.capture {
            capture.push(bytes);
        }
        self.file.write_all(bytes)?;
        self.file.flush()?;
        if self.preview_finished || bytes.is_empty() {
            return Ok(());
        }
        let prefix = super::preview_prefix(bytes, &mut self.remaining_lines);
        let shortened = prefix.len() < bytes.len();
        self.preview_finished = shortened;
        if let Some((output, block)) = output {
            // Spool and UI share the observed order of both pipes.
            let visible = prefix
                .len()
                .min(MAX_TOOL_PREVIEW_BYTES.saturating_sub(self.displayed));
            if visible > 0 {
                output.bytes(*block, stream, &prefix[..visible])?;
            }
            self.displayed += visible;
            if visible < prefix.len() {
                self.preview_finished = true;
                output.message(
                    crate::common::events::BlockKind::Diagnostic,
                    &format!(
                        "[tool preview limited to {} KiB; full output: {}]",
                        MAX_TOOL_PREVIEW_BYTES / 1024,
                        self.path.display()
                    ),
                )?;
            } else if shortened {
                output.bytes(*block, stream, "…\n".as_bytes())?;
            }
        } else {
            terminal_output::with_stdout(|stdout| {
                stdout.write_all(prefix)?;
                if shortened {
                    writeln!(stdout, "…")?;
                }
                stdout.flush()
            })?;
        }
        Ok(())
    }
}

fn read_command_stream<R>(
    mut reader: R,
    log_file: Arc<Mutex<BashStreamLog>>,
    output: Option<EventOutput>,
    cancellation: crate::common::cancellation::CancellationEvent,
    stream: u8,
) -> thread::JoinHandle<io::Result<()>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let result = crate::common::panic_boundary::catch(|| -> io::Result<()> {
            let mut buffer = [0; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return Ok(()),
                    Ok(n) => {
                        let mut log = log_file
                            .lock()
                            .map_err(|_| io::Error::other("tool spool poisoned"))?;
                        log.append(output.as_ref(), stream, &buffer[..n])?;
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) => return Err(err),
                }
            }
        })
        .unwrap_or_else(|message| {
            Err(io::Error::other(format!(
                "command reader panicked: {message}"
            )))
        });
        if result.is_err() {
            cancellation.cancel();
        }
        result
    })
}

#[cfg(unix)]
fn shell_command_args(command: &str) -> [&str; 2] {
    ["-c", command]
}

#[cfg(windows)]
fn shell_command_args(command: &str) -> [&str; 2] {
    ["/C", command]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn command_scope_reaps_child_and_joins_reader_when_unwinding() {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "exec sleep 30"])
            .process_group(0)
            .stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let pid = child.id() as i32;
        let mut stdout = child.stdout.take().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout.read_to_end(&mut bytes).map(|_| ());
            done_tx.send(()).unwrap();
            result
        });
        let started = std::time::Instant::now();
        let result = crate::common::panic_boundary::catch(|| {
            let _scope = CommandProcess {
                child,
                readers: vec![reader],
            };
            panic!("unwind tool scope");
        });
        assert!(result.is_err());
        done_rx.recv_timeout(Duration::from_millis(100)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    #[test]
    fn bash_tool_captures_output() {
        let context = test_context();
        let output = BashTool
            .execute(&json!({ "command": "true" }), &context)
            .unwrap();

        assert!(output.text.contains("status: 0"));
        assert!(output.text.contains("Command output log: "));
        assert!(output.text.contains("Output:\n"));
        remove_log_file(&output.text);
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_kills_descendant_holding_pipe_after_shell_exits() {
        let mut context = test_context();
        context.shell = "/bin/sh".into();
        let cancellation = context.cancellation.clone();
        let (output, events) = crate::common::events::EventSink::channel(cancellation.clone());
        context.output = Some(output);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let result =
                run_agent_shell_command("sleep 30 & printf 'descendant:%s\\n' $!", &context);
            let _ = done_tx.send(result);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut text = String::new();
        while !text.contains('\n') && std::time::Instant::now() < deadline {
            if let Ok(event) = events.recv_timeout(Duration::from_millis(50))
                && let crate::common::events::OutputEvent::BytesAppended { bytes, .. } = event.event
            {
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        cancellation.cancel();
        let result = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("descendant kept reader alive");
        worker.join().unwrap();
        assert!(matches!(result, Err(err) if err.kind() == io::ErrorKind::Interrupted));
        assert!(
            text.starts_with("descendant:"),
            "child did not start: {text:?}"
        );
        // Completion proves both pipe readers reached EOF, not merely that the
        // parent shell exited (which happened before cancellation).
    }

    #[cfg(unix)]
    #[test]
    fn bash_tool_runs_without_interactive_terminal() {
        let context = test_context();
        let output = BashTool
            .execute(
                &json!({ "command": "printf '%s' \"$TERM:$PAGER:$GIT_PAGER\"; read value || printf ':no-stdin'" }),
                &context,
            )
            .unwrap();

        assert!(output.text.contains("status: 0"));
        assert!(output.text.contains("dumb:cat:cat:no-stdin"));
        remove_log_file(&output.text);
    }

    #[test]
    fn bash_description_mentions_available_search_tools() {
        let description = bash_description(SearchToolAvailability { rg: true, jq: true });

        assert!(description.contains("ripgrep (rg)"));
        assert!(description.contains("jq"));
    }

    #[test]
    fn bash_description_omits_missing_search_tools() {
        let description = bash_description(SearchToolAvailability {
            rg: false,
            jq: true,
        });

        assert!(!description.contains("ripgrep"));
        assert!(description.contains("jq"));
    }

    #[test]
    fn bash_output_includes_log_path_and_truncated_preview() {
        let context = AgentRunContext {
            max_tool_bash_bytes: 8,
            tmp_dir: Some(test_tmp_dir()),
            ..Default::default()
        };
        let output = BashTool
            .execute(
                &json!({
                    "command": "printf 'abcdefghijABCDEFGHIJ'"
                }),
                &context,
            )
            .unwrap();

        assert!(output.text.contains("status: 0\n"));
        assert!(output.text.contains("Command output log: "));
        assert!(output.text.contains("Output:\nabcd"));
        assert!(output.text.contains("[truncated 12 bytes]"));
        assert!(output.text.contains("GHIJ"));

        let log_path = output
            .text
            .lines()
            .find_map(|line| line.strip_prefix("Command output log: "))
            .unwrap();
        assert_eq!(
            fs::read_to_string(log_path).unwrap(),
            "abcdefghijABCDEFGHIJ"
        );
        let _ = fs::remove_file(log_path);
    }

    #[test]
    fn tool_output_lines_shares_budget_across_chunks_and_streams() {
        use crate::common::events::{BlockKind, EventSink, OutputEvent};
        let context = test_context();
        let (path, file) = create_bash_log_file(&context).unwrap();
        let (sink, events) = EventSink::channel(context.cancellation);
        let block = sink.start_block(BlockKind::ToolOutput(None)).unwrap();
        let output = (sink, block);
        let mut log = BashStreamLog {
            capture: None,
            file,
            path: path.clone(),
            displayed: 0,
            remaining_lines: Some(2),
            preview_finished: false,
        };
        let visible = || {
            events
                .try_iter()
                .filter_map(|e| match e.event {
                    OutputEvent::BytesAppended { bytes, .. } => Some(bytes),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>()
        };
        for chunk in ["привет\r", "\n"] {
            log.append(Some(&output), 1, chunk.as_bytes()).unwrap();
        }
        log.append(Some(&output), 2, b"second\n").unwrap();
        assert_eq!(visible(), "привет\r\nsecond\n".as_bytes());
        log.append(Some(&output), 1, b"extra").unwrap();
        log.append(Some(&output), 2, b" more").unwrap();
        assert_eq!(visible(), "…\n".as_bytes());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "привет\r\nsecond\nextra more"
        );
        fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn large_tool_output_has_bounded_events_and_complete_spool() {
        let mut context = test_context();
        context.shell = "/bin/sh".into();
        context.max_tool_bash_bytes = 64;
        let (sink, events) =
            crate::common::events::EventSink::channel(context.cancellation.clone());
        context.output = Some(sink);
        let worker = thread::spawn(move || {
            run_agent_shell_command("head -c 524288 /dev/zero | tr '\\000' x", &context)
        });
        let mut visible_bytes = 0;
        let mut diagnostic = String::new();
        for event in events {
            match event.event {
                crate::common::events::OutputEvent::BytesAppended { bytes, .. } => {
                    visible_bytes += bytes.len()
                }
                crate::common::events::OutputEvent::TextAppended { text, .. } => {
                    diagnostic.push_str(&text)
                }
                _ => {}
            }
        }
        let result = worker.join().unwrap().unwrap();
        assert_eq!(visible_bytes, MAX_TOOL_PREVIEW_BYTES);
        assert!(diagnostic.contains("full output:"));
        assert_eq!(fs::metadata(&result.log_path).unwrap().len(), 524288);
        assert!(result.command_output.transcript.len() < 128);
        assert!(
            result
                .command_output
                .transcript_lossy()
                .contains("[truncated 524224 bytes]")
        );
        fs::remove_file(result.log_path).unwrap();
    }

    #[test]
    fn bash_command_preview_uses_shell_highlighting() {
        let mut context = AgentRunContext {
            shell_prompt: "euclid theseus-shell> ".to_string(),
            ..Default::default()
        };
        context.shell_highlight.insert(
            "operator".to_string(),
            Some(crate::input::ShellHighlightStyle::single("yellow")),
        );

        let preview =
            format_bash_command_preview("find . -type f 2>/dev/null | grep -v total", &context);

        assert_eq!(
            crate::input::strip_ansi_codes(&preview),
            "euclid theseus-shell> find . -type f 2>/dev/null | grep -v total\n"
        );
        assert!(preview.contains("\x1b[33m|\x1b[0m"));
    }

    #[test]
    fn bash_command_preview_uses_shell_prompt_continuation_prefix_for_multiline_command() {
        let context = AgentRunContext {
            shell_prompt: "euclid theseus-shell> ".to_string(),
            ..Default::default()
        };

        let preview = format_bash_command_preview("echo one\necho two", &context);

        assert_eq!(
            crate::input::strip_ansi_codes(&preview),
            format!(
                "euclid theseus-shell> echo one\n{DEFAULT_SHELL_PROMPT_CONTINUATION_PREFIX}echo two\n"
            )
        );
    }

    #[test]
    fn background_rejects_invalid_options_before_spawning() {
        let c = test_context();
        for mut args in [
            json!({"background":"true"}),
            json!({"background":true,"wait_seconds":-1}),
            json!({"background":true,"wait_seconds":31}),
            json!({"background":true,"wait_seconds":1.5}),
            json!({"wait_seconds":0}),
        ] {
            args["command"] = json!("true");
            assert!(BashTool.execute(&args, &c).is_err(), "{args}");
        }
        assert!(c.background.running().is_empty());
    }

    #[test]
    fn background_visible_output_limit_does_not_hide_metadata_or_truncate_model_result() {
        use crate::common::events::{EventSink, OutputEvent};
        for limit in [0, 1] {
            let mut c = test_context();
            let (sink, events) = EventSink::channel(c.cancellation.clone());
            c.output = Some(sink);
            c.tool_output_lines = Some(limit);
            let result = BashTool
                .execute(
                    &json!({
                        "command":"echo FIRST_$$; echo SECOND_$$ >&2", "background":true
                    }),
                    &c,
                )
                .unwrap();
            let pid = result.text.split_whitespace().nth(2).unwrap();
            let visible = events
                .try_iter()
                .filter_map(|event| match event.event {
                    OutputEvent::BytesAppended { bytes, .. } => {
                        Some(String::from_utf8(bytes).unwrap())
                    }
                    _ => None,
                })
                .collect::<String>();
            assert!(visible.contains(&format!("Background PID {pid} (exited 0)")));
            assert!(visible.contains("Command output log:"));
            assert_eq!(visible.contains(&format!("FIRST_{pid}")), limit == 1);
            assert!(!visible.contains(&format!("SECOND_{pid}")));
            assert!(result.text.contains(&format!("FIRST_{pid}\nSECOND_{pid}")));
        }
    }

    fn test_context() -> AgentRunContext {
        AgentRunContext {
            tmp_dir: Some(test_tmp_dir()),
            ..Default::default()
        }
    }

    fn test_tmp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("theseus-bash-test-{}", std::process::id()))
    }

    fn remove_log_file(output: &str) {
        if let Some(log_path) = output
            .lines()
            .find_map(|line| line.strip_prefix("Command output log: "))
        {
            let _ = fs::remove_file(log_path);
        }
    }
}
