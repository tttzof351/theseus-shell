//! One decision per draft, shared by the prompt and command dispatch.
use super::{
    Application, Interaction,
    editor::{EditorMode, UnifiedEditor},
};
use crate::{
    commands::{SlashCommand, parse_slash_command},
    shell::command_routing::{CommandRoute, ShellCommands},
};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RouteHint {
    pub route: CommandRoute,
    pub manual: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Routing {
    manual: Option<CommandRoute>,
    // Classification can stat paths. Reuse the displayed decision on redraw
    // and Enter, even if an executable appears or disappears between them.
    cached: Option<(String, CommandRoute)>,
}

fn switchable(text: &str) -> bool {
    !matches!(text, "" | "exit") && parse_slash_command(text).is_none()
}

impl Routing {
    pub(super) fn reset_override(&mut self) -> bool {
        self.manual.take().is_some()
    }

    pub(super) fn forced_agent(&self) -> bool {
        self.manual == Some(CommandRoute::Agent)
    }

    fn resolve(
        &mut self,
        text: &str,
        commands: &ShellCommands,
        cwd: Option<&Path>,
    ) -> Option<RouteHint> {
        let text = text.trim();
        if !switchable(text) {
            *self = Self::default();
            return match parse_slash_command(text) {
                Some(SlashCommand::Ask) => Some(RouteHint {
                    route: CommandRoute::Agent,
                    manual: false,
                }),
                Some(SlashCommand::Shell) => Some(RouteHint {
                    route: CommandRoute::Shell,
                    manual: false,
                }),
                _ => None,
            };
        }
        if let Some(route) = self.manual {
            return Some(RouteHint {
                route,
                manual: true,
            });
        }
        let route = match &self.cached {
            Some((previous, route)) if previous == text => *route,
            _ => {
                let route = commands.classify(text, cwd);
                self.cached = Some((text.to_owned(), route));
                route
            }
        };
        Some(RouteHint {
            route,
            manual: false,
        })
    }
}

impl UnifiedEditor {
    pub(super) fn clear_reserved_route(&mut self) {
        if self.routing.manual.is_some() && !switchable(self.buffer.text().trim()) {
            self.routing.manual = None;
        }
    }

    pub(super) fn route_hint(
        &mut self,
        commands: &ShellCommands,
        cwd: Option<&Path>,
    ) -> Option<RouteHint> {
        if self.mode != EditorMode::Command {
            return None;
        }
        let multiline;
        let text = match self.recalled_multiline_editor_mode() {
            Some(EditorMode::Ask) => "/ask",
            Some(EditorMode::Shell) => "/shell",
            _ if self.buffer.lines.len() == 1 => self.buffer.current_line(),
            _ => {
                multiline = self.buffer.text();
                &multiline
            }
        };
        self.routing.resolve(text, commands, cwd)
    }

    pub(super) fn toggle_route(&mut self, commands: &ShellCommands, cwd: Option<&Path>) -> bool {
        if self.mode != EditorMode::Command || self.history_is_browsing() {
            return false;
        }
        if self.routing.reset_override() {
            return true;
        }
        let text = self.buffer.text();
        if !switchable(text.trim()) {
            return false;
        }
        let hint = self.routing.resolve(&text, commands, cwd).unwrap();
        self.routing.manual = Some(match hint.route {
            CommandRoute::Agent => CommandRoute::Shell,
            CommandRoute::Shell => CommandRoute::Agent,
        });
        true
    }
}

impl Application {
    pub(super) fn submission_hint(&mut self, mode: EditorMode, text: &str) -> Option<RouteHint> {
        if mode != EditorMode::Command {
            return None;
        }
        let mut automatic = Routing::default();
        let routing = match &mut self.interaction {
            Interaction::Editor(editor) if editor.mode == EditorMode::Command => {
                &mut editor.routing
            }
            _ => &mut automatic,
        };
        routing.resolve(text, &self.shell_commands, self.working_dir.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::editor::{ApiKeyKind, EditorOutcome};
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn reserved_input_and_private_editors_cannot_be_redirected() {
        let commands = ShellCommands::default();
        let mut editor = UnifiedEditor::command(&[]);
        for (text, route) in [
            ("", None),
            ("exit", None),
            ("/help", None),
            ("  /ask echo ok", Some(CommandRoute::Agent)),
            ("/shell что", Some(CommandRoute::Shell)),
        ] {
            editor.buffer.replace_with(text);
            assert!(!editor.toggle_route(&commands, None));
            assert_eq!(editor.route_hint(&commands, None).map(|h| h.route), route);
        }
        for mut editor in [
            UnifiedEditor::ask(None, &[]),
            UnifiedEditor::shell(None, &[]),
            UnifiedEditor::api_key(ApiKeyKind::Tavily),
        ] {
            editor.buffer.replace_with("private text");
            assert!(!editor.toggle_route(&commands, None));
            assert!(editor.route_hint(&commands, None).is_none());
            assert!(editor.routing.cached.is_none());
        }
    }

    #[test]
    fn override_preserves_cursor_and_ignores_shell_quotes_until_reset() {
        let commands = ShellCommands::default();
        let mut editor = UnifiedEditor::command(&[]);
        editor.buffer.replace_with("echo 'unfinished");
        editor.buffer.move_left();
        let original = editor.buffer.clone();
        assert!(editor.toggle_route(&commands, None));
        assert_eq!(editor.buffer, original);
        assert!(matches!(editor.handle_enter(), EditorOutcome::Submit(_)));
        editor.handle_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(!editor.routing.forced_agent());
        assert_eq!(editor.handle_enter(), EditorOutcome::Changed);
    }

    #[test]
    fn clearing_the_draft_resets_the_override_before_the_next_frame() {
        let commands = ShellCommands::default();
        let mut editor = UnifiedEditor::command(&[]);
        editor.buffer.replace_with("ls");
        assert!(editor.toggle_route(&commands, None));
        editor.handle_event(Event::Key(KeyEvent::new(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
        )));
        editor.handle_event(Event::Paste("pwd".into()));
        assert_eq!(
            editor.route_hint(&commands, None).unwrap(),
            RouteHint {
                route: CommandRoute::Shell,
                manual: false
            }
        );
    }
}
