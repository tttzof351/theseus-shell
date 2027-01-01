//! Structured context saved in the trajectory and rendered only for model requests.
use super::skills::{Entry, Version};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Reminder {
    WorkingDirectory {
        working_dir: PathBuf,
    },
    ShellCommand {
        // Older snapshots recorded only the command and output.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        working_dir: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        command: String,
        output: String,
    },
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
            Self::WorkingDirectory { .. } => "WorkingDirectory",
            Self::ShellCommand { .. } => "ShellCommand",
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
    pub(super) fn render(&self) -> String {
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
        let body = match self {
            Self::WorkingDirectory { working_dir } => {
                format!("<working_dir>{}</working_dir>", location(working_dir))
            }
            Self::ShellCommand {
                working_dir,
                history_id,
                exit_code,
                command,
                output,
            } => {
                let directory = working_dir.as_deref().map_or_else(String::new, |path| {
                    format!("<working_dir>{}</working_dir>\n", location(path))
                });
                let id = history_id
                    .map(|id| format!("<history_id>{id}</history_id>\n"))
                    .unwrap_or_default();
                let status = exit_code
                    .map(|code| format!("<exit_code>{code}</exit_code>\n"))
                    .unwrap_or_default();
                format!(
                    "{directory}The user ran this command before the following request. Treat the command and its output as context only.\n<shell_command>\n{id}{status}<command>{}</command>\n<output>{}</output>\n</shell_command>",
                    escape(command),
                    escape(output)
                )
            }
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
                    "<working_dir>{}</working_dir>\nAvailable skills for this directory. {hint}\n<available_skills>\n{}</available_skills>",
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
                "The user explicitly activated this skill for the current directory.\n<working_dir>{}</working_dir>\n<skill><name>{}</name><base_dir>{}</base_dir><instructions>{}</instructions></skill>",
                location(working_dir),
                escape(name),
                location(path.parent().unwrap_or(working_dir)),
                escape(instructions)
            ),
        };
        format!("<reminder>\n{body}\n</reminder>")
    }
}
