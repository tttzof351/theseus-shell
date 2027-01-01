//! One catalog per provider and credential fingerprint. Never persist API keys.
use super::{CachedModels, CatalogRequest, KeyProvider, ModelOption};
use crate::common::persist;
use aws_lc_rs::digest;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, params};
use std::{fs, io, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Key {
    provider: &'static str,
    fingerprint: String,
}

impl CatalogRequest {
    pub(super) fn cache_key(&self) -> Key {
        match self {
            Self::OpenRouter => Key::public(),
            Self::LiteLlm(connection) => Key {
                provider: "litellm",
                fingerprint: URL_SAFE_NO_PAD.encode(digest::digest(
                    &digest::SHA256,
                    format!("{}\0{}", connection.base_url, connection.api_key).as_bytes(),
                )),
            },
            Self::Key(provider, key) => Key {
                provider: provider.section(),
                fingerprint: URL_SAFE_NO_PAD
                    .encode(digest::digest(&digest::SHA256, key.as_bytes())),
            },
        }
    }
}

impl Key {
    fn public() -> Self {
        Self {
            provider: "openrouter",
            fingerprint: String::new(),
        }
    }

    fn legacy(name: &str) -> Option<Self> {
        if name == "openrouter_models.json" {
            return Some(Self::public());
        }
        let (provider, hash) = name.strip_suffix(".json")?.split_once("_models_")?;
        let provider = [KeyProvider::Zai, KeyProvider::Fireworks]
            .into_iter()
            .find(|p| p.section() == provider)?;
        if hash.len() != 43 || URL_SAFE_NO_PAD.decode(hash).ok()?.len() != 32 {
            return None;
        }
        Some(Self {
            provider: provider.section(),
            fingerprint: hash.to_owned(),
        })
    }

    pub(super) fn read(&self, db: &Connection) -> Option<CachedModels> {
        let (fetched_at_unix, json): (u64, String) = db
            .query_row(
                "SELECT fetched_at_unix, models FROM model_cache WHERE provider=?1 AND key_hash=?2",
                params![self.provider, self.fingerprint],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok()?;
        Some(CachedModels {
            fetched_at_unix,
            models: serde_json::from_str(&json).ok()?,
        })
    }

    pub(super) fn write(
        &self,
        db: &Connection,
        timestamp: u64,
        models: &[ModelOption],
    ) -> io::Result<()> {
        db.execute(
            "INSERT INTO model_cache(provider, key_hash, fetched_at_unix, models)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(provider, key_hash) DO UPDATE SET
                fetched_at_unix=excluded.fetched_at_unix, models=excluded.models
             WHERE excluded.fetched_at_unix >= model_cache.fetched_at_unix",
            params![
                self.provider,
                self.fingerprint,
                timestamp,
                serde_json::to_string(models)?
            ],
        )
        .map_err(io::Error::other)?;
        Ok(())
    }
}

pub(super) fn open(dir: &Path) -> io::Result<Connection> {
    let db = persist::open(dir)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS model_cache (
            provider TEXT NOT NULL, key_hash TEXT NOT NULL,
            fetched_at_unix INTEGER NOT NULL, models TEXT NOT NULL,
            PRIMARY KEY(provider, key_hash)
        ) WITHOUT ROWID;",
    )
    .map_err(io::Error::other)?;

    // Import even inactive providers. Each upsert commits before removing its source.
    for entry in fs::read_dir(dir)?.flatten() {
        let Some(key) = entry.file_name().to_str().and_then(Key::legacy) else {
            continue;
        };
        let path = entry.path();
        let Ok(Some(id)) = persist::file_id(&path) else {
            continue;
        };
        let Ok(bytes) = fs::read(&path) else { continue };
        let Ok(cache) = serde_json::from_slice::<CachedModels>(&bytes) else {
            continue;
        };
        if key.write(&db, cache.fetched_at_unix, &cache.models).is_ok()
            && persist::file_id(&path).ok().flatten() == Some(id)
        {
            persist::remove_imported(&path);
        }
    }
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_retries_failed_writes_and_preserves_newer_rows_and_unrelated_files() {
        let dir = std::env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
        let db = open(&dir).unwrap();
        let legacy = dir.join("openrouter_models.json");
        let unknown = dir.join("zai_models_notes.json");
        let valid = r#"{"fetched_at_unix":42,"models":[{"id":"saved"}]}"#;
        fs::write(&legacy, "[").unwrap();
        fs::write(&unknown, valid).unwrap();
        open(&dir).unwrap();
        assert!(legacy.exists());
        fs::write(&legacy, valid).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON model_cache
                          BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
        )
        .unwrap();
        open(&dir).unwrap();
        assert!(legacy.exists());
        assert!(Key::public().read(&db).is_none());
        db.execute_batch("DROP TRIGGER fail").unwrap();
        open(&dir).unwrap();
        assert!(!legacy.exists());
        let catalog = Key::public().read(&db).unwrap();
        assert_eq!(catalog.fetched_at_unix, 42);
        assert_eq!(catalog.models[0].id, "saved");
        fs::write(&legacy, r#"{"fetched_at_unix":1,"models":[{"id":"old"}]}"#).unwrap();
        open(&dir).unwrap();
        assert!(!legacy.exists());
        assert_eq!(Key::public().read(&db).unwrap().models, catalog.models);
        assert_eq!(fs::read_to_string(unknown).unwrap(), valid);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
}
