//! CLI dispatch and non-interactive application entry points.
mod sessions;
mod workspaces;
use super::{
    Application, Interaction,
    ansi::{ansi_render_lines, terminal_styled_text},
    editor::{EditorMode, EditorSubmission},
    event_loop::run_interactive_application,
    interaction::interaction_needs_input,
    operations::{log_output_disconnect, log_rejected_backend_event},
    output_document,
    picker::PickerOutcome,
    plain,
};
use crate::workspace::Workspace;
use crate::{
    agent::{AgentConfig, AgentRunContext, ConfigInit},
    commands,
    common::{self, tmp_files::cleanup_expired_tmp_files_async},
    input,
    logging::AppLogger,
    terminal_renderer::RenderLine,
};
use sessions::SessionCommand;
use std::{
    env,
    io::{self, BufRead, IsTerminal, Write},
    path::PathBuf,
};

pub fn run() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let result = parse_cli(&args)
        .map_err(io::Error::other)
        .and_then(|command| run_cli(command, None));
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("theseus: {error}");
            std::process::exit(2);
        }
    }
}

fn run_cli(command: Cli, name: Option<&str>) -> io::Result<i32> {
    use crate::workspace::Catalog;
    match command {
        Cli::Version => println!("theseus {}", commands::VERSION),
        Cli::Help => print_cli_help(),
        Cli::Workspace(name, command) => return run_cli(*command, Some(&name)),
        Cli::Manage(command) => command.run(&Catalog::user()?)?,
        Cli::Sessions(command) => {
            let ws = Catalog::user()?.select(name, None, true)?;
            command.run(&ws.logs_dir(), io::stdout().lock())?;
        }
        Cli::Shell(args, path) => {
            let (ws, init) = session_config(name, path)?;
            return run_application(args, ws, init);
        }
        Cli::Headless(prompt, path) => {
            let (ws, init) = session_config(name, path)?;
            return run_headless(&prompt, ws, init);
        }
    }
    Ok(0)
}

fn session_config(
    name: Option<&str>,
    path: Option<PathBuf>,
) -> io::Result<(Workspace, ConfigInit)> {
    let custom = path.map(config_path).transpose()?;
    let ws = crate::workspace::Catalog::user()?.select(name, custom.as_deref(), false)?;
    let init = match custom {
        Some(path) => AgentConfig::load_existing(&path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("Cannot load config {}: {e}", path.display()),
            )
        })?,
        None => ws.load()?,
    };
    Ok((ws, init))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cli {
    Workspace(String, Box<Cli>),
    Manage(workspaces::Management),
    Sessions(SessionCommand),
    Shell(Vec<String>, Option<PathBuf>),
    Headless(String, Option<PathBuf>),
    Version,
    Help,
}

fn parse_cli(args: &[String]) -> Result<Cli, String> {
    let mut name = None;
    let command = parse_options(args, &mut name)?;
    Ok(match name {
        Some(name) => Cli::Workspace(name, Box::new(command)),
        None => command,
    })
}

