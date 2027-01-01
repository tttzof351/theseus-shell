//! Shared database. Each tab and catalog worker uses its own connection.
use rusqlite::Connection;
use std::{fs, io, path::Path, time::Duration};

pub(crate) fn directory(home: &Path) -> std::path::PathBuf {
    home.join(".theseus/persist")
}

pub(crate) fn open(dir: &Path) -> io::Result<Connection> {
    fs::create_dir_all(dir)?;
    // Coordinate the one-time rebuild across the history and model cache
    // connections. VACUUM cannot run inside a schema transaction.
    let directory = fs::File::open(dir)?;
    directory.lock()?;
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
    enable_auto_vacuum(&db).map_err(io::Error::other)?;
    Ok(db)
}

fn enable_auto_vacuum(db: &Connection) -> rusqlite::Result<()> {
    let mode = || db.query_row("PRAGMA auto_vacuum", [], |row| row.get::<_, i32>(0));
    if mode()? != 1 {
        db.execute_batch("PRAGMA auto_vacuum=FULL;")?;
        // Empty databases and incremental mode switch immediately. Existing
        // NONE databases need SQLite to rebuild the page pointer map once.
        if mode()? != 1 {
            db.execute_batch("VACUUM;")?;
        }
    }
    Ok(())
}

pub(crate) fn budget(amount: usize, unit: usize) -> i64 {
    i64::try_from(amount.saturating_mul(unit)).unwrap_or(i64::MAX)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn concurrent_auto_vacuum_upgrade_preserves_data_and_reclaims_pages() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("persist.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA auto_vacuum=NONE;
            CREATE TABLE history(id INTEGER PRIMARY KEY AUTOINCREMENT, command TEXT, output BLOB);
            INSERT INTO history VALUES(42,'echo hello',zeroblob(1048576));
            CREATE TABLE model_cache(key TEXT PRIMARY KEY, models TEXT) WITHOUT ROWID;
            INSERT INTO model_cache VALUES('test','[1]');",
        )
        .unwrap();
        let version = |db: &Connection| {
            db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        let before = version(&db);
        drop(db);
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    barrier.wait();
                    let db = open(&dir).unwrap();
                    assert_eq!(
                        db.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))
                            .unwrap(),
                        1
                    );
                    assert_eq!(
                        db.query_row("SELECT models FROM model_cache WHERE key='test'", [], |r| r
                            .get::<_, String>(0))
                            .unwrap(),
                        "[1]"
                    );
                    assert_eq!(version(&db), before + 1);
                });
            }
        });
        let db = open(&dir).unwrap();
        assert_eq!(version(&db), before + 1);
        let size = fs::metadata(&path).unwrap().len();
        let updated = db
            .execute(
                "UPDATE history SET output=NULL
             WHERE id=42 AND command='echo hello' AND length(output)=1048576",
                [],
            )
            .unwrap();
        assert_eq!(updated, 1);
        assert!(fs::metadata(&path).unwrap().len() < size / 2);
        db.execute("INSERT INTO history(command) VALUES ('next')", [])
            .unwrap();
        assert_eq!(db.last_insert_rowid(), 43);
        assert_eq!(
            db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
}
