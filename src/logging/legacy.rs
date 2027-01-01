//! Pre-SQLite sessions have no PID or lease. Snapshot candidates *before*
//! checking processes so a concurrently starting shell cannot lose a new file.
use crate::common::persist::{file_id, remove_imported};
use std::{fs, io, path::Path};

fn legacy_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix("_log.jsonl")
        .or_else(|| name.strip_suffix("_trajectory.json"))
    else {
        return false;
    };
    let mut parts = stem.split('-');
    for len in [4, 2, 2, 2, 2, 2] {
        if !parts
            .next()
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
    }
    match parts.next() {
        None => true,
        Some(seq) => {
            seq.len() >= 6 && seq.bytes().all(|b| b.is_ascii_digit()) && parts.next().is_none()
        }
    }
}

pub(super) fn cleanup(
    dir: &Path,
    other_session: impl FnOnce() -> io::Result<bool>,
) -> io::Result<()> {
    if fs::symlink_metadata(dir)?.file_type().is_symlink() {
        return Ok(());
    }
    let mut candidates = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.file_name().to_str().is_some_and(legacy_name) {
            let path = entry.path();
            if let Some(id) = file_id(&path)? {
                candidates.push((path, id));
            }
        }
    }
    if candidates.is_empty() || other_session()? {
        return Ok(());
    }
    for (path, id) in candidates {
        if file_id(&path)?.as_ref() == Some(&id) {
            remove_imported(&path);
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn other_session() -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        match fs::read(entry.path().join("comm")) {
            Ok(comm) if comm == b"theseus\n" => return Ok(true),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn other_session() -> io::Result<bool> {
    let listing = std::process::Command::new("/bin/ps")
        .args(["-axww", "-o", "pid=", "-o", "comm="])
        .output()?;
    if !listing.status.success() {
        return Ok(true);
    }
    let mut found_self = false;
    for line in String::from_utf8_lossy(&listing.stdout).lines() {
        let Some((pid, command)) = line.trim().split_once(char::is_whitespace) else {
            return Ok(true);
        };
        if pid.parse::<u32>().ok() == Some(std::process::id()) {
            found_self = true;
            continue;
        }
        if Path::new(command.trim())
            .file_name()
            .is_some_and(|file| file == "theseus")
        {
            return Ok(true);
        }
    }
    Ok(!found_self)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defer_legacy_removal_for_other_processes_errors_and_changed_files() {
        let tmp = crate::common::tmp_files::JobDirectory::new().unwrap();
        let log = tmp.0.join("2026-12-31-23-59-59_log.jsonl");
        let snapshot = tmp.0.join("2026-12-31-23-59-59-000001_trajectory.json");
        let unrelated = tmp.0.join("custom_log.jsonl");
        let link = tmp.0.join("2026-12-31-23-59-58_log.jsonl");
        for path in [&log, &snapshot, &unrelated] {
            fs::write(path, "old").unwrap()
        }
        std::os::unix::fs::symlink(&unrelated, &link).unwrap();
        cleanup(&tmp.0, || Ok(true)).unwrap();
        assert!(cleanup(&tmp.0, || Err(io::Error::other("unknown"))).is_err());
        assert!(log.exists() && snapshot.exists());
        cleanup(&tmp.0, || {
            fs::write(&log, "changed")?;
            Ok(false)
        })
        .unwrap();
        assert!(log.exists() && !snapshot.exists());
        cleanup(&tmp.0, || Ok(false)).unwrap();
        assert!(!log.exists() && unrelated.exists() && link.is_symlink());
    }
}
