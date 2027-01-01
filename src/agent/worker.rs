//! The UI owns neither Agent locks nor the lifetime of an individual HTTP call.

use super::completion_output::Presentation;
pub(crate) use super::completion_output::RunResult;
use super::{Agent, AgentConfig, AgentRunContext, CompactOutcome};
use crate::{
    common::{
        cancellation::CancellationEvent,
        events::{BackendEvent, BlockKind, EventSink, Outcome, OutputEvent},
    },
    logging::AppLogger,
};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

pub(crate) enum Operation {
    Run {
        prompt: String,
        context: Box<AgentRunContext>,
    },
    ListSkills {
        dir: Option<PathBuf>,
        reply: Sender<Vec<super::skills::Skill>>,
    },
    ActivateSkill {
        dir: Option<PathBuf>,
        skill: super::skills::Skill,
    },
    Compact,
    Mcp,
    Resume(String),
    ChatGpt {
        action: super::chatgpt::Action,
        reply: Sender<super::config::model_catalog::ModelCatalog>,
    },
    WebSearch(super::config::WebSearchSettings),
    UpdateAuthorization {
        provider: super::config::Provider,
        authorization: String,
    },
    ModelCatalog {
        request: super::config::model_catalog::CatalogRequest,
        reply: Sender<super::config::model_catalog::ModelCatalog>,
    },
    Configure {
        config: Box<AgentConfig>,
        logger: AppLogger,
    },
}

enum Command {
    Execute {
        operation: Operation,
        output: EventSink,
        cancellation: CancellationEvent,
        completion: Sender<Completion>,
    },
    Stop,
}

pub(crate) struct Completion {
    pub result: io::Result<String>,
    pub outcome: Outcome,
    pub logger: Option<AppLogger>,
}

pub(crate) struct ActiveOperation {
    pub id: crate::common::events::OperationId,
    pub events: Receiver<BackendEvent>,
    pub completion: Receiver<Completion>,
    pub cancellation: CancellationEvent,
    pub finished: bool,
    pub output_error: Option<&'static str>,
    pub started: std::time::Instant,
    pub show_progress: bool,
    pub ran_agent: bool,
    pub inbox: super::inbox::Inbox,
}

impl ActiveOperation {
    pub(crate) fn output_disconnected(&mut self) -> Option<Outcome> {
        if self.finished {
            return None;
        }
        let error = "agent output channel closed before Finished";
        self.output_error = Some(error);
        self.finished = true;
        self.cancellation.cancel();
        Some(Outcome::Failed(error.into()))
    }

    pub(crate) fn checked_completion(&self, mut completion: Completion) -> Completion {
        if let Some(error) = self.output_error {
            completion.result = Err(io::Error::other(error));
            completion.outcome = Outcome::Failed(error.into());
        }
        completion
    }
}

impl Drop for ActiveOperation {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

pub(crate) struct AgentWorker {
    tx: Sender<Command>,
    handle: Option<JoinHandle<()>>,
    status: Arc<Mutex<String>>,
    active_cancellation: Arc<Mutex<Option<CancellationEvent>>>,
}

impl AgentWorker {
    pub(crate) fn new(config: AgentConfig, path: PathBuf, logger: AppLogger) -> io::Result<Self> {
        Self::with_executor(config, path, logger, execute)
    }

