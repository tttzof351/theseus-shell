use super::{
    Request,
    spec::{Registry, Source, Target, Template},
    token::Token,
};
use crate::{application::home_dir, commands, shell::command_routing::is_executable_path};
use std::{collections::BTreeMap, fs, path::Path, process::Stdio, time::Duration};

#[derive(Debug, Default)]
pub(super) struct Matches {
    pub items: BTreeMap<String, String>,
    pub warning: Option<String>,
}

impl Matches {
    fn add(&mut self, value: &str, detail: &str, prefix: &str) {
        if value.starts_with(prefix) && !value.is_empty() && !value.contains(char::is_control) {
            self.items
                .entry(value.to_owned())
                .or_insert_with(|| detail.replace(char::is_control, " "));
        }
    }

    pub fn find(req: &Request, registry: &mut Registry) -> Self {
        let token = &req.token;
        let mut result = Self::default();
        let prefix = &token.prefix;
        if token.paths_only {
            result.paths(token, &req.cwd, Template::Filepaths, false);
        } else if let Some((command, words)) = token.words.split_first() {
            let spec = registry.lookup(
                command,
                &req.settings,
                home_dir().as_deref(),
                &mut result.warning,
            );
            let target = spec
                .as_ref()
                .map_or(Target::Files, |s| s.target(words, prefix));
            match target {
                Target::Choices(choices) => {
                    for item in choices {
                        for name in &item.name {
                            result.add(name, &item.description, prefix);
                        }
                    }
                }
                Target::Argument(arg) => {
                    for name in &arg.suggestions {
                        result.add(name, "", prefix);
                    }
                    if let Some(template) = arg.template {
                        result.paths(token, &req.cwd, template, false);
                    }
                    if let Some(Source::LocalBranches) = arg.source {
                        let mut cwd = req.cwd.clone();
                        // Git accepts multiple -C directories relative to each other.
                        let mut args = words.iter().peekable();
                        while args.next_if(|v| *v == "-C").is_some()
                            && let Some(dir) = args.next()
                        {
                            cwd.push(dir);
                        }
                        if let Some(branches) = branches(&cwd) {
                            for branch in branches.lines() {
                                result.add(branch, "local branch", prefix);
                            }
                        }
                    }
                }
                Target::Files => result.paths(token, &req.cwd, Template::Filepaths, false),
            }
        } else {
            if token.slash_commands && (prefix.is_empty() || prefix.starts_with('/')) {
                for spec in commands::slash_commands() {
                    result.add(spec.name, spec.description, prefix);
                }
            }
            if prefix.contains('/') || prefix.starts_with(['.', '~']) {
                if result.items.is_empty() {
                    result.paths(token, &req.cwd, Template::Filepaths, true);
                }
            } else {
                for name in &req.shell.names {
                    result.add(name, "shell", prefix);
                }
                if !prefix.is_empty() {
                    for dir in req.shell.directories(&req.cwd) {
                        let Ok(entries) = fs::read_dir(dir) else {
                            continue;
                        };
                        for entry in entries.flatten() {
                            if let Ok(name) = entry.file_name().into_string()
                                && name.starts_with(prefix)
                                && !result.items.contains_key(&name)
                                && is_executable_path(&entry.path())
                            {
                                result.add(&name, "", prefix);
                            }
                        }
                    }
                }
            }
        }
        result
    }

    fn paths(&mut self, token: &Token, cwd: &Path, template: Template, executable: bool) {
        let prefix = &token.prefix;
        let (base, partial) = prefix.split_at(prefix.rfind('/').map_or(0, |i| i + 1));
        let directory = if token.expand_home() {
            let Some(home) = home_dir() else { return };
            home.join(base[2..].trim_start_matches('/'))
        } else {
            cwd.join(base)
        };
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with(partial) || (name.starts_with('.') && !partial.starts_with('.')) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                self.add(&format!("{base}{name}/"), "", prefix);
            } else if matches!(template, Template::Filepaths)
                && (!executable || is_executable_path(&path))
            {
                self.add(&format!("{base}{name}"), "", prefix);
            }
        }
    }
}

// Use the launch PATH rather than executing a repo-local git from a changed
// shell PATH. No shell interpolation, terminal, prompt or inherited stdin.
fn branches(cwd: &Path) -> Option<String> {
    let git = std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git"))
        .find(|path| is_executable_path(path))?;
    read_refs(&git, cwd)
}

fn read_refs(git: &Path, cwd: &Path) -> Option<String> {
    use tokio::{io::AsyncReadExt, process::Command, time::timeout};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    runtime.block_on(async {
        let mut child = Command::new(git)
            .args([
                "--no-pager",
                "--no-optional-locks",
                "for-each-ref",
                "--format=%(refname:strip=2)",
                "refs/heads/",
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?.take(1024 * 1024 + 1);
        let mut bytes = Vec::new();
        let result = timeout(Duration::from_millis(400), async {
            let n = stdout.read_to_end(&mut bytes).await.ok()?;
            if n > 1024 * 1024 {
                return None;
            }
            child.wait().await.ok()?.success().then_some(())
        })
        .await;
        if !matches!(result, Ok(Some(()))) {
            let _ = child.kill().await;
            return None;
        }
        String::from_utf8(bytes).ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::editor::EditorMode;
    use std::sync::mpsc;

    fn candidates(line: &str, cwd: &Path, mode: EditorMode) -> Vec<String> {
        let (reply, _) = mpsc::channel();
        let mut req = Request {
            token: Token::parse(line, line.chars().count(), mode, mode != EditorMode::Shell)
                .unwrap(),
            cwd: cwd.to_owned(),
            settings: Default::default(),
            shell: Default::default(),
            reply,
        };
        req.settings.spec_dirs.clear();
        Matches::find(&req, &mut Registry::default())
            .items
            .into_keys()
            .collect()
    }

    #[test]
    fn specs_slash_commands_switches_and_paths() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(dir.join("checkout folder")).unwrap();
        fs::write(dir.join("check.txt"), "").unwrap();
        let find = |line: &str| candidates(line, &dir, EditorMode::Command);
        assert_eq!(find("/sta"), ["/status"]);
        assert_eq!(find("git che"), ["checkout", "cherry-pick"]);
        assert_eq!(find("git checkout -b che"), Vec::<String>::new());
        assert_eq!(find("git remote re"), ["remove", "rename"]);
        assert_eq!(find("echo x | cargo build --rel"), ["--release"]);
        assert_eq!(find("cd che"), ["checkout folder/"]);
        assert!(find("cd /us").contains(&"/usr/".to_string()));
        assert_eq!(find("unknown ./che"), ["./check.txt", "./checkout folder/"]);
        assert_eq!(find("git checkout -- che"), find("cat che"));
        assert_eq!(find("git checkout che"), find("cat che"));
        assert_eq!(find("/ask explain | git che"), find("cat che"));
        assert_eq!(
            candidates("git che", &dir, EditorMode::Ask),
            find("cat che")
        );
        assert_eq!(
            candidates("git che", &dir, EditorMode::Shell),
            find("git che")
        );
        assert!(read_refs(&dir.join("missing-git"), &dir).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn git_timeout_terminates_the_child_without_using_partial_output() {
        use std::os::unix::fs::PermissionsExt;
        let cwd = std::env::temp_dir();
        let git = cwd.join(uuid::Uuid::new_v4().to_string());
        fs::write(&git, "#!/bin/sh\necho partial\nexec sleep 10\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        let start = std::time::Instant::now();
        assert!(read_refs(&git, &cwd).is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
        fs::remove_file(git).unwrap();
    }
}
