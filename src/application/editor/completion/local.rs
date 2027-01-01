//! Read only data files. Never invoke package scripts, Make or SSH config directives.
use super::spec::Source;
use crate::application::home_dir;
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

fn read(path: &Path) -> Option<String> {
    const LIMIT: u64 = 1024 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    (text.len() <= LIMIT as usize).then_some(text)
}

fn first_file(cwd: &Path, names: &[&str]) -> Option<String> {
    let path = names
        .iter()
        .map(|name| cwd.join(name))
        .find(|p| p.is_file())?;
    read(&path)
}

pub(super) fn names(
    source: Source,
    cwd: &Path,
    words: &[String],
    prefix: &str,
) -> Option<Vec<String>> {
    match source {
        Source::Hosts => {
            let text = read(&home_dir()?.join(".ssh/config"))?;
            let user = prefix
                .rsplit_once('@')
                .map_or("", |(user, _)| &prefix[..user.len() + 1]);
            Some(hosts(&text).map(|host| format!("{user}{host}")).collect())
        }
        Source::Scripts => {
            let text = read(&cwd.join("package.json"))?;
            let package: serde_json::Value = serde_json::from_str(&text).ok()?;
            Some(
                package
                    .get("scripts")?
                    .as_object()?
                    .iter()
                    .filter(|(_, cmd)| cmd.is_string())
                    .map(|(name, _)| name.clone())
                    .collect(),
            )
        }
        Source::Targets => {
            let mut dir = cwd.to_owned();
            let mut file = None;
            let mut args = words.iter();
            while let Some(word) = args.next() {
                match word.as_str() {
                    "-C" | "--directory" => dir.push(args.next()?),
                    "-f" | "--file" => file = Some(PathBuf::from(args.next()?)),
                    _ => {}
                }
            }
            let text = match file {
                Some(path) => read(&dir.join(path))?,
                None => first_file(&dir, &["GNUmakefile", "makefile", "Makefile"])?,
            };
            Some(targets(&text))
        }
        Source::Services => {
            // Only parse global Compose options. In "logs -f", -f means follow.
            let mut args = words
                .iter()
                .skip_while(|word| word.as_str() != "compose")
                .skip(1);
            let mut files = Vec::new();
            while let Some(word) = args.next() {
                match word.as_str() {
                    "-f" | "--file" => files.push(args.next()?.as_str()),
                    _ if word.starts_with("--file=") => files.push(word.strip_prefix("--file=")?),
                    _ => break,
                }
            }
            if files.is_empty() {
                return services(&first_file(
                    cwd,
                    &[
                        "compose.yaml",
                        "compose.yml",
                        "docker-compose.yaml",
                        "docker-compose.yml",
                    ],
                )?);
            }
            let mut names = Vec::new();
            for file in files.into_iter().take(8) {
                names.extend(services(&read(&cwd.join(file))?)?);
            }
            Some(names)
        }
        _ => None,
    }
}

fn hosts(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| {
            let (key, args) = line.trim_start().split_once([' ', '\t', '='])?;
            key.eq_ignore_ascii_case("host")
                .then_some(args.trim_start_matches([' ', '\t', '=']))
        })
        .flat_map(|args| {
            args.split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace()
        })
        .map(|s| s.trim_matches('"'))
        .filter(|s| {
            !s.is_empty() && !s.starts_with('-') && !s.contains(['*', '?', '!', '%', '$', '[', ']'])
        })
}

fn targets(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut continued = false;
    let mut definition = false;
    for line in text.lines() {
        let skip = continued || line.starts_with('\t');
        continued = line.ends_with('\\');
        if skip {
            continue;
        }
        let line = line.trim_start();
        if line.starts_with("define ") {
            definition = true;
        }
        if line == "endef" {
            definition = false;
        }
        if definition {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once(':') else {
            continue;
        };
        if lhs.contains(['$', '#', '=', '\\', ';']) || rhs.trim_start_matches(':').starts_with('=')
        {
            continue;
        }
        names.extend(
            lhs.trim_end_matches('&')
                .split_whitespace()
                .filter(|s| !s.starts_with(['.', '-']) && !s.contains('%'))
                .map(String::from),
        );
    }
    names
}

// Only collect keys of the top-level services map. Do not expand YAML
// aliases, environment variables, includes or values inside a service.
fn services(text: &str) -> Option<Vec<String>> {
    use yaml_rust2::parser::{Event, Parser};
    let mut parser = Parser::new_from_str(text);
    let mut depth = 0;
    let mut key = true;
    let mut in_services = false;
    let mut service_key = true;
    let mut names = Vec::new();
    loop {
        let event = parser.next_token().ok()?.0;
        match event {
            Event::StreamEnd | Event::DocumentEnd => return Some(names),
            Event::SequenceEnd | Event::MappingEnd => {
                depth -= 1;
                continue;
            }
            Event::Scalar(..)
            | Event::Alias(_)
            | Event::MappingStart(..)
            | Event::SequenceStart(..) => {}
            _ => continue,
        }
        if depth == 1 {
            if key {
                in_services = matches!(&event, Event::Scalar(name, ..) if name == "services");
            } else {
                in_services &= matches!(event, Event::MappingStart(..));
                service_key = true;
            }
            key = !key;
        } else if depth == 2 && in_services {
            if service_key
                && let Event::Scalar(name, ..) = &event
                && name != "<<"
            {
                names.push(name.clone());
            }
            service_key = !service_key;
        }
        if matches!(event, Event::MappingStart(..) | Event::SequenceStart(..)) {
            depth += 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_exclude_patterns_and_other_directives() {
        let source = "Host = dev staging # hidden\nhOsT=prod *.lan !skip srv?\nHostName backend\nMatch exec \"echo ignored\"";
        assert_eq!(
            hosts(source).collect::<Vec<_>>(),
            ["dev", "staging", "prod"]
        );
    }

    #[test]
    fn make_only_offers_literal_rules() {
        let source = r#"
.PHONY: all
BUILD := generated
# skipped: comment
VAR = host:8080
%.o: %.c
$(NAME): source
define block
nested: false
endef
all test: prereq
	echo ignore:me
install:: all
"#;
        assert_eq!(targets(source), ["all", "test", "install"]);
    }

    #[test]
    fn compose_only_offers_service_keys() {
        let source = r#"
x-defaults: &defaults {image: redis}
services:
  cache: *defaults
  "api":
    ports: ["80:80"]
    environment: {TOKEN: hidden}
volumes:
  storage: {}
"#;
        assert_eq!(services(source).unwrap(), ["cache", "api"]);
        assert!(services("services: {oops").is_none());
    }
}