    pub(crate) fn with_executor(
        config: AgentConfig,
        path: PathBuf,
        logger: AppLogger,
        mut executor: impl FnMut(
            &mut Agent,
            &Path,
            Operation,
            &EventSink,
            &CancellationEvent,
        ) -> io::Result<RunResult>
        + Send
        + 'static,
    ) -> io::Result<Self> {
        let agent = Agent::new_with_config_path(config, Some(path.clone())).with_logger(logger);
        let status = Arc::new(Mutex::new(agent.status_text()));
        let worker_status = Arc::clone(&status);
        let active_cancellation = Arc::new(Mutex::new(None));
        let worker_cancel = Arc::clone(&active_cancellation);
        let (tx, rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("theseus-agent".into())
            .spawn(move || {
                let mut agent = agent;
                while let Ok(command) = rx.recv() {
                    match command {
                        Command::Stop => break,
                        Command::Execute {
                            operation,
                            output,
                            cancellation,
                            completion,
                        } => {
                            // Configuration has already been persisted by the UI.
                            // Applying it is a commit: acknowledge only after the
                            // worker and its status snapshot agree with that file.
                            let configuration_commit = matches!(
                                operation,
                                Operation::Configure { .. }
                                    | Operation::WebSearch(_)
                                    | Operation::UpdateAuthorization { .. }
                            );
                            *worker_cancel.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(cancellation.clone());
                            agent.mcp.set_cancellation(cancellation.clone());
                            agent.output = Some(output.clone());
                            agent.mcp.set_output(Some(output.clone()));
                            let inbox = match &operation {
                                Operation::Run { context, .. } => Some(context.inbox.clone()),
                                _ => None,
                            };
                            let result = crate::common::panic_boundary::catch(|| {
                                let started = output.emit(OutputEvent::Started);
                                if !configuration_commit {
                                    started?;
                                }
                                if cancellation.is_cancelled() && !configuration_commit {
                                    return Err(io::ErrorKind::Interrupted.into());
                                }
                                executor(&mut agent, &path, operation, &output, &cancellation)
                            })
                            .unwrap_or_else(|message| {
                                Err(io::Error::other(format!(
                                    "agent worker panicked: {message}"
                                )))
                            });
                            // Also close on early validation failures and panics.
                            if let Some(inbox) = inbox {
                                inbox.close();
                            }
                            let outcome = match &result {
                                Ok(_) if configuration_commit => Outcome::Completed,
                                Err(error) if error.kind() != io::ErrorKind::Interrupted => {
                                    Outcome::Failed(error.to_string())
                                }
                                _ if cancellation.is_cancelled() => Outcome::Cancelled,
                                Err(_) => Outcome::Cancelled,
                                Ok(_) => Outcome::Completed,
                            };
                            match &result {
                                Ok(result)
                                    if result.presentation == Presentation::Pending
                                        && !result.text.trim().is_empty()
                                        && !cancellation.is_cancelled() =>
                                {
                                    let _ = output.message(BlockKind::Markdown, &result.text);
                                }
                                _ => {}
                            }
                            let _ = output.finish(outcome.clone());
                            agent.output = None;
                            agent.mcp.set_output(None);
                            *worker_status.lock().unwrap_or_else(|e| e.into_inner()) =
                                agent.status_text();
                            *worker_cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            let _ = completion.send(Completion {
                                result: result.map(|result| result.text),
                                outcome,
                                logger: agent.logger.clone(),
                            });
                        }
                    }
                }
            })?;
        Ok(Self {
            tx,
            handle: Some(handle),
            status,
            active_cancellation,
        })
    }

    pub(crate) fn start(&self, mut operation: Operation) -> io::Result<ActiveOperation> {
        let ran_agent = matches!(operation, Operation::Run { .. });
        let show_progress = !matches!(
            operation,
            Operation::ListSkills { .. } | Operation::ActivateSkill { .. }
        );
        let cancellation = CancellationEvent::new();
        let (output, events) = EventSink::channel(cancellation.clone());
        let id = output.operation();
        let inbox = match &mut operation {
            Operation::Run { context, .. } => {
                context.inbox = Default::default();
                context.inbox.open(id);
                context.inbox.clone()
            }
            _ => Default::default(),
        };
        let (tx, completion) = mpsc::channel();
        {
            let mut active = self
                .active_cancellation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "agent operation is already running",
                ));
            }
            // Register before enqueueing, so shutdown can cancel a command even
            // if the worker has not picked it up yet.
            *active = Some(cancellation.clone());
        }
        if self
            .tx
            .send(Command::Execute {
                operation,
                output,
                cancellation: cancellation.clone(),
                completion: tx,
            })
            .is_err()
        {
            *self
                .active_cancellation
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "agent worker stopped",
            ));
        }
        Ok(ActiveOperation {
            show_progress,
            ran_agent,
            inbox,
            id,
            events,
            completion,
            cancellation,
            finished: false,
            output_error: None,
            started: std::time::Instant::now(),
        })
    }

    pub(crate) fn status_text(&self) -> String {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for AgentWorker {
    fn drop(&mut self) {
        if let Some(cancellation) = self
            .active_cancellation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            cancellation.cancel();
        }
        let _ = self.tx.send(Command::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn execute(
    agent: &mut Agent,
    path: &Path,
    operation: Operation,
    output: &EventSink,
    cancellation: &CancellationEvent,
) -> io::Result<RunResult> {
    match operation {
        Operation::UpdateAuthorization {
            provider,
            authorization,
        } => {
            // Editing a key must not reset the trajectory or change the active provider.
            if agent.provider == provider {
                agent.header.insert("Authorization".into(), authorization);
            }
            Ok(String::new())
        }
        Operation::WebSearch(settings) => {
            agent.web_search = settings;
            Ok(String::new())
        }
        Operation::Configure { config, logger } => {
            let _ = output.activity("Applying configuration", "");
            *agent =
                Agent::new_with_config_path(*config, Some(path.to_owned())).with_logger(logger);
            Ok(String::new())
        }
        Operation::ChatGpt { action, reply } => {
            if let Some(catalog) = super::chatgpt::run(path, action, output, cancellation)? {
                reply.send(catalog).map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "model picker closed")
                })?;
            }
            Ok(String::new())
        }
        Operation::ModelCatalog { request, reply } => {
            output.activity("Loading models", "")?;
            let catalog = request.load(cancellation)?;
            if cancellation.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            reply
                .send(catalog)
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "model picker closed"))?;
            Ok(String::new())
        }
        Operation::Run {
            prompt,
            mut context,
        } => {
            context.output = Some(output.clone());
            context.cancellation = cancellation.clone();
            return agent.run_with_context_result(&prompt, *context);
        }
        Operation::ListSkills { dir, reply } => {
            let items = agent.list_skills(dir.as_deref(), cancellation, output)?;
            reply
                .send(items)
                .map_err(|_| io::Error::other("Skill picker closed"))?;
            Ok(String::new())
        }
        Operation::ActivateSkill { dir, skill } => {
            agent.activate_skill(dir.as_deref(), &skill, cancellation, output)?;
            Ok(String::new())
        }
        Operation::Mcp => {
            let text = agent.mcp_status_text();
            Ok(if text.is_empty() {
                "No MCP servers configured.\n".into()
            } else {
                text
            })
        }
        Operation::Resume(id) => {
            let count = agent.resume_session(&id, cancellation)?;
            Ok(format!("Resumed session from {id} ({count} messages).\n"))
        }
        Operation::Compact => match agent.compact_context_cancellable(cancellation)? {
            CompactOutcome::AlreadyMinimal => Ok("Agent context is already minimal.\n".into()),
            CompactOutcome::MissingAuthorization => {
                Ok("LLM Authorization header is empty. Run /config first.\n".into())
            }
            CompactOutcome::Compacted(result) => {
                agent.log_event(
                    "info",
                    "agent_compact_finish",
                    json!({
                        "previous_session": result.previous_session,
                        "new_session": agent.logger.as_ref().and_then(AppLogger::id),
                        "messages_before": result.before_messages,
                        "messages_after": result.after_messages,
                        "compact_trim_retries": result.compact_trim_retries,
                        "recent_user_messages": result.recent_user_messages,
                    }),
                );
                Ok(format!(
                    "Agent context compacted: {} -> {} messages.\n",
                    result.before_messages, result.after_messages,
                ))
            }
        },
    }
    .map(RunResult::from)
}
