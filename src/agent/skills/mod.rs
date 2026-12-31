//! Skills are context records. Only the current directory's selection is projected into chat.
mod discovery;
use super::{Agent, AgentRunContext, SkillsSettings, messages::TrajectoryMessage};
use crate::common::{
    cancellation::CancellationEvent,
    events::{BlockKind, EventSink},
};
use discovery::{Version, scan};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
};

const CATALOG_LIMIT: usize = 32 * 1024;
const MANUAL_LIMIT: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub(crate) struct Skill {
    pub entry: Entry,
    version: Version,
    pub project: bool,
    pub active: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Reminder {
    SkillsCatalog {
        working_dir: PathBuf,
        entries: Vec<Entry>,
    },
    Skill {
        working_dir: PathBuf,
        name: String,
        path: PathBuf,
        file_version: Version,
        instructions: String,
    },
}

impl std::fmt::Debug for Reminder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SkillsCatalog { .. } => "SkillsCatalog",
            Self::Skill { .. } => "Skill",
        })
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn location(path: &Path) -> String {
    escape(&path.to_string_lossy())
}

impl Entry {
    fn render(&self) -> String {
        format!(
            "<skill><name>{}</name><description>{}</description><location>{}</location></skill>\n",
            escape(&self.name),
            escape(&self.description),
            location(&self.path)
        )
    }
}

impl Reminder {
    pub(super) fn render(&self, read_file: bool) -> String {
        match self {
            Self::SkillsCatalog {
                working_dir,
                entries,
            } => {
                let hint = if read_file {
                    "When relevant, use read_file with path and start_line=1 to read SKILL.md. Continue in chunks if needed. Skip instructions already provided. Resolve references relative to the skill directory."
                } else {
                    "The user can activate a skill with /skills."
                };
                format!(
                    "<reminder>\n<working_dir>{}</working_dir>\nAvailable skills for this directory. {hint}\n<available_skills>\n{}</available_skills>\n</reminder>",
                    location(working_dir),
                    entries.iter().map(Entry::render).collect::<String>()
                )
            }
            Self::Skill {
                working_dir,
                name,
                path,
                instructions,
                ..
            } => format!(
                "<reminder>\nThe user explicitly activated this skill for the current directory.\n<working_dir>{}</working_dir>\n<skill><name>{}</name><base_dir>{}</base_dir><instructions>{}</instructions></skill>\n</reminder>",
                location(working_dir),
                escape(name),
                location(path.parent().unwrap_or(working_dir)),
                escape(instructions)
            ),
        }
    }

    fn matches(&self, cwd: &Path, skill: &Skill) -> bool {
        let Self::Skill {
            working_dir,
            name,
            path,
            file_version,
            ..
        } = self
        else {
            return false;
        };
        working_dir == cwd
            && name == &skill.entry.name
            && path == &skill.entry.path
            && file_version == &skill.version
    }
}

impl TrajectoryMessage {
    fn reminder(&self) -> Option<&Reminder> {
        match self {
            Self::Reminder { reminder } => Some(reminder),
            _ => None,
        }
    }
}

pub(super) fn latest_manual(
    history: &[TrajectoryMessage],
) -> impl Iterator<Item = (usize, &TrajectoryMessage)> {
    let mut seen = HashSet::new();
    history
        .iter()
        .enumerate()
        .rev()
        .filter_map(move |(index, m)| {
            let Reminder::Skill {
                working_dir, name, ..
            } = m.reminder()?
            else {
                return None;
            };
            seen.insert((working_dir, name)).then_some((index, m))
        })
}

#[derive(Clone, Default)]
pub(super) struct Skills {
    settings: SkillsSettings,
    cwd: Option<PathBuf>,
    catalog: Option<usize>,
    manual: Vec<usize>,
    refresh: bool,
}

impl Skills {
    pub(super) fn new(settings: SkillsSettings) -> Self {
        Self {
            settings,
            ..Default::default()
        }
    }
    pub(super) fn reset(&mut self) {
        self.cwd = None;
        self.catalog = None;
        self.manual.clear();
        self.refresh = false;
    }
    pub(super) fn selected(&self, index: usize) -> bool {
        self.settings.enabled && (self.catalog == Some(index) || self.manual.contains(&index))
    }
}

fn cwd(path: Option<&Path>) -> io::Result<PathBuf> {
    path.unwrap_or(Path::new(".")).canonicalize()
}
fn check_cancel(cancel: &CancellationEvent) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

pub(super) fn notice(output: Option<&EventSink>, text: &str) -> io::Result<()> {
    if let Some(sink) = output {
        sink.message(BlockKind::Notice, &format!("◆ {text}"))?;
    }
    Ok(())
}

