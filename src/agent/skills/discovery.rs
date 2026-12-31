//! Bounded, descriptor-relative traversal. Never follow a link below a search root.
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use rustix::fs::{self, Dir, OFlags};
use serde::{Deserialize, Serialize};
use yaml_rust2::{
    YamlLoader,
    parser::{Event, Parser},
};

use super::{Entry, Skill, SkillsSettings, check_cancel};
use crate::common::cancellation::CancellationEvent;

const HEADER_LIMIT: u64 = 16 * 1024;
const ENTRY_LIMIT: usize = 4096;
pub(super) const BODY_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
}

fn version(file: &File) -> io::Result<Version> {
    let m = file.metadata()?;
    if !m.is_file() {
        return Err(io::Error::other("Expected a regular SKILL.md"));
    }
    Ok(Version {
        device: m.dev(),
        inode: m.ino(),
        size: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
    })
}

fn open_at(parent: &File, name: &Path, dir: bool) -> io::Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    if dir {
        flags |= OFlags::DIRECTORY;
    }
    Ok(File::from(fs::openat(
        parent,
        name,
        flags,
        fs::Mode::empty(),
    )?))
}

fn directory(path: &Path) -> io::Result<File> {
    let mut dir = File::open("/")?;
    for part in path.components() {
        match part {
            Component::Normal(name) => dir = open_at(&dir, Path::new(name), true)?,
            Component::RootDir | Component::CurDir => (),
            _ => return Err(io::Error::other("Invalid skill directory")),
        }
    }
    Ok(dir)
}

fn header(reader: &mut impl BufRead) -> io::Result<String> {
    let mut input = reader.take(HEADER_LIMIT);
    let mut line = String::new();
    input.read_line(&mut line)?;
    if line
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n'])
        != "---"
    {
        return Err(io::Error::other("Missing YAML header"));
    }
    let mut yaml = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err(io::Error::other("Missing or oversized YAML header"));
        }
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Ok(yaml);
        }
        yaml.push_str(&line);
    }
}

fn parse(yaml: &str, parent: &str) -> Option<(String, String)> {
    // Reject aliases and excessive nesting before building the YAML tree.
    let mut parser = Parser::new_from_str(yaml);
    let mut depth = 0usize;
    loop {
        match parser.next_token().ok()?.0 {
            Event::MappingStart(0, None) | Event::SequenceStart(0, None) if depth < 16 => {
                depth += 1
            }
            Event::MappingEnd | Event::SequenceEnd => depth = depth.checked_sub(1)?,
            Event::Scalar(_, _, 0, None)
            | Event::DocumentStart
            | Event::DocumentEnd
            | Event::StreamStart => (),
            Event::StreamEnd => break,
            _ => return None,
        }
    }
    let docs = YamlLoader::load_from_str(yaml).ok()?;
    let [doc] = docs.as_slice() else { return None };
    let name = doc["name"].as_str()?;
    let description = doc["description"].as_str()?.trim();
    if name != parent
        || name.chars().count() > 64
        || name.split('-').any(|part| {
            part.is_empty() || !part.chars().all(|c| c.is_lowercase() || c.is_ascii_digit())
        })
        || description.is_empty()
        || description.chars().count() > 1024
        || description
            .chars()
            .any(|c| c.is_control() && !c.is_whitespace())
    {
        return None;
    }
    Some((
        name.into(),
        description.split_whitespace().collect::<Vec<_>>().join(" "),
    ))
}

fn read_entry(dir: &File, path: &Path, project: bool) -> io::Result<Skill> {
    let stat = fs::statat(dir, "SKILL.md", fs::AtFlags::SYMLINK_NOFOLLOW)?;
    if fs::FileType::from_raw_mode(stat.st_mode) != fs::FileType::RegularFile {
        return Err(io::Error::other("Expected a regular SKILL.md"));
    }
    let file = open_at(dir, Path::new("SKILL.md"), false)?;
    let version = version(&file)?;
    let invalid = || io::Error::other("Invalid skill name or YAML header");
    let parent = path
        .file_name()
        .and_then(|p| p.to_str())
        .ok_or_else(invalid)?;
    let (name, description) =
        parse(&header(&mut BufReader::new(file))?, parent).ok_or_else(invalid)?;
    Ok(Skill {
        entry: Entry {
            name,
            description,
            path: path.join("SKILL.md"),
        },
        version,
        project,
        active: false,
    })
}