fn parse_options(mut args: &[String], name: &mut Option<String>) -> Result<Cli, String> {
    let mut config = None;
    let mut prompt = None;
    while let Some((arg, rest)) = args.split_first() {
        match arg.as_str() {
            "-w" | "--workspace" => {
                let (value, tail) = rest.split_first().ok_or("Expected a workspace name")?;
                if value.starts_with('-')
                    || value.is_empty()
                    || name.replace(value.clone()).is_some()
                {
                    return Err("Expected one workspace name".into());
                }
                args = tail;
            }
            option if option.starts_with("--workspace=") => {
                let value = &option["--workspace=".len()..];
                if value.is_empty() || name.replace(value.into()).is_some() {
                    return Err("Expected one workspace name".into());
                }
                args = rest;
            }
            "--list-workspaces" | "--rename-workspace" | "--delete-workspace"
            | "--create-workspace" | "--clone" => {
                if name.is_some() || config.is_some() || prompt.is_some() {
                    return Err("Workspace management commands must be used alone".into());
                }
                return workspaces::Management::parse(arg, rest).map(Cli::Manage);
            }
            option if option == "--config" || option.starts_with("--config=") => {
                if config.is_some() {
                    return Err("`--config` may only be specified once".into());
                }
                let (path, tail) = match option.strip_prefix("--config=") {
                    Some(value) => (value, rest),
                    None => {
                        let Some((value, tail)) = rest.split_first() else {
                            return Err("`--config` requires a file path".into());
                        };
                        (value.as_str(), tail)
                    }
                };
                if path.is_empty() || (option == "--config" && path.starts_with('-')) {
                    return Err("`--config` requires a file path".into());
                }
                config = Some(PathBuf::from(path));
                args = tail;
            }
            _ if prompt.is_some() => return Err("unexpected argument after the prompt".into()),
            "--list-sessions" | "--export-logs" | "--export-trajectory" | "--export-session" => {
                if config.is_some() {
                    return Err(format!("`{arg}` cannot be combined with --config"));
                }
                return SessionCommand::parse(arg, rest).map(Cli::Sessions);
            }
            "-v" | "--version" => return Ok(Cli::Version),
            "-h" | "--help" => return Ok(Cli::Help),
            "-p" | "--p" | "--prompt" => {
                let Some((text, tail)) = rest.split_first() else {
                    return Err(format!("`{arg}` requires a prompt argument"));
                };
                prompt = Some(text.clone());
                args = tail;
            }
            // Options after a shell command belong to that command.
            "--" => return Ok(Cli::Shell(rest.to_vec(), config)),
            _ => return Ok(Cli::Shell(args.to_vec(), config)),
        }
    }
    Ok(match prompt {
        Some(prompt) => Cli::Headless(prompt, config),
        None => Cli::Shell(Vec::new(), config),
    })
}

fn config_path(path: PathBuf) -> io::Result<PathBuf> {
    let path = match path.strip_prefix("~") {
        Ok(rest) => super::home_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?
            .join(rest),
        Err(_) => path,
    };
    std::path::absolute(path)
}

