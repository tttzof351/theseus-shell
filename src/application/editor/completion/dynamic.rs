//! Fixed argument lists only. No shell expansion, inherited stdin or project
//! commands. Dropping the pending completion cancels the process group.
use super::{Matches, spec::Source};
use crate::{agent::config::CompletionSettings, application::lookup};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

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
        let exe = lookup::executable(program)?;
        let limit = if cacheable {
            Duration::from_millis(1200)
        } else {
            Duration::from_millis(400)
        };
        let output = lookup::run(&exe, &args, &cwd, limit, reply)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