pub(super) fn body(skill: &Skill) -> io::Result<String> {
    let path = &skill.entry.path;
    let changed = || io::Error::other("Skill changed. Open /skills again.");
    let dir = directory(path.parent().ok_or_else(changed)?)?;
    let file = open_at(&dir, Path::new("SKILL.md"), false)?;
    if version(&file)? != skill.version {
        return Err(changed());
    }
    let mut reader = BufReader::new(file);
    header(&mut reader)?;
    let mut text = String::new();
    reader
        .by_ref()
        .take(BODY_LIMIT as u64 + 1)
        .read_to_string(&mut text)?;
    if version(reader.get_ref())? != skill.version {
        return Err(changed());
    }
    if text.trim().is_empty() {
        return Err(io::Error::other("Skill instructions are empty"));
    }
    if text.len() > BODY_LIMIT {
        return Err(io::Error::other("Skill exceeds 64 KiB"));
    }
    Ok(text)
}

#[derive(Default)]
pub(super) struct Catalog {
    pub skills: Vec<Skill>,
    pub warnings: Vec<String>,
}

struct Search<'a> {
    catalog: Catalog,
    names: HashSet<String>,
    remaining: usize,
    cancel: &'a CancellationEvent,
}

impl Search<'_> {
    fn walk(&mut self, dir: File, path: &Path, depth: usize, project: bool) -> io::Result<()> {
        let Ok(entries) = Dir::read_from(&dir) else {
            return Ok(());
        };
        let mut names = Vec::new();
        for entry in entries {
            let Ok(item) = entry else { break };
            check_cancel(self.cancel)?;
            let Ok(name) = item.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            if self.remaining == 0 {
                self.catalog
                    .warnings
                    .push("Skill search limit reached".into());
                return Ok(());
            }
            self.remaining -= 1;
            names.push(name.to_owned());
        }
        names.sort();
        for name in names {
            check_cancel(self.cancel)?;
            let Ok(child) = open_at(&dir, Path::new(&name), true) else {
                continue;
            };
            let sub = path.join(&name);
            match read_entry(&child, &sub, project) {
                Ok(skill) => {
                    if self.names.insert(skill.entry.name.clone()) {
                        self.catalog.skills.push(skill);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => self
                    .catalog
                    .warnings
                    .push(format!("{}: {e}", sub.display())),
            }
            if depth > 1 && self.remaining > 0 {
                self.walk(child, &sub, depth - 1, project)?;
            }
        }
        Ok(())
    }
}

pub(super) fn scan(
    settings: &SkillsSettings,
    cwd: &Path,
    cancel: &CancellationEvent,
) -> io::Result<Catalog> {
    let mut search = Search {
        catalog: Catalog::default(),
        names: HashSet::new(),
        remaining: ENTRY_LIMIT,
        cancel,
    };
    if !settings.enabled {
        return Ok(search.catalog);
    }
    let git_root = settings
        .search_parents
        .then(|| cwd.ancestors().find(|p| p.join(".git").exists()))
        .flatten();
    let mut roots = Vec::new();
    for parent in cwd.ancestors() {
        roots.extend(settings.project_dirs.iter().map(|d| (parent.join(d), true)));
        if git_root.is_none() || git_root == Some(parent) {
            break;
        }
    }
    for path in &settings.global_dirs {
        let path = if let Ok(relative) = path.strip_prefix("~") {
            let Some(home) = std::env::var_os("HOME") else {
                continue;
            };
            let Ok(home) = PathBuf::from(home).canonicalize() else {
                continue;
            };
            home.join(relative)
        } else {
            path.clone()
        };
        roots.push((path, false));
    }
    for (root, project) in roots {
        check_cancel(cancel)?;
        if search.remaining == 0 {
            break;
        }
        if !root.is_absolute() || root.to_str().is_none() {
            continue;
        }
        match directory(&root) {
            Ok(dir) => search.walk(dir, &root, settings.max_depth, project)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => search
                .catalog
                .warnings
                .push(format!("{}: {e}", root.display())),
        }
    }
    Ok(search.catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_metadata_is_read_and_unsafe_yaml_is_rejected() {
        let mut input = &b"---\nname: test\ndescription: 'Review: code'\n---\n\xff"[..];
        let yaml = header(&mut input).unwrap();
        assert_eq!(input, b"\xff");
        assert!(parse(&yaml, "other").is_none());
        assert_eq!(parse(&yaml, "test").unwrap().1, "Review: code");
        for extra in [
            "name: test",
            "a: &val b\nb: *val",
            "a: !!str text",
            "a: [",
            "description: other",
        ] {
            assert!(
                parse(&format!("{yaml}{extra}\n"), "test").is_none(),
                "{extra}"
            );
        }
        assert!(parse("name: test\ndescription: ''", "test").is_none());
        assert!(header(&mut &b"---\nname: test\n"[..]).is_err());
        let big = format!("---\n{}\n---\n", "x".repeat(HEADER_LIMIT as usize));
        assert!(header(&mut big.as_bytes()).is_err());
    }
}
