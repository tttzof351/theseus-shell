//! Resumable trajectory discovery and selection.
use super::{
    Application, Interaction,
    picker::{PickerItem, PickerOutcome, PickerState, truncate_for_width},
};
use crate::logging::default_logs_dir;
use std::io;

#[derive(Debug, Clone)]
pub(super) struct ResumeSession {
    id: String,
    date: String,
    question: String,
}
impl Application {
    pub(super) fn open_resume(&mut self) -> io::Result<()> {
        let sessions = resume_sessions(self.config.logging_settings.max_trajectories)?;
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
                    self.start_operation(crate::agent::worker::Operation::Resume(session.id))?;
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
fn resume_sessions(limit: usize) -> io::Result<Vec<ResumeSession>> {
    Ok(crate::logging::list(&default_logs_dir()?, limit)?
        .into_iter()
        .map(|(id, started, question)| {
            let date = started.get(..19).unwrap_or(&started).replace('T', " ");
            ResumeSession { id, date, question }
        })
        .collect())
}