fn print_cli_help() {
    let color = io::stdout().is_terminal() && super::colors_enabled();
    let (heading, flag, arg, reset) = if color {
        ("\x1b[1;32m", "\x1b[1;36m", "\x1b[36m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };

    println!(
        "Theseus shell wrapper (v{})

{heading}Usage{reset}
  {flag}theseus{arg} [--config PATH]{reset}           Start an interactive shell
  {flag}theseus{arg} [--config PATH] COMMAND{reset}   Run a shell command
  {flag}theseus{arg} [--config PATH] {flag}-p{arg} TEXT{reset}   Ask the agent once and exit

{heading}Options{reset}
  {flag}--config{arg} PATH{reset}                     Use an existing JSON or JSONC file
  {flag}-p, --p, --prompt{arg} TEXT{reset}            Run the agent non-interactively
  {flag}-h, --help{reset}                        Show this help
  {flag}-v, --version{reset}                     Show the version

{heading}Workspaces{reset}
  {flag}-w, --workspace{arg} NAME{reset}             Override the workspace for this run
  {flag}--list-workspaces{reset}                 List workspaces and show the active one
  {flag}--create-workspace{arg} NAME{reset}           Start clean or add {flag}--clone{arg} SOURCE{reset}
  {flag}--rename-workspace{arg} OLD NEW{reset}        Rename an inactive, unused workspace
  {flag}--delete-workspace{arg} NAME{reset}           Confirm deletion of an unused workspace

  Use {flag}/workspace NAME{reset} in the shell to switch and select future launches.

{heading}List sessions{reset}
  {flag}--list-sessions{reset}                   List sessions, newest first
  {flag}--with-trajectory{reset}                 Only include sessions with saved messages
  {flag}--limit{arg} N{reset}                         Show up to N matching sessions
  {flag}--json{reset}                            Print JSON with full session IDs

{heading}Export JSON to stdout{reset}
  {flag}--export-trajectory{arg} ID{reset}            Saved messages only
  {flag}--export-logs{arg} ID{reset}                  Diagnostic events only
  {flag}--export-session{arg} ID{reset}               Messages and events for one session
  {flag}--export-logs{reset}                     Messages and events for all sessions

  {arg}ID{reset} can be a full UUID, a unique prefix from the list, or {flag}latest{reset}.
  {flag}latest{reset} selects the session with the most recently updated trajectory.

{heading}Examples{reset}
  {flag}theseus --create-workspace{reset} work {flag}--clone{reset} default
  {flag}theseus -w{reset} work {flag}--list-sessions{reset}
  {flag}theseus --config{reset} ./ci.jsonc {flag}-p{reset} 'Review the staged changes'
  {flag}theseus --list-sessions --with-trajectory --limit{reset} 10
  {flag}theseus --list-sessions --json{reset}

  {flag}theseus --export-trajectory{reset} latest > trajectory.json
  {flag}theseus --export-logs{reset} a8f31c02 > events.json
  {flag}theseus --export-session{reset} a8f31c02 > session.json
  {flag}theseus --export-logs{reset} > sessions.json

{heading}Files{reset}
  Default config                    {arg}~/.theseus/config.jsonc{reset}
  Default session database          {arg}~/.theseus/logs/logs.sqlite3{reset}",
        commands::VERSION
    );
}

fn run_application(args: Vec<String>, workspace: Workspace, init: ConfigInit) -> io::Result<i32> {
    common::cancellation::install_sigint_handler();
    let mut app = Application::new(workspace, init)?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    loop {
        let code = if !args.is_empty() {
            run_command(&mut app, &args)?
        } else if interactive {
            run_interactive_application(&mut app, false)?
        } else {
            run_plain_application(&mut app)?
        };
        let Some(next) = app.switch.take() else {
            return Ok(code);
        };
        let previous = app.workspace.clone();
        let path = app.config_path.clone();
        let terminal = app.terminal.take();
        drop(app);
        app = match open_target(*next) {
            Ok(_) if !args.is_empty() => return Ok(0),
            Err(error) if !args.is_empty() => return Err(error),
            Ok(app) => app,
            Err(error) => {
                let mut fallback = Application::new(previous, AgentConfig::load_existing(&path)?)?;
                fallback.append_text(&format!(
                    "Workspace switch failed: {error}. Reopened {} with a fresh session.\n",
                    fallback.workspace.name
                ));
                fallback
            }
        };
        if let Some(controller) = terminal {
            controller.clear()?;
            app.terminal = Some(controller);
        }
    }
}

fn run_command(app: &mut Application, args: &[String]) -> io::Result<i32> {
    let command = args.join(" ");
    print_plain_transcript(&ansi_render_lines(&app.render_info()), false)?;
    app.clear_output();
    app.execute_command(&command)?;
    if app.active_operation.is_some() && io::stdin().is_terminal() && io::stdout().is_terminal() {
        return run_interactive_application(app, true);
    }
    app.wait_for_operation()?;
    if interaction_needs_input(&app.interaction) {
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            let mut transcript = ansi_render_lines(&app.render_info());
            app.refresh_document(80)?;
            transcript.append(&mut app.transcript);
            app.document = output_document::OutputDocument::default();
            app.document.append_lines(transcript);
            let exit_after_selection = !matches!(app.interaction, Interaction::History(..));
            return run_interactive_application(app, exit_after_selection);
        }
        print_plain_transcript(&app.transcript, true)?;
        io::stdout().flush()?;
        app.clear_output();
        let stdin = io::stdin();
        let mut input = stdin.lock();
        finish_plain_interactions(app, &mut input)?;
    }
    if !app.last_output_streamed {
        print_plain_transcript(&app.transcript, true)?;
    }
    Ok(app.last_command_status)
}

fn open_target(target: (Workspace, ConfigInit)) -> io::Result<Application> {
    let mut app = Application::new(target.0, target.1)?;
    app.ensure_shell_session()?;
    crate::workspace::Catalog::user()?.activate(&app.workspace)?;
    Ok(app)
}

fn run_plain_application(app: &mut Application) -> io::Result<i32> {
    app.wait_for_operation()?;
    print_plain_transcript(&app.transcript, false)?;
    io::stdout().flush()?;
    app.clear_output();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    while !app.exit_requested {
        if interaction_needs_input(&app.interaction) {
            finish_plain_interactions(app, &mut input)?;
            flush_plain_application_transcript(app)?;
            continue;
        }
        let Some(line) = read_plain_line(&mut input)? else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        app.execute_command(&line)?;
        app.wait_for_operation()?;
        flush_plain_application_transcript(app)?;
        if app.exit_requested {
            break;
        }
    }
    Ok(app.last_command_status)
}

fn flush_plain_application_transcript(app: &mut Application) -> io::Result<()> {
    app.wait_for_operation()?;
    print_plain_transcript(&app.transcript, false)?;
    io::stdout().flush()?;
    app.clear_output();
    Ok(())
}

fn finish_plain_interactions(app: &mut Application, input: &mut impl BufRead) -> io::Result<()> {
    while interaction_needs_input(&app.interaction) {
        match &app.interaction {
            Interaction::ChatGptLogin(_) => unreachable!("remote login requires a terminal"),
            Interaction::Themes(_) => {
                app.append_text("Themes require an interactive terminal.\n");
                app.return_to_command_editor();
                app.finish_pending_command_log();
            }
            Interaction::Workspace(picker, _) => {
                println!("{}", picker.title);
                for (index, item) in picker.items.iter().enumerate() {
                    println!("{}. {} — {}", index + 1, item.label, item.detail);
                }
                let answer = read_plain_line(input)?.unwrap_or_default();
                let id = if picker.items.is_empty() {
                    picker.custom_id(&answer)
                } else {
                    picker
                        .items
                        .iter()
                        .find(|i| i.id == answer.trim())
                        .or_else(|| {
                            picker
                                .items
                                .get(answer.trim().parse::<usize>().ok()?.checked_sub(1)?)
                        })
                        .map(|i| i.id.clone())
                };
                app.finish_workspace_picker(
                    id.map_or(PickerOutcome::Cancel, PickerOutcome::Submit),
                );
            }
            Interaction::History(..) => {
                app.append_text("History search requires an interactive terminal.\n");
                app.close_history_search(None)?;
            }
            Interaction::Config(picker, _) | Interaction::ImageInput(picker, ..) => {
                let images = matches!(app.interaction, Interaction::ImageInput(..));
                println!("{}", picker.title);
                for item in &picker.items {
                    if item.detail.is_empty() {
                        println!("{}", item.label);
                    } else {
                        println!("{} — {}", item.label, item.detail);
                    }
                }
                if images {
                    println!("Enter to accept the default [{}]", picker.selected + 1);
                }
                let selected = read_plain_line(input)?
                    .and_then(|value| {
                        if images && value.trim().is_empty() {
                            picker.selected_item()
                        } else {
                            picker
                                .items
                                .get(value.trim().parse::<usize>().ok()?.checked_sub(1)?)
                        }
                    })
                    .map(|item| item.id.clone());
                let outcome = selected.map_or(PickerOutcome::Cancel, PickerOutcome::Submit);
                if images {
                    app.finish_image_input(outcome)?;
                } else {
                    app.finish_config_picker(outcome)?;
                }
            }
            Interaction::Models(picker, source, _) => {
                println!("{}", picker.title);
                use super::model_catalog::ModelCatalogSource;
                match source {
                    ModelCatalogSource::Custom(_) => println!("Model ID:"),
                    ModelCatalogSource::ChatGpt(_) => (),
                    _ => println!("Search or enter model ID:"),
                }
                for item in &picker.items {
                    if item.detail.is_empty() {
                        println!("{}", item.label);
                    } else {
                        println!("{} — {}", item.label, item.detail);
                    }
                }
                let Some(query) = read_plain_line(input)? else {
                    app.finish_model_picker(PickerOutcome::Cancel)?;
                    continue;
                };
                let selected = picker
                    .items
                    .iter()
                    .find(|item| item.id == query.trim())
                    .or_else(|| {
                        if query.trim().is_empty() {
                            return picker.selected_item();
                        }
                        if matches!(source, ModelCatalogSource::Custom(_)) {
                            return None;
                        }
                        let terms = query
                            .split_whitespace()
                            .map(str::to_ascii_lowercase)
                            .collect::<Vec<_>>();
                        picker.items.iter().find(|item| {
                            let haystack =
                                format!("{} {}", item.id, item.label).to_ascii_lowercase();
                            terms.iter().all(|term| haystack.contains(term))
                        })
                    })
                    .map(|item| item.id.clone())
                    .or_else(|| picker.custom_id(&query));
                app.finish_model_picker(
                    selected.map_or(PickerOutcome::Cancel, PickerOutcome::Submit),
                )?;
            }
            Interaction::Skills(picker, _) => {
                println!("{}", picker.title);
                for (index, item) in picker.items.iter().enumerate() {
                    println!("{}. {} — {}", index + 1, item.label, item.detail);
                }
                let selected = read_plain_line(input)?
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| picker.items.get(i))
                    .map(|item| item.id.clone());
                app.finish_skill_picker(
                    selected.map_or(PickerOutcome::Cancel, PickerOutcome::Submit),
                )?;
            }
            Interaction::Resume(picker, _) => {
                println!("{}", picker.title);
                for (index, item) in picker.items.iter().enumerate() {
                    println!("{}. {} — {}", index + 1, item.label, item.detail);
                }
                let selected = read_plain_line(input)?
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .and_then(|index| picker.items.get(index.saturating_sub(1)))
                    .or_else(|| picker.items.first())
                    .map(|item| item.id.clone());
                app.finish_resume_picker(
                    selected.map_or(PickerOutcome::Cancel, PickerOutcome::Submit),
                )?;
            }
            Interaction::Editor(editor) => match editor.mode {
                mode @ (EditorMode::ApiKey(_) | EditorMode::LiteLlmUrl | EditorMode::CustomUrl) => {
                    if mode == EditorMode::ApiKey(super::editor::ApiKeyKind::Tavily) {
                        println!("{}", super::config_ui::WEB_SEARCH_HELP);
                    }
                    print!(
                        "{}",
                        match mode {
                            EditorMode::ApiKey(kind) => kind.prompt(),
                            EditorMode::CustomUrl => super::config_ui::CUSTOM_URL_PROMPT,
                            _ => super::config_ui::LITELLM_URL_PROMPT,
                        }
                    );
                    io::stdout().flush()?;
                    if let Some(text) = read_plain_line(input)? {
                        app.execute_submission(EditorSubmission { kind: mode, text })?;
                    } else {
                        app.append_text("Config cancelled.\n");
                        app.return_to_command_editor();
                        app.finish_pending_command_log();
                    }
                }
                EditorMode::Ask | EditorMode::Shell => {
                    let mut lines = Vec::new();
                    while let Some(line) = read_plain_line(input)? {
                        if line.trim() == input::MULTILINE_SUBMIT_COMMAND {
                            break;
                        }
                        lines.push(line);
                    }
                    app.execute_submission(EditorSubmission {
                        kind: editor.mode,
                        text: lines.join("\n"),
                    })?;
                }
                EditorMode::Command => break,
            },
        }
        app.wait_for_operation()?;
    }
    Ok(())
}

