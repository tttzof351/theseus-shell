use super::{
    Request,
    dynamic::Cache,
    local,
    spec::{Registry, Source, Target, Template},
    token::Token,
};
use crate::{application::home_dir, commands, shell::command_routing::is_executable_path};
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Debug, Default)]
pub(super) struct Matches {
    pub items: BTreeMap<String, String>,
    pub warning: Option<String>,
    pub allow_fuzzy: bool,
    fuzzy: BTreeMap<String, String>,
}

// Prefer exact prefixes. Use ordered subsequences only if there are no
// prefix matches, so a unique prefix still inserts in one keystroke.
pub(super) fn fuzzy(name: &str, prefix: &str) -> bool {
    if prefix.chars().nth(1).is_none() {
        return false;
    }
    let mut chars = name.chars();
    prefix
        .chars()
        .all(|q| chars.any(|c| c.eq_ignore_ascii_case(&q)))
}

impl Matches {
    fn add(&mut self, value: &str, detail: &str, prefix: &str) {
        if value.starts_with(prefix) && !value.is_empty() && !value.contains(char::is_control) {
            self.items
                .entry(value.to_owned())
                .or_insert_with(|| detail.replace(char::is_control, " "));
        }
    }

    fn suggest(&mut self, value: &str, detail: &str, prefix: &str) {
        if value.starts_with(prefix) {
            self.add(value, detail, prefix);
        } else if self.items.is_empty() && fuzzy(value, prefix) && !value.contains(char::is_control)
        {
            self.fuzzy
                .entry(value.into())
                .or_insert_with(|| detail.replace(char::is_control, " "));
        }
    }

    pub fn find(req: &mut Request, registry: &mut Registry, cache: &mut Cache) -> Self {
        let token = &req.token;
        let mut result = Self::default();
        let prefix = &token.prefix;
        if token.variable {
            for name in &req.shell.exports {
                result.add(name, "", prefix);
            }
        } else if token.paths_only {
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
                    result.allow_fuzzy = true;
                    for item in choices {
                        for name in &item.name {
                            result.suggest(name, &item.description, prefix);
                        }
                    }
                }
                Target::Argument(arg) => {
                    result.allow_fuzzy =
                        arg.template.is_none() && arg.source != Some(Source::Processes);
                    for name in &arg.suggestions {
                        result.suggest(name, "", prefix);
                    }
                    if let Some(template) = arg.template {
                        result.paths(token, &req.cwd, template, false);
                    }
                    if let Some(source) = arg.source {
                        if let Some(names) = local::names(source, &req.cwd, words, prefix) {
                            for name in names {
                                result.suggest(&name, "", prefix);
                            }
                        } else if let Some(data) =
                            cache.query(source, &req.settings, &req.cwd, words, &mut req.reply)
                        {
                            result.dynamic(source, &data, prefix);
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
        if result.items.is_empty() {
            result.items = std::mem::take(&mut result.fuzzy);
        } else {
            result.fuzzy.clear();
        }
        result
    }

    fn dynamic(&mut self, source: Source, data: &str, prefix: &str) {
        for line in data.lines() {
            match source {
                Source::Processes => {
                    let Some((pid, cmd)) = line.trim().split_once(char::is_whitespace) else {
                        continue;
                    };
                    if pid.parse::<u32>().is_ok_and(|n| n > 0) {
                        self.add(pid, cmd.trim(), prefix);
                    }
                }
                Source::Namespaces | Source::Deployments | Source::Pods => {
                    if let Some((kind, name)) = line.split_once('/') {
                        self.suggest(name, kind, prefix);
                    }
                }
                Source::Images if line.contains("<none>") => {}
                Source::LocalBranches => self.suggest(line, "local branch", prefix),
                _ => self.suggest(line, "", prefix),
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::editor::EditorMode;
    use tokio::sync::oneshot;

    fn candidates(line: &str, cwd: &Path, mode: EditorMode) -> Vec<String> {
        let (reply, _rx) = oneshot::channel();
        let mut req = Request {
            token: Token::parse(line, line.chars().count(), mode, mode != EditorMode::Shell)
                .unwrap(),
            cwd: cwd.to_owned(),
            settings: Default::default(),
            shell: Default::default(),
            reply,
        };
        req.settings.spec_dirs.clear();
        Matches::find(&mut req, &mut Registry::default(), &mut Cache::default())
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

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scripts_reload_and_exact_prefixes_win_over_fuzzy_matches() {
        let dir = crate::common::tmp_files::JobDirectory::new().unwrap();
        let path = dir.0.join("package.json");
        let find = |line: &str| candidates(line, &dir.0, EditorMode::Command);
        fs::write(
            &path,
            r#"{"scripts":{"dev:build":"ignored","db:reset":"ignored","bad":42}}"#,
        )
        .unwrap();
        assert_eq!(find("npm run db"), ["db:reset"]);
        assert_eq!(find("npm run-script dvb"), ["dev:build"]);
        assert_eq!(find("npm run "), ["db:reset", "dev:build"]);
        fs::write(&path, r#"{"scripts":{"dev:lint":"ignored"}}"#).unwrap();
        assert_eq!(find("npm run "), ["dev:lint"]);
        fs::write(&path, "{").unwrap();
        assert!(find("npm run ").is_empty());
    }

    #[test]
    fn file_flags_select_the_correct_project_without_evaluating_commands() {
        let dir = crate::common::tmp_files::JobDirectory::new().unwrap();
        fs::create_dir(dir.0.join("nested")).unwrap();
        fs::write(dir.0.join("nested/Makefile.dev"), "build: all").unwrap();
        fs::write(dir.0.join("dev.yml"), "services: {demo: {image: example}}").unwrap();
        let find = |line: &str| candidates(line, &dir.0, EditorMode::Command);
        assert_eq!(find("make -C nested -f Makefile.dev b"), ["build"]);
        assert_eq!(find("docker compose -f dev.yml logs -f d"), ["demo"]);
    }
}
