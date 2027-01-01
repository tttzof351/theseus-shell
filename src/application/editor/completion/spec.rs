//! The same data-only format is used for embedded and personal specifications.
use crate::agent::config::CompletionSettings;
use serde::{Deserialize, Deserializer};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

const BUILTINS: &[(&str, &str)] = &[
    (
        "docker",
        include_str!("../../../../completions/docker.json"),
    ),
    (
        "kubectl",
        include_str!("../../../../completions/kubectl.json"),
    ),
    ("make", include_str!("../../../../completions/make.json")),
    ("kill", include_str!("../../../../completions/kill.json")),
    ("npm", include_str!("../../../../completions/npm.json")),
    ("ssh", include_str!("../../../../completions/ssh.json")),
    ("git", include_str!("../../../../completions/git.json")),
    ("cargo", include_str!("../../../../completions/cargo.json")),
    ("cd", include_str!("../../../../completions/cd.json")),
    ("cat", include_str!("../../../../completions/cat.json")),
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    #[serde(deserialize_with = "one_or_many")]
    pub name: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    subcommands: Vec<Spec>,
    #[serde(default)]
    options: Vec<Spec>,
    #[serde(default, deserialize_with = "one_or_many")]
    args: Vec<Arg>,
}

fn one_or_many<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Values<T> {
        Many(Vec<T>),
        One(T),
    }
    Ok(match Values::deserialize(d)? {
        Values::One(v) => vec![v],
        Values::Many(v) => v,
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Arg {
    #[serde(default, rename = "name")]
    _name: String,
    #[serde(default)]
    pub suggestions: Vec<String>,
    #[serde(default)]
    pub template: Option<Template>,
    #[serde(default)]
    pub source: Option<Source>,
    #[serde(default)]
    is_variadic: bool,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub(super) enum Template {
    Filepaths,
    Folders,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Source {
    #[serde(rename = "history.directories")]
    Directories,
    #[serde(rename = "ssh.hosts")]
    Hosts,
    #[serde(rename = "make.targets")]
    Targets,
    #[serde(rename = "npm.scripts")]
    Scripts,
    #[serde(rename = "compose.services")]
    Services,
    #[serde(rename = "process.ids")]
    Processes,
    #[serde(rename = "docker.containers")]
    Containers,
    #[serde(rename = "docker.images")]
    Images,
    #[serde(rename = "kubectl.namespaces")]
    Namespaces,
    #[serde(rename = "kubectl.pods")]
    Pods,
    #[serde(rename = "kubectl.deployments")]
    Deployments,
    #[serde(rename = "git.localBranches")]
    LocalBranches,
}

pub(super) enum Target<'a> {
    Choices(&'a [Spec]),
    Argument(&'a Arg),
    Files,
}

impl Spec {
    fn matches(&self, token: &str) -> bool {
        self.name.iter().any(|n| n == token)
    }

    fn valid(&self) -> bool {
        !self.name.is_empty()
            && self
                .name
                .iter()
                .all(|name| !name.is_empty() && !name.contains(char::is_control))
            && self
                .options
                .iter()
                .chain(&self.subcommands)
                .all(Self::valid)
            && self.args.iter().rev().skip(1).all(|arg| !arg.is_variadic)
    }

    fn parse(command: &str, text: &str) -> Result<Self, String> {
        let spec: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if !spec.matches(command) || !spec.valid() {
            return Err(format!("invalid names or argument order for {command}"));
        }
        Ok(spec)
    }

    pub fn target(&self, words: &[String], prefix: &str) -> Target<'_> {
        let mut command = self;
        let mut positional = 0;
        let mut words = words.iter();
        while let Some(word) = words.next() {
            if word == "--" {
                return Target::Files;
            }
            if word.starts_with('-') {
                let (flag, inline) = word
                    .split_once('=')
                    .map_or((word.as_str(), false), |(flag, _)| (flag, true));
                if let Some(option) = command
                    .options
                    .iter()
                    .chain(&self.options)
                    .find(|item| item.matches(flag))
                {
                    for arg in option.args.iter().skip(usize::from(inline)) {
                        if words.next().is_none() {
                            return Target::Argument(arg);
                        }
                    }
                }
            } else if positional == 0
                && let Some(child) = command.subcommands.iter().find(|item| item.matches(word))
            {
                command = child;
            } else {
                positional += 1;
            }
        }
        if prefix.starts_with('-') {
            if !command.options.is_empty() {
                return Target::Choices(&command.options);
            }
            if !self.options.is_empty() {
                return Target::Choices(&self.options);
            }
        }
        if positional == 0
            && !command.subcommands.is_empty()
            && !prefix.contains('/')
            && !prefix.starts_with('.')
        {
            return Target::Choices(&command.subcommands);
        }
        let arg = command
            .args
            .get(positional)
            .or_else(|| command.args.last().filter(|a| a.is_variadic));
        arg.map_or(Target::Files, Target::Argument)
    }
}

struct CachedFile {
    stamp: (SystemTime, u64),
    spec: Option<Arc<Spec>>,
}

#[derive(Default)]
pub(super) struct Registry {
    personal: HashMap<PathBuf, CachedFile>,
    embedded: HashMap<String, Arc<Spec>>,
}

impl Registry {
    pub fn lookup(
        &mut self,
        command: &str,
        settings: &CompletionSettings,
        home: Option<&Path>,
        warning: &mut Option<String>,
    ) -> Option<Arc<Spec>> {
        // Never let a typed path select a JSON file outside the configured roots.
        let command = Path::new(command).file_name()?.to_str()?;
        for dir in &settings.spec_dirs {
            let root = if let Ok(suffix) = dir.strip_prefix("~") {
                let Some(home) = home else { continue };
                home.join(suffix)
            } else {
                dir.clone()
            };
            let path = root.join(format!("{command}.json"));
            let meta = match fs::metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    self.personal.remove(&path);
                    continue;
                }
                Err(err) => {
                    *warning = Some(format!("{}: {err}", path.display()));
                    break;
                }
            };
            let stamp = (
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
            );
            if let Some(hit) = self
                .personal
                .get(&path)
                .filter(|entry| entry.stamp == stamp)
            {
                if let Some(spec) = &hit.spec {
                    return Some(spec.clone());
                }
                break;
            }
            let result = if !meta.is_file() || meta.len() > 1024 * 1024 {
                Err("expected a regular file up to 1 MiB".to_owned())
            } else {
                fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|text| Spec::parse(command, &text))
            };
            let spec = match result {
                Ok(spec) => Some(Arc::new(spec)),
                Err(err) => {
                    *warning = Some(format!("{}: {err}", path.display()));
                    None
                }
            };
            self.personal.insert(
                path,
                CachedFile {
                    stamp,
                    spec: spec.clone(),
                },
            );
            if spec.is_some() {
                return spec;
            }
            break;
        }
        if !settings.builtin_specs {
            return None;
        }
        let (_, text) = BUILTINS.iter().find(|(name, _)| *name == command)?;
        Some(
            self.embedded
                .entry(command.to_owned())
                .or_insert_with(|| {
                    Arc::new(Spec::parse(command, text).expect("validated embedded completion"))
                })
                .clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_files_are_valid_and_scripts_are_rejected() {
        for (name, text) in BUILTINS {
            Spec::parse(name, text).unwrap();
        }
        for json in [
            r#"{"name":"cd","args":{"script":["pwd"]}}"#,
            r#"{"name":"cd","args":{"source":"unknown"}}"#,
            r#"{"name":"other"}"#,
        ] {
            assert!(Spec::parse("cd", json).is_err());
        }
    }

    #[test]
    fn override_reload_diagnostic_and_fallback() {
        let home = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = home.join(".theseus/completions");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cargo.json");
        let mut registry = Registry::default();
        let mut settings = CompletionSettings {
            spec_dirs: vec![dir.clone()],
            ..Default::default()
        };
        let mut lookup = |settings: &CompletionSettings| {
            let mut warning = None;
            let spec = registry.lookup("/bin/cargo", settings, Some(&home), &mut warning);
            (spec, warning)
        };
        let embedded = lookup(&settings).0.unwrap();
        fs::write(&path, r#"{"name":"cargo","subcommands":[{"name":"mine"}]}"#).unwrap();
        let personal = lookup(&settings).0.unwrap();
        assert_eq!(personal.subcommands.len(), 1);
        assert!(Arc::ptr_eq(&personal, &lookup(&settings).0.unwrap()));
        fs::write(&path, "{").unwrap();
        let (fallback, warning) = lookup(&settings);
        assert!(Arc::ptr_eq(&fallback.unwrap(), &embedded));
        assert!(warning.is_some());
        assert!(lookup(&settings).1.is_none());
        fs::remove_dir_all(&home).unwrap();
        settings.builtin_specs = false;
        assert!(lookup(&settings).0.is_none());
    }
}
