//! A workspace is selected once per session. Only explicit activation writes
//! the preference for future processes. No worker consults that preference.
use crate::agent::{AgentConfig, ConfigInit};
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const DEFAULT: &str = "default";

#[derive(Clone)]
pub(crate) struct Workspace {
    pub name: String,
    root: PathBuf,
    // Directory locks survive config replacement and disappear on process exit.
    leases: Vec<Arc<File>>,
}

pub(crate) struct Catalog {
    base: PathBuf,
}

pub(crate) struct Removal {
    pub name: String,
    pub path: PathBuf,
    directory: File,
}

fn validate(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name.starts_with(char::is_alphanumeric)
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.".contains(c))
        || (name != DEFAULT && name.eq_ignore_ascii_case(DEFAULT))
    {
        return Err(io::Error::other(
            "Invalid workspace name. Start with a letter or digit and use letters, digits, dots, underscores or hyphens (up to 64 bytes).",
        ));
    }
    Ok(())
}

fn checked_dir(path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.is_dir() {
        return Err(io::Error::other(format!(
            "Not a workspace directory: {}",
            path.display()
        )));
    }
    Ok(())
}

impl Catalog {
    pub fn user() -> io::Result<Self> {
        let home = env::var_os("HOME")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        Ok(Self {
            // Resolve aliases of HOME (not links within a skill search root).
            base: fs::canonicalize(&home)
                .or_else(|_| std::path::absolute(home))?
                .join(".theseus"),
        })
    }

    pub fn default_root(&self) -> &Path {
        &self.base
    }

    fn named(&self) -> PathBuf {
        self.base.join("workspaces")
    }

