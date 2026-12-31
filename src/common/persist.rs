//! Shared database. Each tab and catalog worker uses its own connection.
use rusqlite::Connection;
use std::{fs, io, path::Path, time::Duration};

pub(crate) fn directory(home: &Path) -> std::path::PathBuf {
    home.join(".theseus/persist")
}

pub(crate) fn open(dir: &Path) -> io::Result<Connection> {
    fs::create_dir_all(dir)?;
    let path = dir.join("persist.sqlite3");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => (),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err),
        }
    }
    let db = Connection::open(path).map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(2))
        .map_err(io::Error::other)?;
    Ok(db)
}

// If the process exits between COMMIT and unlink, only retry cleanup of the
// same file. Never delete a replacement written by another version.
pub(crate) fn file_id(path: &Path) -> io::Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(format!(
            "{}:{}:{}:{}:{}",
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec()
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular file",
        )),
    }
}

pub(crate) fn remove_imported(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("Could not remove migrated file {}: {error}", path.display());
    }
}
