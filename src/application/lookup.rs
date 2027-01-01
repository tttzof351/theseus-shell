//! Bounded, cancellable process queries for completion and the prompt.
use crate::shell::command_routing::is_executable_path;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::oneshot, time::timeout};

pub(super) fn executable(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|path| is_executable_path(path))
}

pub(super) fn run<T>(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    limit: Duration,
    reply: &mut oneshot::Sender<T>,
) -> Option<String> {
    if reply.is_closed() {
        return None;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(async {
        let mut child = Command::new(exe)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(cwd)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?.take(1024 * 1024 + 1);
        let mut bytes = Vec::new();
        let result = tokio::select! {
            _ = reply.closed() => None,
            result = timeout(limit, async {
                if stdout.read_to_end(&mut bytes).await.ok()? > 1024 * 1024 {
                    return None;
                }
                child.wait().await.ok()?.success().then_some(())
            }) => result.ok().flatten(),
        };
        if result.is_none() {
            if let Some(pid) = child.id() {
                // The child leads its own group and has not yet been reaped.
                unsafe {
                    libc::killpg(pid as i32, libc::SIGKILL);
                }
                let _ = child.wait().await;
            }
            return None;
        }
        String::from_utf8(bytes).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Instant};

    #[test]
    fn dropping_the_pending_request_stops_a_running_lookup() {
        let dir = crate::common::tmp_files::JobDirectory::new().unwrap();
        let (mut reply, rx) = oneshot::channel::<()>();
        let pid_file = dir.0.join("pid");
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                run(
                    Path::new("/bin/sh"),
                    &[
                        "-c".into(),
                        "echo $$ > pid; echo partial; exec sleep 10".into(),
                    ],
                    &dir.0,
                    Duration::from_secs(10),
                    &mut reply,
                )
            });
            let start = Instant::now();
            let pid = loop {
                if let Some(pid) = fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|s| s.trim().parse::<i32>().ok())
                {
                    break pid;
                }
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            };
            drop(rx);
            assert!(worker.join().unwrap().is_none());
            assert!(start.elapsed() < Duration::from_secs(5));
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        });
    }

    #[test]
    fn missing_program_and_timeout_discard_partial_output() {
        let cwd = std::env::temp_dir();
        let (mut reply, _rx) = oneshot::channel::<()>();
        let limit = Duration::from_millis(400);
        assert!(run(&cwd.join("missing-git"), &[], &cwd, limit, &mut reply).is_none());
        let start = Instant::now();
        assert!(
            run(
                Path::new("/bin/sh"),
                &["-c".into(), "echo partial; exec sleep 10".into()],
                &cwd,
                limit,
                &mut reply
            )
            .is_none()
        );
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
