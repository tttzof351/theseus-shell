//! Fixed argument lists only. No shell expansion, inherited stdin or project
//! commands. Dropping the pending completion cancels the process group.
use super::{Matches, spec::Source};
use crate::{agent::config::CompletionSettings, shell::command_routing::is_executable_path};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, process::Command, sync::oneshot, time::timeout};

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Source, Entry>,
}

struct Entry {
    cwd: PathBuf,
    args: Vec<String>,
    at: Instant,
    output: String,
}

impl Cache {
    pub fn query(
        &mut self,
        source: Source,
        settings: &CompletionSettings,
        cwd: &Path,
        words: &[String],
        reply: &mut oneshot::Sender<Matches>,
    ) -> Option<String> {
        let (program, args) = query_args(source, settings, words)?;
        let mut cwd = cwd.to_owned();
        if source == Source::LocalBranches {
            let mut words = words.iter().peekable();
            while words.next_if(|v| *v == "-C").is_some()
                && let Some(dir) = words.next()
            {
                cwd.push(dir)
            }
        }
        // Recheck Git and PIDs on every Tab. Branch renames and PID reuse
        // should be visible immediately. Keep at most one result per source.
        let cacheable = !matches!(source, Source::LocalBranches | Source::Processes);
        if let Some(entry) = self.entries.get(&source)
            && entry.cwd == cwd
            && entry.args == args
            && entry.at.elapsed() < Duration::from_secs(2)
        {
            return Some(entry.output.clone());
        }
        let exe = std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(program))
            .find(|path| is_executable_path(path))?;
        let limit = if cacheable {
            Duration::from_millis(1200)
        } else {
            Duration::from_millis(400)
        };
        let output = run(&exe, &args, &cwd, limit, reply)?;
        if cacheable {
            self.entries.insert(
                source,
                Entry {
                    cwd,
                    args,
                    at: Instant::now(),
                    output: output.clone(),
                },
            );
        }
        Some(output)
    }
}

fn query_args(
    source: Source,
    settings: &CompletionSettings,
    words: &[String],
) -> Option<(&'static str, Vec<String>)> {
    let (program, args): (&str, &[&str]) = match source {
        Source::LocalBranches => (
            "git",
            &[
                "--no-pager",
                "--no-optional-locks",
                "for-each-ref",
                "--format=%(refname:strip=2)",
                "refs/heads/",
            ],
        ),
        Source::Processes => ("ps", &["-A", "-o", "pid=", "-o", "comm="]),
        Source::Containers if settings.docker => {
            ("docker", &["ps", "-a", "--format", "{{.Names}}"])
        }
        Source::Images if settings.docker => (
            "docker",
            &["image", "ls", "--format", "{{.Repository}}:{{.Tag}}"],
        ),
        Source::Namespaces | Source::Pods | Source::Deployments if settings.kubectl => {
            let resource = match source {
                Source::Pods => "pods",
                Source::Deployments => "deployments",
                _ => "namespaces",
            };
            (
                "kubectl",
                &["get", resource, "--request-timeout=1s", "-o", "name"],
            )
        }
        _ => return None,
    };
    let mut args: Vec<_> = args.iter().map(|s| s.to_string()).collect();
    if program == "docker"
        && words.iter().any(|word| {
            ["-H", "--context", "--host", "--config"]
                .iter()
                .any(|s| word.starts_with(s))
        })
    {
        return None;
    }
    if program == "kubectl" {
        // Never forward arbitrary flags or switch clusters from a draft.
        let mut iter = words.iter();
        while let Some(word) = iter.next() {
            let ns = match word.as_str() {
                "-n" | "--namespace" if source == Source::Namespaces && iter.len() == 0 => break,
                "-n" | "--namespace" => iter.next()?.as_str(),
                _ if word.starts_with("--namespace=") => word.strip_prefix("--namespace=")?,
                _ if word.starts_with("--context")
                    || word.starts_with("--kubeconfig")
                    || word == "-A"
                    || word == "--all-namespaces" =>
                {
                    return None;
                }
                _ => continue,
            };
            if ns.is_empty()
                || ns.len() > 63
                || !ns
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return None;
            }
            if source != Source::Namespaces {
                args.push(format!("--namespace={ns}"));
            }
        }
    }
    Some((program, args))
}

fn run(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    limit: Duration,
    reply: &mut oneshot::Sender<Matches>,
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
    use std::fs;

    #[test]
    fn remote_lookups_require_opt_in_and_do_not_forward_draft_flags() {
        let mut settings = CompletionSettings::default();
        for source in [
            Source::Containers,
            Source::Images,
            Source::Pods,
            Source::Deployments,
            Source::Namespaces,
        ] {
            assert!(query_args(source, &settings, &[]).is_none());
        }
        settings.docker = true;
        settings.kubectl = true;
        for flag in [
            "--context=other",
            "--kubeconfig=other",
            "--namespace=$(id)",
            "--all-namespaces",
        ] {
            assert!(query_args(Source::Pods, &settings, &[flag.to_string()]).is_none());
        }
        assert!(query_args(Source::Containers, &settings, &["--host=other".into()]).is_none());
    }

    #[test]
    fn dropping_the_pending_request_stops_a_running_lookup() {
        let dir = crate::common::tmp_files::JobDirectory::new().unwrap();
        let (mut reply, rx) = oneshot::channel();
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
        let (mut reply, _rx) = oneshot::channel();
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
