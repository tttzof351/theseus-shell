//! Resumable trajectory discovery and selection.
use super::{
    Application, Interaction,
    picker::{PickerItem, PickerOutcome, PickerState, truncate_for_width},
};
use std::{io, path::Path};

#[derive(Debug, Clone)]
pub(super) struct ResumeSession {
    id: String,
    date: String,
    question: String,
}
impl Application {
    pub(super) fn open_resume(&mut self) -> io::Result<()> {
        let sessions = resume_sessions(
            &self.workspace.logs_dir(),
            self.config.logging_settings.max_trajectories,
            self.working_dir.as_deref(),
        )?;
        if sessions.is_empty() {
            self.append_text("No resumable sessions found.\n");
            self.return_to_command_editor();
            return Ok(());
        }
        let items = sessions
            .iter()
            .enumerate()
            .map(|(index, session)| PickerItem {
                id: index.to_string(),
                label: session.date.clone(),
                detail: truncate_for_width(
                    &session
                        .question
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                    96,
                ),
            })
            .collect();
        self.interaction =
            Interaction::Resume(PickerState::new("Resume session", items, true), sessions);
        Ok(())
    }

    pub(super) fn finish_resume_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(id) => {
                let index = id.parse::<usize>().ok();
                let session = match (&self.interaction, index) {
                    (Interaction::Resume(_, sessions), Some(index)) => sessions.get(index).cloned(),
                    _ => None,
                };
                if let Some(session) = session {
                    self.start_operation(crate::agent::worker::Operation::Resume(
                        session.id,
                        self.workspace.logs_dir(),
                    ))?;
                }
                self.return_to_command_editor();
                self.finish_pending_command_log();
                Ok(true)
            }
            PickerOutcome::Cancel => {
                self.append_text("Resume cancelled.\n");
                self.return_to_command_editor();
                self.finish_pending_command_log();
                Ok(true)
            }
            PickerOutcome::Changed => Ok(true),
            _ => Ok(false),
        }
    }
}
fn resume_sessions(dir: &Path, limit: usize, cwd: Option<&Path>) -> io::Result<Vec<ResumeSession>> {
    Ok(crate::logging::list(dir, limit, cwd)?
        .into_iter()
        .map(|(id, updated, question)| {
            let date = updated.get(..19).unwrap_or(&updated).replace('T', " ");
            ResumeSession { id, date, question }
        })
        .collect())
}