fn catalog_entries(dir: &Path, skills: &[Skill]) -> Vec<Entry> {
    let mut size = Reminder::SkillsCatalog {
        working_dir: dir.to_owned(),
        entries: vec![],
    }
    .render(true)
    .len();
    let mut entries = vec![];
    for skill in skills {
        let bytes = skill.entry.render().len();
        if size + bytes <= CATALOG_LIMIT {
            size += bytes;
            entries.push(skill.entry.clone());
        }
    }
    entries
}

pub(crate) fn availability(entries: &[Entry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut names = entries
        .iter()
        .take(5)
        .map(|e| e.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if entries.len() > 5 {
        names.push_str(&format!(" +{} more", entries.len() - 5));
    }
    Some(format!("Skills available: {names}"))
}

/// Local discovery does not add anything to the conversation until the next request.
#[derive(Clone, Debug)]
pub(crate) struct SkillSnapshot {
    dir: PathBuf,
    skills: Vec<Skill>,
}

impl SkillSnapshot {
    pub(crate) fn discover(settings: &SkillsSettings, path: &Path) -> Option<Self> {
        if !settings.enabled {
            return None;
        }
        let dir = cwd(Some(path)).ok()?;
        let skills = scan(settings, &dir, &CancellationEvent::new()).ok()?.skills;
        Some(Self { dir, skills })
    }

    pub(crate) fn entries(&self) -> Vec<Entry> {
        catalog_entries(&self.dir, &self.skills)
    }
}

impl Agent {
    pub(super) fn list_skills(
        &mut self,
        dir: Option<&Path>,
        cancel: &CancellationEvent,
        output: &EventSink,
    ) -> io::Result<Vec<Skill>> {
        if !self.skills.settings.enabled {
            return Ok(vec![]);
        }
        let dir = cwd(dir)?;
        let mut catalog = scan(&self.skills.settings, &dir, cancel)?;
        check_cancel(cancel)?;
        self.skills.refresh = true;
        for msg in catalog.warnings.iter().take(5) {
            let safe: String = msg.chars().filter(|c| !c.is_control()).take(240).collect();
            output.message(BlockKind::Diagnostic, &safe)?;
        }
        let active: Vec<_> = latest_manual(&self.trajectory)
            .filter_map(|(_, m)| m.reminder())
            .collect();
        for skill in &mut catalog.skills {
            skill.active = active.iter().any(|r| r.matches(&dir, skill));
        }
        if catalog.skills.is_empty() {
            notice(Some(output), "No skills found")?;
        }
        Ok(catalog.skills)
    }

    pub(super) fn activate_skill(
        &mut self,
        dir: Option<&Path>,
        chosen: &Skill,
        cancel: &CancellationEvent,
        output: &EventSink,
    ) -> io::Result<()> {
        if !self.skills.settings.enabled {
            return Ok(());
        }
        let dir = cwd(dir)?;
        let catalog = scan(&self.skills.settings, &dir, cancel)?;
        let skill = catalog
            .skills
            .iter()
            .find(|s| s.entry == chosen.entry && s.version == chosen.version)
            .ok_or_else(|| io::Error::other("Skill changed. Open /skills again."))?;
        let instructions = discovery::body(skill)?;
        let reminder = Reminder::Skill {
            working_dir: dir.clone(),
            name: skill.entry.name.clone(),
            path: skill.entry.path.clone(),
            file_version: skill.version.clone(),
            instructions,
        };
        let mut size = reminder.render(false).len();
        if size > discovery::BODY_LIMIT {
            return Err(io::Error::other("Skill exceeds 64 KiB"));
        }
        for (_, m) in latest_manual(&self.trajectory) {
            let Some(
                old @ Reminder::Skill {
                    working_dir,
                    name,
                    instructions,
                    ..
                },
            ) = m.reminder()
            else {
                continue;
            };
            if working_dir != &dir {
                continue;
            }
            if name == &skill.entry.name {
                if old.matches(&dir, skill)
                    && let Reminder::Skill {
                        instructions: new, ..
                    } = &reminder
                    && instructions == new
                {
                    return Ok(());
                }
            } else if catalog.skills.iter().any(|s| old.matches(&dir, s)) {
                size += old.render(false).len();
            }
        }
        if size > MANUAL_LIMIT {
            return Err(io::Error::other("Active skills exceed 128 KiB"));
        }
        check_cancel(cancel)?;
        self.trajectory
            .push(TrajectoryMessage::Reminder { reminder });
        self.skills.refresh = true;
        self.write_trajectory();
        notice(
            Some(output),
            &format!("Skill activated: {}", skill.entry.name),
        )
    }

    pub(super) fn prepare_skills(&mut self, context: &mut AgentRunContext) -> io::Result<()> {
        context.skill_paths.clear();
        if !self.skills.settings.enabled {
            return Ok(());
        }
        let Ok(dir) = cwd(context.working_dir.as_deref()) else {
            self.skills.reset();
            return Ok(());
        };
        if self.skills.cwd.as_ref() != Some(&dir)
            || self.skills.catalog.is_none()
            || self.skills.refresh
            || context.skill_snapshot.is_some()
        {
            // Recheck empty directories in case a skill was created since cd.
            let skills = match context.skill_snapshot.take() {
                Some(snapshot) if snapshot.dir == dir && !snapshot.skills.is_empty() => {
                    snapshot.skills
                }
                _ => scan(&self.skills.settings, &dir, &context.cancellation)?.skills,
            };
            check_cancel(&context.cancellation)?;
            let entries = catalog_entries(&dir, &skills);
            if context.announce_skills
                && let Some(text) = availability(&entries)
            {
                notice(context.output.as_ref(), &text)?;
            }
            self.select_skills(dir, &skills, entries);
        }
        if let Some(i) = self.skills.catalog
            && let Some(Reminder::SkillsCatalog { entries, .. }) = self.trajectory[i].reminder()
        {
            context.skill_paths = entries
                .iter()
                .map(|e| (e.path.clone(), e.name.clone()))
                .collect::<BTreeMap<_, _>>();
        }
        Ok(())
    }

    fn select_skills(&mut self, dir: PathBuf, skills: &[Skill], entries: Vec<Entry>) {
        let mut budget = MANUAL_LIMIT;
        self.skills.manual = latest_manual(&self.trajectory)
            .filter_map(|(i, m)| {
                let r = m.reminder()?;
                if !skills.iter().any(|s| r.matches(&dir, s)) {
                    return None;
                }
                budget = budget.checked_sub(r.render(false).len())?;
                Some(i)
            })
            .collect();

        // After resume the last catalog can be reused only after comparing it
        // with disk. A turn in an empty directory has no trajectory record.
        let previous = match &self.skills.cwd {
            None => self
                .trajectory
                .iter()
                .rposition(|m| matches!(m.reminder(), Some(Reminder::SkillsCatalog { .. }))),
            Some(last) if last == &dir => self.skills.catalog,
            _ => None,
        };
        self.skills.cwd = Some(dir.clone());
        self.skills.refresh = false;
        self.skills.catalog = None;
        if entries.is_empty() {
            return;
        }
        if let Some(i) = previous
            && let Some(Reminder::SkillsCatalog {
                working_dir,
                entries: old,
            }) = self.trajectory[i].reminder()
            && *working_dir == dir
            && old == &entries
        {
            self.skills.catalog = Some(i);
            return;
        }
        self.skills.catalog = Some(self.trajectory.len());
        self.trajectory.push(TrajectoryMessage::Reminder {
            reminder: Reminder::SkillsCatalog {
                working_dir: dir,
                entries,
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentConfig, config::Provider};
    use std::fs;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("theseus-skills-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }
        fn write(&self, folder: &str, name: &str, desc: &str) -> PathBuf {
            let folder = self.0.join(folder).join(name);
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("SKILL.md");
            let contents = format!(
                "\u{feff}---\r\nname: {name}\r\ndescription: >-\r\n  {desc}\r\n\
                 tools: [bad]\r\nallowed-tools: bash\r\n---\r\nSECRET_BODY & </reminder>\n---\n"
            );
            fs::write(&path, contents).unwrap();
            path
        }
        fn config(&self) -> AgentConfig {
            let mut config = AgentConfig::default_empty();
            config.skills.global_dirs.clear();
            config
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn prepare(agent: &mut Agent, path: &Path) -> String {
        let mut ctx = AgentRunContext {
            working_dir: Some(path.to_owned()),
            ..Default::default()
        };
        agent.prepare_skills(&mut ctx).unwrap();
        agent
            .completion_messages()
            .into_iter()
            .filter_map(|m| m.content_text())
            .filter(|s| s.starts_with("<reminder>"))
            .collect()
    }

    #[test]
    fn first_request_reuses_the_directory_snapshot_without_another_notice() {
        let f = Fixture::new();
        let file = f.write(".agents/skills", "review", "Review changes");
        let config = f.config();
        let snapshot = SkillSnapshot::discover(&config.skills, &f.0).unwrap();
        assert_eq!(snapshot.entries()[0].name, "review");
        fs::remove_file(file).unwrap();

        let mut agent = Agent::new(config);
        let initial = agent.trajectory.len();
        let (sink, events) = EventSink::channel(CancellationEvent::new());
        let mut context = AgentRunContext {
            working_dir: Some(f.0.clone()),
            skill_snapshot: Some(snapshot),
            output: Some(sink),
            ..Default::default()
        };
        agent.prepare_skills(&mut context).unwrap();
        assert_eq!(agent.trajectory.len(), initial + 1);
        assert_eq!(context.skill_paths.values().collect::<Vec<_>>(), ["review"]);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn empty_snapshot_on_return_invalidates_the_previous_catalog() {
        let f = Fixture::new();
        let file = f.write(".agents/skills", "review", "Review changes");
        let config = f.config();
        let mut agent = Agent::new(config.clone());
        assert!(prepare(&mut agent, &f.0).contains("review"));
        fs::remove_file(file).unwrap();
        let mut context = AgentRunContext {
            working_dir: Some(f.0.clone()),
            skill_snapshot: SkillSnapshot::discover(&config.skills, &f.0),
            ..Default::default()
        };
        agent.prepare_skills(&mut context).unwrap();
        assert!(context.skill_paths.is_empty());
        assert!(prepare(&mut agent, &f.0).is_empty());
    }

    #[test]
    fn current_directory_catalog_is_unique_and_empty_turns_are_silent() {
        let f = Fixture::new();
        let a = f.0.join("a");
        let b = f.0.join("b");
        f.write("a/.agents/skills", "review", "ALPHA");
        f.write("b/.agents/skills", "review", "BETA");
        let mut agent = Agent::new(f.config());
        let original = agent.trajectory.len();
        for (index, dir) in [&a, &a, &b, &a, &f.0, &f.0, &a].into_iter().enumerate() {
            let text = prepare(&mut agent, dir);
            assert_eq!(text.contains("ALPHA"), dir == &a);
            assert_eq!(text.contains("BETA"), dir == &b);
            assert_eq!(text.matches("<reminder>").count(), usize::from(dir != &f.0));
            assert_eq!(
                agent.trajectory.len(),
                original + [1, 1, 2, 3, 3, 3, 4][index]
            );
            assert!(!text.contains("SECRET_BODY"));
        }
        let (sink, _rx) = EventSink::channel(CancellationEvent::new());
        fs::remove_dir_all(a.join(".agents")).unwrap();
        agent
            .list_skills(Some(&a), &CancellationEvent::new(), &sink)
            .unwrap();
        assert!(prepare(&mut agent, &a).is_empty());
    }

    #[test]
    fn search_bounds_git_shadowing_links_and_cancellation() {
        let f = Fixture::new();
        let dir = f.0.join("repo/sub");
        fs::create_dir_all(&dir).unwrap();
        fs::write(f.0.join("repo/.git"), "gitdir: elsewhere").unwrap();
        f.write(".agents/skills", "outside", "not visible");
        f.write("repo/.agents/skills", "review", "local");
        f.write("repo/sub/.agents/skills/team", "deep", "nested");
        f.write("global", "review", "global");
        f.write("global", "release", "release");
        std::os::unix::fs::symlink(f.0.join("global"), dir.join(".agents/skills/loop")).unwrap();
        let mut settings = f.config().skills;
        settings.global_dirs.push(f.0.join("global"));
        let cancel = CancellationEvent::new();
        let names = |settings: &SkillsSettings| {
            scan(settings, &dir, &cancel)
                .unwrap()
                .skills
                .into_iter()
                .map(|s| s.entry.description)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&settings), ["release", "global"]);
        settings.max_depth = 2;
        settings.search_parents = true;
        assert_eq!(names(&settings), ["nested", "local", "release"]);
        cancel.cancel();
        assert!(
            matches!(scan(&settings, &dir, &cancel), Err(e) if e.kind() == io::ErrorKind::Interrupted)
        );
        settings.enabled = false;
        assert!(names(&settings).is_empty());
    }

    #[test]
    fn explicit_selection_is_local_scoped_and_revalidated_on_resume() {
        let f = Fixture::new();
        let path = f.write(".agents/skills", "review", "review & check");
        let mut config = f.config();
        config.agent_settings.build_in_tools.clear();
        let mut agent = Agent::new(config.clone());
        let cancel = CancellationEvent::new();
        let (sink, _rx) = EventSink::channel(cancel.clone());
        let skill = agent
            .list_skills(Some(&f.0), &cancel, &sink)
            .unwrap()
            .remove(0);
        for _ in 0..2 {
            agent
                .activate_skill(Some(&f.0), &skill, &cancel, &sink)
                .unwrap();
        }
        assert_eq!(latest_manual(&agent.trajectory).count(), 1);
        let text = prepare(&mut agent, &f.0);
        assert!(text.contains("SECRET_BODY &amp; &lt;/reminder&gt;"));
        assert!(text.contains("review &amp; check"));
        assert!(!text.contains("read_file"));
        assert!(!format!("{:?}", agent.trajectory).contains("SECRET_BODY"));
        let snapshot = f.0.join("session.json");
        fs::write(
            &snapshot,
            serde_json::to_vec(&serde_json::json!({"messages":agent.trajectory})).unwrap(),
        )
        .unwrap();
        let mut restored = Agent::new(config.clone());
        restored
            .resume_trajectory_from_path(&snapshot, &cancel)
            .unwrap();
        assert_eq!(prepare(&mut restored, &f.0), text);
        assert_eq!(restored.trajectory.len(), agent.trajectory.len());
        assert!(prepare(&mut restored, &f.0.join(".agents")).is_empty());
        assert!(prepare(&mut restored, &f.0).contains("SECRET_BODY"));
        config.skills.enabled = false;
        let mut off = Agent::new(config);
        off.resume_trajectory_from_path(&snapshot, &cancel).unwrap();
        assert!(prepare(&mut off, &f.0).is_empty());
        fs::write(
            path,
            "---\nname: review\ndescription: replacement\n---\nnew",
        )
        .unwrap();
        assert!(
            agent
                .activate_skill(Some(&f.0), &skill, &cancel, &sink)
                .is_err()
        );
        agent.list_skills(Some(&f.0), &cancel, &sink).unwrap();
        assert!(!prepare(&mut agent, &f.0).contains("SECRET_BODY"));
        agent.reset_context();
        assert_eq!(agent.trajectory.len(), 2);
    }

    #[test]
    fn catalog_and_manual_instructions_have_separate_budgets() {
        let f = Fixture::new();
        for n in 0..40 {
            f.write(".agents/skills", &format!("skill-{n}"), &"x".repeat(1000));
        }
        let mut agent = Agent::new(f.config());
        let cancel = CancellationEvent::new();
        let (sink, rx) = EventSink::channel(cancel.clone());
        let mut ctx = AgentRunContext {
            working_dir: Some(f.0.clone()),
            announce_skills: true,
            output: Some(sink.clone()),
            ..Default::default()
        };
        agent.prepare_skills(&mut ctx).unwrap();
        assert!((5..40).contains(&ctx.skill_paths.len()));
        let text = prepare(&mut agent, &f.0);
        assert!(text.len() <= CATALOG_LIMIT);
        assert!(rx.try_iter().any(|e| matches!(
            e.event,
            crate::common::events::OutputEvent::TextAppended { text, .. } if text.contains(" more")
        )));
        let all = agent.list_skills(Some(&f.0), &cancel, &sink).unwrap();
        assert_eq!(all.len(), 40);
        let huge = f.write(".agents/skills", "huge", "too big");
        let mut file = fs::read_to_string(&huge).unwrap();
        file.push_str(&"x".repeat(discovery::BODY_LIMIT));
        fs::write(&huge, file).unwrap();
        let huge = agent
            .list_skills(Some(&f.0), &cancel, &sink)
            .unwrap()
            .remove(0);
        assert!(
            agent
                .activate_skill(Some(&f.0), &huge, &cancel, &sink)
                .is_err()
        );
        assert_eq!(latest_manual(&agent.trajectory).count(), 0);
    }

    #[test]
    fn providers_receive_user_reminders_without_tool_changes() {
        let f = Fixture::new();
        f.write(".agents/skills", "review", "example");
        for provider in [Provider::OpenRouter, Provider::ChatGpt, Provider::Zai] {
            let mut config = f.config();
            config.llm_request_settings.provider = provider;
            config.llm_request_settings.chatgpt.model = Some("fixture".into());
            let mut agent = Agent::new(config);
            let request = |a: &Agent| {
                a.build_completion_request_with_tools(a.completion_messages(), true)
                    .unwrap()
            };
            let before = request(&agent);
            prepare(&mut agent, &f.0);
            let after = request(&agent);
            assert_eq!(before["tools"], after["tools"]);
            let input = after
                .get("input")
                .unwrap_or(&after["messages"])
                .as_array()
                .unwrap();
            let last = input.last().unwrap();
            assert_eq!(last["role"], "user");
            assert!(last["content"].as_str().unwrap().starts_with("<reminder>"));
            assert!(last.get("reminder").is_none());
        }
    }
}
