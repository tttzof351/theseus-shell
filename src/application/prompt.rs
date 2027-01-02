//! Prompt snapshots shared by the editor, submitted commands and agent previews.
use super::{
    Application,
    ansi::{char_len, terminal_styled_text},
    editor::EditorMode,
    lookup,
    routing::RouteHint,
};
use crate::agent::config::PromptSettings;
use crate::{
    input,
    shell::command_routing::CommandRoute,
    terminal_renderer::{CellStyle, CellStyles, RenderLine, TerminalColor},
};
use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Prompt {
    pub(super) ui: crate::agent::config::themes::UiColors,
    workspace: Option<String>,
    text: String,
    show_route: bool,
    text_routes: bool,
    styles: CellStyles,
    pub(super) last_command: Option<(Option<i32>, Duration)>,
    git: Option<(PathBuf, GitStatus)>,
    pending: Option<oneshot::Receiver<Option<GitStatus>>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct GitStatus {
    branch: Option<String>,
    dirty: bool,
}

impl Prompt {
    pub(super) fn new(cwd: Option<&Path>) -> Self {
        let mut prompt = Self {
            text_routes: !super::colors_enabled(),
            ..Self::default()
        };
        prompt.rebuild(cwd, PromptSettings::default());
        prompt
    }

    pub(super) fn line(&self, mode: EditorMode, index: usize, text: &str) -> RenderLine {
        match mode {
            EditorMode::Command if index == 0 => RenderLine {
                prefix: self.text.clone(),
                prefix_styles: self.styles.clone(),
                ..RenderLine::plain(text)
            },
            EditorMode::Command => {
                RenderLine::new(input::DEFAULT_COMMAND_CONTINUATION_PROMPT, text)
            }
            EditorMode::Ask | EditorMode::Shell => {
                RenderLine::new(input::DEFAULT_MULTILINE_PREFIX, text)
            }
            EditorMode::CustomUrl => RenderLine::new(super::config_ui::CUSTOM_URL_PROMPT, text),
            EditorMode::LiteLlmUrl => RenderLine::new(super::config_ui::LITELLM_URL_PROMPT, text),
            EditorMode::ApiKey(kind) => RenderLine::new(
                if index == 0 { kind.prompt() } else { "" },
                "*".repeat(char_len(text)),
            ),
        }
    }

    pub(super) fn show_route(&self, line: &mut RenderLine, hint: RouteHint) {
        if !self.show_route && !hint.manual {
            return;
        }
        let (label, color) = match hint.route {
            CommandRoute::Shell => (" [shell]", TerminalColor::Green),
            CommandRoute::Agent => (" [agent]", TerminalColor::Cyan),
        };
        let style = CellStyle {
            foreground: (!self.text_routes).then_some(self.ui.color(color)),
            ui_foreground: (!self.text_routes).then_some(color),
            bold: !self.text_routes,
            ..Default::default()
        };
        let marker = line.prefix_styles.len() - 2;
        if self.text_routes || hint.manual {
            line.prefix.insert_str(line.prefix.len() - 2, label);
            line.prefix_styles = line.prefix_styles.slice(0..marker);
            line.prefix_styles.append(label.len() + 1, style);
            line.prefix_styles.append(1, CellStyle::default());
        } else {
            line.prefix_styles.set_range(marker..marker + 1, style);
        }
    }

    pub(super) fn ansi(&self) -> String {
        terminal_styled_text(&self.text, &self.styles)
    }

    fn segment(&mut self, text: &str, foreground: Option<TerminalColor>) {
        self.text.push_str(text);
        self.styles.append(
            char_len(text),
            CellStyle {
                foreground: foreground.map(|c| self.ui.color(c)),
                ui_foreground: foreground,
                bold: foreground.is_some(),
                ..CellStyle::default()
            },
        );
    }

    pub(super) fn set_workspace(
        &mut self,
        name: &str,
        cwd: Option<&Path>,
        settings: PromptSettings,
    ) {
        self.workspace = (name != crate::workspace::DEFAULT).then(|| format!("[{name}] "));
        self.rebuild(cwd, settings);
    }

    fn rebuild(&mut self, working_dir: Option<&Path>, settings: PromptSettings) {
        use TerminalColor::*;
        self.show_route = settings.show_route;
        self.text.clear();
        self.styles = CellStyles::default();
        let user = env::var("USER")
            .or_else(|_| env::var("USERNAME"))
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "user".to_string());
        let directory = working_dir
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("theseus");
        self.segment(&user, Some(Cyan));
        self.segment(" ", None);
        if settings.show_workspace
            && let Some(label) = self.workspace.clone()
        {
            self.segment(&label, Some(Green));
        }
        self.segment(directory, Some(Magenta));
        if let Some((dir, git)) = &self.git
            && Some(dir.as_path()) == working_dir
        {
            let branch = git
                .branch
                .as_deref()
                .filter(|_| settings.git_branch)
                .unwrap_or("");
            let dirty = settings.git_dirty && git.dirty;
            if dirty || !branch.is_empty() {
                let star = if dirty { "*" } else { "" };
                let git = format!("git:({branch}{star})");
                self.segment(" ", None);
                self.segment(&git, Some(if dirty { Yellow } else { Green }));
            }
        }
        if let Some((code, elapsed)) = self.last_command {
            if settings.exit_code
                && let Some(code) = code
                && code != 0
            {
                self.segment(" ", None);
                self.segment(&format!("[✗ {code}]"), Some(Red));
            }
            if settings.duration && elapsed >= Duration::from_millis(settings.duration_threshold_ms)
            {
                let duration = if elapsed.as_secs() == 0 {
                    format!("[{}ms]", elapsed.as_millis())
                } else {
                    format!("[{}s]", elapsed.as_secs())
                };
                self.segment(" ", None);
                self.segment(&duration, Some(Yellow));
            }
        }
        self.segment("> ", None);
    }

    pub(super) fn poll(&mut self, cwd: Option<&Path>, settings: PromptSettings) -> bool {
        let Some(rx) = &mut self.pending else {
            return false;
        };
        let status = match rx.try_recv() {
            Ok(status) => status,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => None,
        };
        self.pending = None;
        let git = cwd.map(Path::to_owned).zip(status);
        if git == self.git {
            return false;
        }
        self.git = git;
        self.rebuild(cwd, settings);
        true
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    fn refresh(&mut self, cwd: Option<&Path>, settings: PromptSettings) {
        // Dropping the receiver cancels the previous process, even on A → B → A.
        self.pending = None;
        let Some(dir) = cwd.filter(|_| settings.git_branch || settings.git_dirty) else {
            self.git = None;
            self.rebuild(cwd, settings);
            return;
        };
        self.git = self.git.take().filter(|(path, _)| path == dir);
        self.rebuild(cwd, settings);
        let path = dir.to_owned();
        let (mut tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        let _ = std::thread::Builder::new()
            .name("prompt-git".into())
            .spawn(move || {
                let status = git_status(&path, settings, &mut tx);
                let _ = tx.send(status);
            });
    }
}

fn git_status(
    cwd: &Path,
    settings: PromptSettings,
    reply: &mut oneshot::Sender<Option<GitStatus>>,
) -> Option<GitStatus> {
    let exe = lookup::executable("git")?;
    let mut args = vec![
        "--no-pager",
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
    ];
    if settings.git_dirty {
        args.extend([
            "status",
            "--porcelain=v2",
            "--untracked-files=normal",
            "--no-ahead-behind",
        ]);
        if settings.git_branch {
            args.push("--branch");
        }
    } else {
        // Reading HEAD alone avoids a working tree scan on large repositories.
        args.extend(["branch", "--show-current"]);
    }
    let args = args.into_iter().map(String::from).collect::<Vec<_>>();
    let output = lookup::run(&exe, &args, cwd, Duration::from_millis(1000), reply)?;
    Some(parse_git(&output, settings))
}

fn parse_git(output: &str, settings: PromptSettings) -> GitStatus {
    let mut status = GitStatus::default();
    if !settings.git_dirty {
        let name = output.trim();
        status.branch = Some(if name.is_empty() { "HEAD" } else { name }.to_owned());
    } else {
        for line in output.lines() {
            if let Some(name) = line.strip_prefix("# branch.head ") {
                status.branch = Some(if name == "(detached)" { "HEAD" } else { name }.to_owned());
            } else if !line.starts_with("# ") && !line.is_empty() {
                status.dirty = true;
                break;
            }
        }
    }
    status.branch = status
        .branch
        .filter(|name| !name.chars().any(char::is_control));
    status
}

impl Application {
    pub(super) fn refresh_prompt(&mut self) {
        self.prompt.ui = self.config.shell_settings.appearance.ui;
        self.prompt.refresh(
            self.working_dir.as_deref(),
            self.config.shell_settings.prompt,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_independent_and_command_time_uses_the_configured_threshold() {
        let dir = Path::new("/tmp/repo");
        let cwd = Some(dir);
        let mut prompt = Prompt::new(cwd);
        let base = prompt.text.clone();
        let mut settings = PromptSettings::default();
        prompt.last_command = Some((Some(101), Duration::from_secs(12)));
        prompt.refresh(cwd, settings);
        assert_eq!(prompt.text, base);
        assert!(!prompt.pending());
        settings.git_dirty = true;
        prompt.git = Some((
            dir.into(),
            GitStatus {
                branch: Some("master".into()),
                dirty: true,
            },
        ));
        prompt.rebuild(cwd, settings);
        assert!(prompt.text.ends_with(" repo git:(*)> "));
        settings.git_branch = true;
        settings.duration = true;
        settings.exit_code = true;
        prompt.rebuild(cwd, settings);
        assert!(prompt.text.ends_with(" repo git:(master*) [✗ 101] [12s]> "));
        assert_eq!(prompt.styles.len(), char_len(&prompt.text));
        settings.git_dirty = false;
        prompt.last_command = Some((Some(0), Duration::from_millis(2999)));
        prompt.rebuild(cwd, settings);
        assert!(prompt.text.ends_with(" repo git:(master)> "));
        settings.duration_threshold_ms = 500;
        prompt.last_command = Some((Some(0), Duration::from_millis(500)));
        prompt.rebuild(cwd, settings);
        assert!(prompt.text.ends_with(" repo git:(master) [500ms]> "));
    }

    #[test]
    fn branch_and_porcelain_output_handle_unborn_detached_and_dirty_repositories() {
        let mut settings = PromptSettings {
            git_branch: true,
            ..Default::default()
        };
        assert_eq!(
            parse_git("ветка/猫\n", settings).branch.as_deref(),
            Some("ветка/猫")
        );
        assert_eq!(parse_git("", settings).branch.as_deref(), Some("HEAD"));
        settings.git_dirty = true;
        let clean = parse_git("# branch.oid (initial)\n# branch.head main\n", settings);
        assert_eq!(clean.branch.as_deref(), Some("main"));
        assert!(!clean.dirty);
        let detached = parse_git("# branch.head (detached)\n? new file\n", settings);
        assert_eq!(detached.branch.as_deref(), Some("HEAD"));
        assert!(detached.dirty);
        assert!(parse_git("1 M. N... tracked\n", settings).dirty);
    }

    #[test]
    fn changing_directory_discards_cached_and_in_flight_git_status() {
        let old = Path::new("/old");
        let mut prompt = Prompt::new(Some(old));
        let settings = PromptSettings {
            git_branch: true,
            ..Default::default()
        };
        let status = parse_git("main", settings);
        prompt.git = Some((old.into(), status));
        let (tx, rx) = oneshot::channel();
        prompt.pending = Some(rx);
        prompt.refresh(Some(Path::new("/new")), settings);
        assert!(tx.is_closed());
        assert!(prompt.text.ends_with(" new> "));
        assert!(prompt.git.is_none());
        prompt.refresh(Some(old), PromptSettings::default());
        assert!(!prompt.pending());
        assert!(prompt.text.ends_with(" old> "));
    }
}