    // Keep selection + lease acquisition atomic with respect to management
    // operations. Never wait on a session lock while holding this lock.
    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.base)?;
        let f = File::open(&self.base)?;
        f.lock()?;
        Ok(f)
    }

    pub fn active(&self) -> io::Result<String> {
        let name = match fs::read_to_string(self.base.join("active-workspace")) {
            Ok(text) => text.trim_end_matches(['\r', '\n']).to_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => DEFAULT.to_owned(),
            Err(e) => return Err(e),
        };
        validate(&name)?;
        Ok(name)
    }

    pub fn list(&self) -> io::Result<Vec<String>> {
        let mut names = vec![DEFAULT.to_owned()];
        let dir = self.named();
        if dir.try_exists()? {
            checked_dir(&dir)?;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if let Ok(name) = entry.file_name().into_string()
                    && name != DEFAULT
                    && validate(&name).is_ok()
                    && entry.file_type()?.is_dir()
                {
                    names.push(name);
                }
            }
            names[1..].sort();
        }
        Ok(names)
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        validate(name)?;
        if name == DEFAULT {
            return Ok(self.base.clone());
        }
        // Match the stored spelling even on case-insensitive filesystems.
        if !self.list()?.iter().any(|n| n == name) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Unknown workspace '{name}'. Create it with --create-workspace {name}."),
            ));
        }
        Ok(self.named().join(name))
    }

    fn acquire(&self, name: &str) -> io::Result<Workspace> {
        let root = self.path(name)?;
        let mut workspace = Workspace {
            name: name.into(),
            root,
            leases: vec![],
        };
        if name != DEFAULT {
            let lock = File::open(&workspace.root)?;
            lock.lock_shared()?;
            workspace.leases.push(Arc::new(lock));
        }
        Ok(workspace)
    }

    pub fn select(
        &self,
        name: Option<&str>,
        config: Option<&Path>,
        readonly: bool,
    ) -> io::Result<Workspace> {
        // Empty read-only queries must not create a Theseus installation.
        if readonly && !self.base.try_exists()? {
            return self.acquire(name.unwrap_or(DEFAULT));
        }
        let _lock = self.lock()?;
        let active;
        let mut ws = self.acquire(match name {
            Some(name) => name,
            None => {
                active = self.active()?;
                &active
            }
        })?;
        let file = config
            .map(Path::to_owned)
            .unwrap_or_else(|| ws.config_path());
        if !readonly
            && let Ok(path) = file.canonicalize()
            && let Ok(named) = self.named().canonicalize()
            && let Ok(relative) = path.strip_prefix(named)
            && let Some(other) = relative.iter().next().and_then(|v| v.to_str())
            && other != ws.name
        {
            ws.leases.extend(self.acquire(other)?.leases);
        }
        Ok(ws)
    }

    pub fn activate(&self, workspace: &Workspace) -> io::Result<()> {
        let _lock = self.lock()?;
        let path = self.base.join("active-workspace");
        if self.active().is_ok_and(|v| v == workspace.name) {
            return Ok(());
        }
        let tmp = self.base.join(format!(".active-{}", uuid::Uuid::new_v4()));
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            writeln!(file, "{}", workspace.name)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    fn destination(&self, name: &str) -> io::Result<PathBuf> {
        validate(name)?;
        let path = self.named().join(name);
        if name == DEFAULT || path.symlink_metadata().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Workspace already exists",
            ));
        }
        Ok(path)
    }

    pub fn create(&self, name: &str, source: Option<&str>) -> io::Result<()> {
        let _lock = self.lock()?;
        let parent = self.named();
        if !parent.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(&parent)?;
        }
        checked_dir(&parent)?;
        let destination = self.destination(name)?;
        let content = match source {
            Some(name) => {
                let source = self.acquire(name)?;
                let path = source.checked_config_path()?;
                if name == DEFAULT && !path.try_exists()? {
                    source.load()?;
                }
                fs::read(path)?
            }
            None => AgentConfig::default_empty().to_jsonc().into_bytes(),
        };
        let temp = parent.join(format!(".create-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&temp)?;
        let result = (|| {
            AgentConfig::create_file(&temp.join("config.jsonc"), &content)?;
            fs::rename(&temp, destination)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(temp);
        }
        result
    }

    fn exclusive(&self, name: &str) -> io::Result<Removal> {
        if name == DEFAULT || self.active()? == name {
            return Err(io::Error::other(
                "Cannot rename or delete the default or active workspace",
            ));
        }
        let path = self.path(name)?;
        let directory = File::open(&path)?;
        directory.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => {
                io::Error::other("Workspace is in use by a live session")
            }
            fs::TryLockError::Error(e) => e,
        })?;
        Ok(Removal {
            name: name.into(),
            path,
            directory,
        })
    }

    pub fn rename(&self, name: &str, new: &str) -> io::Result<()> {
        let _lock = self.lock()?;
        let source = self.exclusive(name)?;
        fs::rename(&source.path, self.destination(new)?)
    }

    pub fn prepare_removal(&self, name: &str) -> io::Result<Removal> {
        let _lock = self.lock()?;
        let target = self.exclusive(name)?;
        target.directory.unlock()?;
        Ok(target)
    }

    pub fn remove(&self, target: Removal) -> io::Result<()> {
        let trash = {
            let _lock = self.lock()?;
            let current = self.exclusive(&target.name)?;
            let before = target.directory.metadata()?;
            let now = current.directory.metadata()?;
            if before.dev() != now.dev() || before.ino() != now.ino() {
                return Err(io::Error::other("Workspace changed during confirmation"));
            }
            let trash = self
                .named()
                .join(format!(".delete-{}", uuid::Uuid::new_v4()));
            fs::rename(current.path, &trash)?;
            trash
        };
        fs::remove_dir_all(trash)
    }
}

