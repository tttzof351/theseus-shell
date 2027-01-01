//! Local workspace picker. A switch leaves the event loop before starting
//! another agent or PTY, even when the old agent is still running.
use super::{
    Application, Interaction,
    config_ui::{active_model, provider_name},
    dispatch::format_running_jobs,
    editor::UnifiedEditor,
    picker::{PickerItem, PickerOutcome, PickerState},
};
use crate::{
    agent::AgentConfig,
    workspace::{Catalog, Removal},
};
use std::{
    fs,
    io::{self, IsTerminal},
};

pub(super) enum Step {
    Select,
    Name,
    Source(String),
    Clone(String),
    Switch(String),
    Stop(String, Vec<u32>),
    Rename,
    RenameTo(String),
    Delete,
    ConfirmDelete(Removal),
}

fn item(id: &str, label: &str, detail: &str) -> PickerItem {
    PickerItem {
        id: id.into(),
        label: label.into(),
        detail: detail.replace(char::is_control, " "),
    }
}

impl Application {
    fn workspace_menu(&mut self, step: Step) -> io::Result<()> {
        let catalog = Catalog::user()?;
        let active = catalog.active()?;
        let title = match &step {
            Step::Select => "Workspaces",
            Step::Clone(_) => "Clone an existing config (includes credentials)",
            Step::Delete => "Delete workspace",
            Step::Rename => "Rename workspace",
            _ => unreachable!(),
        };
        let mut items = vec![];
        for name in catalog.list()? {
            let current = self.workspace.name == name;
            let selected = active == name;
            if matches!(step, Step::Delete | Step::Rename)
                && (current || selected || name == crate::workspace::DEFAULT)
            {
                continue;
            }
            let ws = catalog.select(Some(&name), None, true)?;
            let path = ws.config_path();
            let info = if matches!(step, Step::Clone(_)) {
                path.strip_prefix(catalog.default_root())
                    .map(|relative| format!("~/.theseus/{}", relative.display()))
                    .unwrap_or_else(|_| path.display().to_string())
            } else {
                // Parse a snapshot in memory. Never migrate or refresh accounts from a menu.
                ws.checked_config_path()
                    .and_then(fs::read_to_string)
                    .and_then(|s| AgentConfig::from_jsonc(&s))
                    .map(|cfg| {
                        let settings = cfg.llm_request_settings;
                        format!(
                            "{} · {}",
                            provider_name(settings.provider),
                            active_model(&settings).unwrap_or("no model")
                        )
                    })
                    .unwrap_or_else(|_| "config unavailable".into())
            };
            let label = format!(
                "{name}{}{}",
                if current { " [current]" } else { "" },
                if selected { " [active]" } else { "" }
            );
            items.push(item(&name, &label, &info));
        }
        if matches!(step, Step::Select) {
            items.push(item("+", "Create workspace", ""));
            items.push(item("~", "Rename workspace", ""));
            items.push(item("-", "Delete workspace", ""));
        }
        if items.is_empty() {
            return Err(io::Error::other("No inactive workspaces available"));
        }
        let picker =
            PickerState::new(title, items, true).with_selected_id(Some(&self.workspace.name));
        self.interaction = Interaction::Workspace(picker, step);
        Ok(())
    }

    fn workspace_confirm(&mut self, title: String, action: &str, step: Step) {
        let items = vec![item("cancel", "Cancel", ""), item("yes", action, "")];
        self.interaction = Interaction::Workspace(PickerState::new(title, items, false), step);
    }

    pub(super) fn workspace_command(&mut self, input: &str) {
        let name = input["/workspace".len()..].trim();
        let result = if name.is_empty() {
            self.workspace_menu(Step::Select)
        } else {
            self.switch_workspace(name, None)
        };
        self.workspace_result(result);
    }

    fn workspace_result(&mut self, result: io::Result<()>) {
        if let Err(error) = result {
            self.append_text(&format!("Workspace: {error}\n"));
            if self.active_operation.is_none() {
                self.last_command_status = 1;
            }
        }
        if !matches!(self.interaction, Interaction::Workspace(..)) {
            self.return_to_command_editor();
            if self.active_operation.is_none() {
                self.finish_pending_command_log();
            }
        }
    }

