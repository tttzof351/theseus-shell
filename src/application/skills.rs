use super::{
    Application, Interaction,
    picker::{PickerItem, PickerOutcome, PickerState},
};
use crate::{
    agent::{
        skills::{Entry, Skill, SkillSnapshot, availability},
        worker::Operation,
    },
    terminal_renderer::RenderLine,
};
use std::{io, sync::mpsc};

#[derive(Default)]
pub(super) struct SkillPreview {
    pub(super) pending: Option<SkillSnapshot>,
    shown: Vec<Entry>,
}

impl Application {
    pub(super) fn refresh_skill_preview(&mut self) {
        self.skill_preview.pending = self
            .working_dir
            .as_deref()
            .and_then(|dir| SkillSnapshot::discover(&self.config.skills, dir));
        let entries = self
            .skill_preview
            .pending
            .as_ref()
            .map(SkillSnapshot::entries)
            .unwrap_or_default();
        if entries == self.skill_preview.shown {
            return;
        }
        self.skill_preview.shown = entries;
        if let Some(text) = availability(&self.skill_preview.shown) {
            let mut line = RenderLine::plain(format!("◆ {text}"));
            super::ansi::style_notice(&mut line);
            self.document.append_lines(vec![line]);
        }
    }

    pub(super) fn open_skills(&mut self) -> io::Result<()> {
        if !self.config.skills.enabled {
            return Ok(());
        }
        let (reply, rx) = mpsc::channel();
        self.start_operation(
            Operation::ListSkills {
                dir: self.working_dir.clone(),
                reply,
            },
            "/skills".into(),
        )?;
        self.pending_skills = Some(rx);
        Ok(())
    }

    pub(super) fn show_skills(&mut self, skills: Vec<Skill>) {
        let items = skills
            .iter()
            .map(|s| {
                let source = if s.project { "project" } else { "global" };
                let active = if s.active { " [active]" } else { "" };
                PickerItem {
                    id: s.entry.name.clone(),
                    label: format!("{} [{source}]{active}", s.entry.name),
                    detail: s.entry.description.clone(),
                }
            })
            .collect();
        if let Interaction::Editor(editor) = &self.interaction {
            self.saved_picker_draft = Some(editor.clone());
        }
        self.interaction = Interaction::Skills(
            PickerState::new("Available skills", items, true).with_wrapped_details(),
            skills,
        );
    }

    pub(super) fn finish_skill_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(id) => {
                if let Interaction::Skills(_, skills) = &self.interaction
                    && let Some(skill) = skills.iter().find(|s| s.entry.name == id)
                {
                    self.start_operation(
                        Operation::ActivateSkill {
                            dir: self.working_dir.clone(),
                            skill: skill.clone(),
                        },
                        "/skills".into(),
                    )?;
                }
            }
            PickerOutcome::Cancel => self.finish_pending_command_log(),
            PickerOutcome::Changed => return Ok(true),
            PickerOutcome::Unchanged => return Ok(false),
        }
        self.return_to_command_editor();
        Ok(true)
    }
}
