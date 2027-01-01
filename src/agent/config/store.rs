use std::{
    fs, io,
    path::{Path, PathBuf},
};

use super::{AgentConfig, ConfigInit};
#[cfg(test)]
use std::env;

impl AgentConfig {
    pub fn load_or_create_default() -> io::Result<ConfigInit> {
        let path = default_config_path()?;
        Self::load_or_create_at(path)
    }

    pub fn load_or_create_at(path: impl Into<PathBuf>) -> io::Result<ConfigInit> {
        let path = path.into();
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }

            let config = Self::default_empty();
            if let Err(error) = Self::create_file(&path, config.to_jsonc().as_bytes()) {
                if error.kind() == io::ErrorKind::AlreadyExists && path.is_file() {
                    return Self::load_existing(&path);
                }
                return Err(error);
            }

            return Ok(ConfigInit {
                config,
                path,
                created: true,
            });
        }

        Self::load_existing(&path)
    }

    // Publish only complete files. Concurrent first launches must never
    // truncate or overwrite a config already opened by another tab.
    pub(crate) fn create_file(path: &Path, content: &[u8]) -> io::Result<()> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let tmp = path.with_added_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(content)?;
            file.sync_all()?;
            fs::hard_link(&tmp, path)
        })();
        let _ = fs::remove_file(tmp);
        result
    }

    pub(crate) fn load_existing(path: &Path) -> io::Result<ConfigInit> {
        let config = super::migration::load(path)?;

        Ok(ConfigInit {
            config,
            path: path.to_owned(),
            created: false,
        })
    }

    pub fn save_at(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut text = self.to_jsonc();
        Self::from_jsonc(&text)?;
        if !path.exists() {
            return fs::write(path, text);
        }
        // A settings snapshot never owns OAuth credentials. Keep the latest
        // on-disk grant even if this snapshot predates a refresh.
        let update = ConfigUpdate::start(path)?;
        let existing = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            &update.read_settings()?,
            &super::jsonc_parse_options(),
        )
        .map_err(|_| io::Error::other("Invalid config JSONC"))?;
        if let Some(auth) = existing.get("chatgpt_auth") {
            text.insert_str(
                2,
                &format!(
                    "  \"chatgpt_auth\": {},\n",
                    serde_json::to_string_pretty(auth)?
                ),
            );
        }
        update.commit(&text).map(|_| ())
    }
}

pub fn default_config_path() -> io::Result<PathBuf> {
    Ok(crate::workspace::Catalog::user()?
        .default_root()
        .join("config.jsonc"))
}

// The target inode changes on rename, so all writers lock the same sibling.
// Readers see the old or new file without acquiring a lock.
pub(crate) struct ConfigUpdate {
    path: PathBuf,
    lock: fs::File,
}

impl Drop for ConfigUpdate {
    fn drop(&mut self) {
        // A concurrent PTY fork can hold a copy until exec. Release the lock
        // when the update ends even if that descriptor is still open.
        let _ = self.lock.unlock();
    }
}

impl ConfigUpdate {
    pub fn start(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_added_extension("lock"))?;
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                "Configuration is being updated. Try again shortly.",
            ),
            fs::TryLockError::Error(e) => e,
        })?;
        Ok(Self { path, lock })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub fn read_settings(&self) -> io::Result<String> {
        Ok(super::migration::prepare(self, &self.read()?)?.into_owned())
    }

    pub fn read(&self) -> io::Result<String> {
        fs::read_to_string(&self.path)
    }

    pub fn commit(&self, text: &str) -> io::Result<AgentConfig> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let config = AgentConfig::from_jsonc(text)?;
        let tmp = self
            .path
            .with_added_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(text.as_bytes())?;
            file.set_permissions(fs::metadata(&self.path)?.permissions())?;
            file.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            Ok(config)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_releases_lock_even_when_a_descriptor_is_duplicated() {
        let path = env::temp_dir().join(format!("theseus-lock-{}", uuid::Uuid::new_v4()));
        fs::write(&path, "{}").unwrap();
        let update = ConfigUpdate::start(&path).unwrap();
        let duplicate = update.lock.try_clone().unwrap();
        assert!(
            matches!(ConfigUpdate::start(&path), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        drop(update);
        drop(ConfigUpdate::start(&path).unwrap());
        drop(duplicate);
        fs::remove_file(path.with_added_extension("lock")).unwrap();
        fs::remove_file(path).unwrap();
    }
}