    pub(super) fn finish_workspace_picker(&mut self, outcome: PickerOutcome) {
        if !matches!(outcome, PickerOutcome::Submit(_) | PickerOutcome::Cancel) {
            return;
        }
        let Interaction::Workspace(_, step) = std::mem::replace(
            &mut self.interaction,
            Interaction::Editor(UnifiedEditor::command(&self.history.entries)),
        ) else {
            unreachable!()
        };
        let result = match outcome {
            PickerOutcome::Submit(id) => self.workspace_choice(step, &id),
            _ => Ok(()),
        };
        self.workspace_result(result);
    }

    fn workspace_choice(&mut self, step: Step, id: &str) -> io::Result<()> {
        let catalog = Catalog::user()?;
        let cloning = matches!(&step, Step::Clone(_));
        match step {
            Step::Select => match id {
                "+" => {
                    self.interaction = Interaction::Workspace(
                        PickerState::name_field("Create workspace"),
                        Step::Name,
                    )
                }
                "~" => self.workspace_menu(Step::Rename)?,
                "-" => self.workspace_menu(Step::Delete)?,
                name => self.switch_workspace(name, None)?,
            },
            Step::Name => {
                let items = vec![
                    item("clean", "Start with a clean config", ""),
                    item("clone", "Clone an existing config", "Includes credentials"),
                ];
                self.interaction = Interaction::Workspace(
                    PickerState::new(format!("Create {id}"), items, false),
                    Step::Source(id.into()),
                );
            }
            Step::Source(name) if id == "clone" => self.workspace_menu(Step::Clone(name))?,
            Step::Source(name) | Step::Clone(name) => {
                catalog.create(&name, cloning.then_some(id))?;
                self.workspace_confirm(
                    format!("Created {name}. Switch now?"),
                    "Switch workspace",
                    Step::Switch(name),
                );
            }
            Step::Switch(name) if id == "yes" => self.switch_workspace(&name, None)?,
            Step::Stop(name, pids) if id == "yes" => self.switch_workspace(&name, Some(&pids))?,
            Step::Rename => {
                self.interaction = Interaction::Workspace(
                    PickerState::name_field("New workspace name"),
                    Step::RenameTo(id.into()),
                )
            }
            Step::RenameTo(name) => {
                catalog.rename(&name, id)?;
                self.append_text(&format!("Renamed {name} to {id}.\n"));
            }
            Step::Delete => {
                if !io::stdin().is_terminal() {
                    return Err(io::Error::other(
                        "Deletion requires confirmation in a terminal",
                    ));
                }
                let removal = catalog.prepare_removal(id)?;
                self.append_text(&format!(
                    "Delete {} including config, credentials, history and logs?\n",
                    removal.path.display()
                ));
                self.workspace_confirm(
                    format!("Delete {id}?"),
                    "Delete permanently",
                    Step::ConfirmDelete(removal),
                );
            }
            Step::ConfirmDelete(target) if id == "yes" => {
                catalog.remove(target)?;
                self.append_text("Workspace deleted.\n");
            }
            _ => {}
        }
        Ok(())
    }

    fn switch_workspace(&mut self, name: &str, confirmed: Option<&[u32]>) -> io::Result<()> {
        let catalog = Catalog::user()?;
        if name == self.workspace.name {
            catalog.activate(&self.workspace)?;
            self.append_text(&format!("Active workspace: {name}\n"));
            return Ok(());
        }
        let target = catalog.select(Some(name), None, false)?;
        std::env::current_dir()?;
        let init = target.load()?;
        if let Err(jobs) = self
            .background
            .close_for_switch(confirmed.unwrap_or_default())
        {
            self.append_text(&format_running_jobs(&jobs));
            self.workspace_confirm(
                format!("Stop background jobs and switch to {name}?"),
                "Stop and switch",
                Step::Stop(name.into(), jobs.iter().map(|j| j.pid).collect()),
            );
            return Ok(());
        }
        if let Some(active) = &self.active_operation {
            active.cancellation.cancel();
        }
        self.switch = Some(Box::new((target, init)));
        self.exit_requested = true;
        Ok(())
    }
}