impl Workspace {
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.jsonc")
    }
    pub fn persist_dir(&self) -> PathBuf {
        self.root.join("persist")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn checked_config_path(&self) -> io::Result<PathBuf> {
        let path = self.config_path();
        if self.name != DEFAULT && !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("Expected a regular workspace config file"));
        }
        Ok(path)
    }

    pub fn load(&self) -> io::Result<ConfigInit> {
        if self.name == DEFAULT {
            AgentConfig::load_or_create_at(self.config_path())
        } else {
            AgentConfig::load_existing(&self.checked_config_path()?)
        }
    }

    pub fn resolve(&self, paths: &mut [PathBuf]) {
        for path in paths {
            if let Ok(rest) = path.strip_prefix("$WORKSPACE") {
                *path = self.root.join(rest);
            }
        }
    }

    // Resolve a runtime copy. The editor must always save the original markers.
    pub fn runtime(&self, mut config: AgentConfig) -> AgentConfig {
        self.resolve(&mut config.skills.global_dirs);
        self.resolve(&mut config.shell_settings.completion.spec_dirs);
        for server in config.mcp_servers.values_mut() {
            if matches!(server.transport, crate::agent::McpTransport::Stdio) {
                for (k, v) in &config.workspace_settings.env {
                    server.env.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::tmp_files::JobDirectory;
    use serde_json::{Value, json};

    fn fixture() -> (JobDirectory, Catalog) {
        let home = JobDirectory::new().unwrap();
        let base = home.0.join(".theseus");
        (home, Catalog { base })
    }

    #[test]
    fn simultaneous_creation_and_invalid_paths_cannot_replace_data() -> io::Result<()> {
        let (home, catalog) = fixture();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let create = || {
                barrier.wait();
                catalog.create("work", None)
            };
            let first = s.spawn(create);
            let second = create();
            let first = first.join().unwrap();
            assert_ne!(first.is_ok(), second.is_ok());
            assert_eq!(
                first.and(second).unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
        });
        for name in [
            "",
            ".",
            "..",
            "x/../test",
            "a/b",
            "a\n",
            "default",
            "DEFAULT",
        ] {
            assert!(catalog.create(name, None).is_err());
        }
        std::os::unix::fs::symlink(&home.0, catalog.named().join("alias"))?;
        assert!(catalog.prepare_removal("alias").is_err());
        assert!(catalog.select(Some("alias"), None, false).is_err());
        assert_eq!(catalog.list()?, ["default", "work"]);
        let config = catalog.path("work")?.join("config.jsonc");
        fs::rename(&config, home.0.join("outside"))?;
        std::os::unix::fs::symlink(home.0.join("outside"), &config)?;
        assert!(catalog.create("copy", Some("work")).is_err());
        assert!(!catalog.named().join("copy").exists());
        catalog.remove(catalog.prepare_removal("work")?)?;
        assert!(home.0.join("outside").exists());
        Ok(())
    }

    #[test]
    fn deletion_rechecks_leases_active_choice_and_directory_identity() -> io::Result<()> {
        let (_home, catalog) = fixture();
        catalog.create("work", None)?;
        let select = |name| catalog.select(Some(name), None, false);
        let prepare = || catalog.prepare_removal("work");
        let removal = prepare()?;
        let file = catalog.path("work")?.join("config.jsonc");
        let reader = catalog.select(Some(DEFAULT), Some(&file), false)?;
        assert!(catalog.remove(removal).is_err());
        assert!(catalog.rename("work", "new").is_err());
        drop(reader);
        let removal = prepare()?;
        catalog.activate(&select("work")?)?;
        assert!(catalog.remove(removal).is_err());
        assert!(catalog.rename("work", "new").is_err());
        assert!(catalog.prepare_removal(DEFAULT).is_err());
        catalog.activate(&select(DEFAULT)?)?;
        let stale = prepare()?;
        catalog.rename("work", "renamed")?;
        catalog.create("work", None)?;
        assert!(catalog.remove(stale).is_err());
        assert!(file.exists());
        catalog.remove(prepare()?)?;
        assert_eq!(catalog.list()?, ["default", "renamed"]);
        Ok(())
    }

    #[test]
    fn explicit_choice_recovers_from_missing_or_corrupt_preference() -> io::Result<()> {
        let (_home, catalog) = fixture();
        let default = catalog.select(None, None, true)?;
        assert!(!catalog.base.exists());
        catalog.create("work", None)?;
        for invalid in ["missing", "../work", ""] {
            fs::write(catalog.base.join("active-workspace"), invalid)?;
            assert!(catalog.select(None, None, false).is_err());
            assert_eq!(
                catalog.select(Some(DEFAULT), None, false)?.name,
                default.name
            );
            catalog.activate(&default)?;
            assert_eq!(catalog.active()?, DEFAULT);
        }
        Ok(())
    }

    #[test]
    fn clone_copies_only_raw_config_then_migrates_each_workspace_independently() -> io::Result<()> {
        let (_home, catalog) = fixture();
        let default = catalog.select(None, None, false)?;
        let template = default.load()?.config.to_jsonc();
        let mut old: Value = serde_json::from_str(&template)?;
        old.as_object_mut().unwrap().remove("workspace_settings");
        old["shell_settings"]["prompt"]
            .as_object_mut()
            .unwrap()
            .remove("show_workspace");
        old["skills"]["global_dirs"] = json!(["~/.theseus/skills", "/custom"]);
        old["shell_settings"]["completion"]["spec_dirs"] =
            json!(["/other", "~/.theseus/completions"]);
        old["chatgpt_auth"] = json!({"refresh_token":"fixture-token"});
        old["unknown"] = json!(["keep", 42]);
        let text =
            serde_json::to_string_pretty(&old)?.replace("\"/custom\"", "/* stay */ \"/custom\"");
        fs::write(default.config_path(), &text)?;
        catalog.create("work", Some(DEFAULT))?;
        let work = catalog.select(Some("work"), None, false)?;
        fs::create_dir(work.persist_dir())?;
        fs::write(work.persist_dir().join("db"), "data")?;
        catalog.create("copy", Some("work"))?;
        let copy = catalog.select(Some("copy"), None, false)?;
        assert_eq!(fs::read_dir(&copy.root)?.count(), 1);
        assert_eq!(fs::read_to_string(copy.config_path())?, text);
        catalog.create("clean", None)?;
        assert_eq!(
            fs::read_to_string(catalog.path("clean")?.join("config.jsonc"))?,
            template
        );
        for workspace in [&copy, &work, &default] {
            assert_eq!(fs::read_to_string(workspace.config_path())?, text);
            let init = workspace.load()?;
            assert!(init.config.shell_settings.prompt.show_workspace);
            let migrated = fs::read_to_string(&init.path)?;
            for token in [
                "fixture-token",
                "unknown",
                "/* stay */",
                "$WORKSPACE/skills",
                "$WORKSPACE/completions",
                "workspace_settings",
                "show_workspace",
            ] {
                assert!(migrated.contains(token), "{token}");
            }
            let config = workspace.runtime(init.config);
            assert_eq!(
                config.skills.global_dirs,
                [workspace.root.join("skills"), "/custom".into()]
            );
            assert_eq!(
                config.shell_settings.completion.spec_dirs,
                [PathBuf::from("/other"), workspace.root.join("completions")]
            );
            workspace.load()?;
            assert_eq!(fs::read_to_string(init.path)?, migrated);
        }
        Ok(())
    }

    #[test]
    fn environment_is_validated_and_server_overrides_remain_local() -> io::Result<()> {
        let (_home, catalog) = fixture();
        let workspace = catalog.select(None, None, false)?;
        let mut cfg: Value = serde_json::from_str(&workspace.load()?.config.to_jsonc())?;
        cfg["shell_settings"]["prompt"]["show_workspace"] = false.into();
        cfg["workspace_settings"]["env"] = json!({"COLOR":"red","VALUE":"$WORKSPACE"});
        cfg["mcp_servers"] = json!({"demo":{"command":"test","env":{"COLOR":"blue"}}});
        fs::write(workspace.config_path(), cfg.to_string())?;
        let config = workspace.runtime(workspace.load()?.config);
        assert!(!config.shell_settings.prompt.show_workspace);
        assert_eq!(config.workspace_settings.env["COLOR"], "red");
        assert_eq!(config.mcp_servers["demo"].env["COLOR"], "blue");
        assert_eq!(config.mcp_servers["demo"].env["VALUE"], "$WORKSPACE");
        assert!(!format!("{:?}", config.mcp_servers).contains("$WORKSPACE"));
        assert!(!format!("{:?}", config.workspace_settings).contains("red"));
        for invalid in [
            json!({"HOME":"secret"}),
            json!({"X=":"secret"}),
            json!({"":"secret"}),
            json!({"VAR":"secret\0"}),
            json!({"VAR":42}),
        ] {
            cfg["workspace_settings"]["env"] = invalid;
            let text = cfg.to_string();
            fs::write(workspace.config_path(), &text)?;
            let error = workspace.load().err().unwrap();
            assert!(!error.to_string().contains("secret"));
            assert_eq!(fs::read_to_string(workspace.config_path())?, text);
        }
        Ok(())
    }
}