fn read_plain_line(input: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim_end_matches(['\r', '\n']).to_string()))
}

fn print_plain_transcript(lines: &[RenderLine], only_unprefixed: bool) -> io::Result<()> {
    let mut stdout = io::stdout();
    let terminal = stdout.is_terminal();
    for line in lines {
        if !only_unprefixed || line.prefix.is_empty() {
            let prefix = if only_unprefixed {
                String::new()
            } else if terminal {
                terminal_styled_text(&line.prefix, &line.prefix_styles)
            } else {
                line.prefix.clone()
            };
            let text = if terminal {
                terminal_styled_text(&line.text, &line.styles)
            } else {
                line.text.clone()
            };
            writeln!(stdout, "{prefix}{text}")?;
        }
    }
    stdout.flush()
}

fn run_headless(prompt: &str, workspace: Workspace, init: ConfigInit) -> io::Result<i32> {
    common::cancellation::install_sigint_handler();
    cleanup_expired_tmp_files_async(
        workspace.clone(),
        init.config.agent_settings.tmp_files_ttl_min,
    );
    let logger = AppLogger::start_in(&workspace.logs_dir(), init.config.logging_settings)?;
    let working_dir = env::current_dir().ok();
    let shell_history = if init.config.shell_history_enabled() {
        working_dir.as_deref().and_then(|cwd| {
            super::history::headless_shell_history(
                &workspace.persist_dir(),
                cwd,
                init.config.shell_settings.save_command_output,
                init.config.history_settings,
            )
        })
    } else {
        None
    };
    let env_vars = init
        .config
        .workspace_settings
        .env
        .clone()
        .into_iter()
        .collect();
    let worker = crate::agent::worker::AgentWorker::new(
        workspace.runtime(init.config),
        init.path,
        logger.clone(),
    )?;
    // Declared after worker: consumer drops (and cancels) before the worker joins.
    let mut active = worker.start(crate::agent::worker::Operation::Run {
        prompt: prompt.into(),
        context: Box::new(AgentRunContext {
            announce_skills: true,
            env_vars,
            tmp_dir: Some(workspace.tmp_dir()),
            working_dir,
            shell_history,
            logger: Some(logger.clone()),
            ..AgentRunContext::default()
        }),
    })?;
    let mut plain = plain::PlainFrontend::default();
    while !active.finished {
        active.cancellation.cancel_if_interrupted();
        match active
            .events
            .recv_timeout(std::time::Duration::from_millis(10))
        {
            Ok(event) => {
                let terminal = matches!(event.event, common::events::OutputEvent::Finished { .. });
                let operation = event.operation;
                let sequence = event.sequence;
                let (kind, block) = event.event.identity();
                let rejected = plain.rejected_events;
                if operation == active.id {
                    plain.apply(event, &mut io::stdout(), &mut io::stderr())?;
                }
                if operation == active.id && rejected == plain.rejected_events {
                    active.finished |= terminal;
                } else {
                    log_rejected_backend_event(
                        &logger, active.id, operation, sequence, kind, block,
                    );
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if active.output_disconnected().is_some() {
                    log_output_disconnect(&logger, active.id);
                    plain.finish(&mut io::stdout(), &mut io::stderr())?;
                }
            }
        }
    }
    let completion = active
        .completion
        .recv()
        .map_err(|_| io::Error::other("agent worker stopped"))?;
    let completion = active.checked_completion(completion);
    let cancelled = completion.outcome == common::events::Outcome::Cancelled;
    match completion.result {
        Ok(text) => {
            if cancelled {
                plain::write_diagnostic(&mut io::stderr(), text.trim_end())?;
            }
            Ok(if cancelled { 130 } else { 0 })
        }
        Err(error) => {
            plain::write_diagnostic(
                &mut io::stderr(),
                &format!("theseus: agent run failed: {error}"),
            )?;
            Ok(if cancelled { 130 } else { 1 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_flags_after_a_command_or_separator_are_shell_arguments() {
        let command = ["printf", "--export-session", "latest"].map(String::from);
        assert_eq!(parse_cli(&command), Ok(Cli::Shell(command.to_vec(), None)));
        let escaped = ["--", "--list-sessions", "--json"].map(String::from);
        assert_eq!(
            parse_cli(&escaped),
            Ok(Cli::Shell(escaped[1..].to_vec(), None))
        );
    }

    #[test]
    fn config_can_precede_or_follow_the_prompt() {
        for flag in ["-p", "--p", "--prompt"] {
            for args in [
                vec!["--config", "my config.jsonc", flag, "hello"],
                vec![flag, "hello", "--config=my config.jsonc"],
            ] {
                assert_eq!(
                    parse_cli(&args.into_iter().map(String::from).collect::<Vec<_>>()),
                    Ok(Cli::Headless(
                        "hello".into(),
                        Some("my config.jsonc".into())
                    ))
                );
            }
        }
    }

    #[test]
    fn config_requires_one_nonempty_path() {
        for args in [
            vec!["--config"],
            vec!["--config="],
            vec!["--config", ""],
            vec!["--config", "-p", "hello"],
            vec!["--config=one", "--config", "two"],
        ] {
            assert!(parse_cli(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_err());
        }
    }

    #[test]
    fn config_after_shell_command_belongs_to_the_command() {
        let command = ["tool", "--config", "other.json", "-p"].map(String::from);
        assert_eq!(parse_cli(&command), Ok(Cli::Shell(command.to_vec(), None)));
    }

    #[test]
    fn cli_matches_main_prompt_and_shell_argument_rules() {
        assert_eq!(
            parse_cli(&["--prompt".to_string(), "hello".to_string()]),
            Ok(Cli::Headless("hello".to_string(), None))
        );
        assert!(parse_cli(&["--prompt".to_string()]).is_err());
        assert!(
            parse_cli(&[
                "--prompt".to_string(),
                "hello".to_string(),
                "extra".to_string()
            ])
            .is_err()
        );
        assert_eq!(
            parse_cli(&["printf".to_string(), "ok".to_string()]),
            Ok(Cli::Shell(
                vec!["printf".to_string(), "ok".to_string()],
                None
            ))
        );
    }
}
