use std::{collections::HashSet, io, io::Write, path::Path};

use super::{
    Agent,
    completion_output::RunResult,
    core::{AgentRunContext, ensure_trailing_newline},
    inbox::Event,
    jobs::RunJobs,
    llm::Request,
    messages::{ChatMessage, ToolCall, TrajectoryMessage},
    reminder::Reminder,
    tools::ToolOutput,
};
use crate::{
    common::{
        terminal_output,
        text::{TruncatePosition, truncate_utf8_to_bytes},
    },
    input::colorize_tag,
};
use serde_json::json;

const INTERRUPTED_TOOL_OUTPUT: &str = "Tool execution was interrupted by the user.";

impl Agent {
    pub fn run(&mut self, prompt: &str) -> io::Result<String> {
        self.run_with_context(prompt, AgentRunContext::default())
    }

    pub fn run_with_context(
        &mut self,
        prompt: &str,
        context: AgentRunContext,
    ) -> io::Result<String> {
        self.run_with_context_result(prompt, context)
            .map(|result| result.text)
    }

    pub(crate) fn run_with_context_result(
        &mut self,
        prompt: &str,
        mut context: AgentRunContext,
    ) -> io::Result<RunResult> {
        self.output = context.output.clone();
        self.mcp.set_output(context.output.clone());
        self.mcp.set_cancellation(context.cancellation.clone());
        context.image_input = self.image_input.clone();
        context.max_tool_output_bytes = self.max_tool_output_bytes;
        context.max_tool_bash_bytes = self.max_tool_bash_bytes;
        context.tool_output_lines = self.tool_output_lines;

        if !self.has_authorization() {
            return Ok("LLM Authorization header is empty. Run /config first.\n"
                .to_string()
                .into());
        }

        if let Some(error) = self.context_tokens_limit_error() {
            return Ok(error.into());
        }

        let working_dir =
            std::path::absolute(context.working_dir.as_deref().unwrap_or(Path::new(".")))?;
        self.prepare_skills(&mut context)?;
        let history_end = if self
            .trajectory
            .iter()
            .any(|entry| entry.message().is_some_and(|m| m.role == "assistant"))
        {
            self.trajectory.len()
        } else {
            0
        };
        let reminder = match context.last_shell_command.take() {
            Some(shell) => Reminder::ShellCommand {
                working_dir: Some(working_dir),
                history_id: shell.history_id,
                exit_code: shell.exit_code,
                command: shell.command,
                output: shell.output,
            },
            None => Reminder::WorkingDirectory { working_dir },
        };
        self.push_trajectory_message(TrajectoryMessage::Reminder { reminder });
        self.push_message(ChatMessage::user(prompt.to_string()));
        self.write_trajectory();

        context.job_scope = self.job_scope;
        let jobs = RunJobs::new(&context);
        self.run_turns(&context, jobs, history_end)
    }

    fn run_turns(
        &mut self,
        c: &AgentRunContext,
        mut jobs: RunJobs<'_>,
        mut history_end: usize,
    ) -> io::Result<RunResult> {
        let mut rejected = false;
        let mut skills = HashSet::new();
        let mut turns = 0;
        loop {
            if c.cancellation.cancel_if_interrupted() {
                return Ok("Agent request interrupted.\n".to_string().into());
            }
            // A new user question gets its own tool budget. Close intake
            // atomically at the limit so an accepted question cannot be lost.
            if turns >= self.max_agent_turns && c.inbox.commit(true) {
                return Ok("Agent stopped: reached maximum tool loop turns.\n"
                    .to_string()
                    .into());
            }
            if self.accept_events(c, &jobs, &mut skills)? {
                turns = 0;
            }
            // Never split a tool batch or summarize a job still awaiting its
            // result. Keep newly accepted events outside the summary.
            let can_compact = self.auto_compact && history_end != 0 && !jobs.outstanding();
            if can_compact
                && (rejected
                    || self
                        .latest_context_tokens()
                        .is_some_and(|n| n >= self.max_context_tokens as u64))
            {
                if let Err(error) = self.compact_history(&c.cancellation, history_end, true) {
                    c.inbox.close();
                    self.accept_events(c, &jobs, &mut skills)?;
                    return Err(error);
                }
                // At most one compaction until a chat response commits.
                history_end = 0;
                rejected = false;
                continue;
            }
            self.publish_status(c);
            let mut request = Request::new(&c.cancellation, &c.inbox);
            request.tools = jobs.tools();
            let result = self.request_turn(&mut request);
            if c.cancellation.cancel_if_interrupted()
                || result
                    .as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted && !c.inbox.has_input())
            {
                self.push_message(ChatMessage::user(
                    "LLM request was interrupted by the user.",
                ));
                self.write_trajectory();
                return Ok("Agent request interrupted.\n".to_string().into());
            }
            if can_compact
                && let Err(error) = &result
                && super::llm::allows_context_trim(error)
                && super::compact::is_context_window_error(error)
            {
                rejected = true;
                continue;
            }
            let has_calls = result
                .as_ref()
                .ok()
                .and_then(|r| r.trajectory.message())
                .and_then(|m| m.tool_calls.as_ref())
                .is_some_and(|calls| !calls.is_empty());
            let finish = !has_calls && !jobs.outstanding();
            if !c.inbox.commit(finish) {
                // A validated but uncommitted response can still lose this race.
                // Never retain reasoning, Responses items or executable calls.
                if !request.prefix.is_empty() {
                    self.push_message(ChatMessage {
                        role: "assistant".into(),
                        ..ChatMessage::user(request.prefix)
                    });
                    self.write_trajectory();
                }
                continue;
            }
            let completion = result?;
            let message = completion
                .trajectory
                .message()
                .ok_or_else(|| io::Error::other("Missing assistant message"))?;
            let content = message.content_text().unwrap_or_default();
            let calls = message.tool_calls.clone().unwrap_or_default();
            if !calls.is_empty() && c.output.is_none() {
                log_assistant_tool_message(if content.trim().is_empty() {
                    message.reasoning.as_deref().unwrap_or_default()
                } else {
                    &content
                })?;
            }
            self.push_trajectory_message(completion.trajectory);
            self.write_trajectory();
            if let Some(error) = self.context_tokens_limit_error() {
                self.skip_calls(&calls, "Skipped: context token limit exceeded.");
                return Ok(error.into());
            }
            if finish {
                return Ok(RunResult {
                    text: ensure_trailing_newline(content),
                    presentation: completion.presentation,
                });
            }
            self.publish_status(c);
            if calls.is_empty() {
                jobs.await_event();
            } else {
                turns += 1;
                if !self.run_calls(&calls, c, &mut jobs, &mut skills)? {
                    return Ok("Agent tool execution interrupted.\n".to_string().into());
                }
            }
            history_end = self.trajectory.len();
        }
    }

    // Refresh only at committed turn boundaries, never for individual deltas.
    fn publish_status(&self, c: &AgentRunContext) {
        if let Some(status) = &c.live_status {
            status.update(self);
        }
    }

    fn skip_calls(&mut self, calls: &[ToolCall], reason: &str) {
        for call in calls {
            self.push_tool_output_message(call.id.clone(), ToolOutput::text(reason));
        }
        self.write_trajectory();
    }

    fn run_calls(
        &mut self,
        mut calls: &[ToolCall],
        c: &AgentRunContext,
        jobs: &mut RunJobs<'_>,
        skills: &mut HashSet<String>,
    ) -> io::Result<bool> {
        // The first batch was authorized by commit. Subsequent batches each
        // have their own input boundary after the previous results.
        while !calls.is_empty() {
            let results = jobs.dispatch(self, calls);
            let interrupted = results.iter().any(|r| {
                r.as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
            });
            let (batch, pending) = calls.split_at(results.len());
            for (call, result) in batch.iter().zip(results) {
                let output = self.prepare_result(result, c, skills)?;
                self.push_tool_output_message(call.id.clone(), output);
            }
            self.write_trajectory();
            calls = pending;
            if interrupted || c.cancellation.cancel_if_interrupted() {
                self.skip_calls(calls, INTERRUPTED_TOOL_OUTPUT);
                return Ok(false);
            }
            if !calls.is_empty() && !c.inbox.commit(false) {
                self.skip_calls(
                    calls,
                    "Skipped before dispatch due to new user input. Reconsider this action.",
                );
                break;
            }
        }
        Ok(true)
    }

    fn prepare_result(
        &self,
        result: io::Result<ToolOutput>,
        c: &AgentRunContext,
        skills: &mut HashSet<String>,
    ) -> io::Result<ToolOutput> {
        let mut output = match result {
            Ok(output) => output,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                ToolOutput::text(INTERRUPTED_TOOL_OUTPUT)
            }
            Err(e) => ToolOutput::text(format!("Tool execution failed: {e}")),
        };
        if output.text.len() > self.max_tool_output_bytes && output.header_bytes < output.text.len()
        {
            let body = output.text.split_off(output.header_bytes);
            output.text.push_str(&truncate_utf8_to_bytes(
                &body,
                self.max_tool_output_bytes
                    .saturating_sub(output.header_bytes),
                TruncatePosition::Middle,
            ));
        }
        if let Some(name) = output.skill_read.take()
            && skills.insert(name.clone())
            && let Err(err) =
                super::skills::notice(c.output.as_ref(), &format!("Skill read: {name}"))
            && err.kind() != io::ErrorKind::Interrupted
        {
            return Err(err);
        }
        Ok(output)
    }

    fn accept_events(
        &mut self,
        c: &AgentRunContext,
        jobs: &RunJobs<'_>,
        skills: &mut HashSet<String>,
    ) -> io::Result<bool> {
        let events = c.inbox.drain();
        let mut new_question = false;
        let before = self.trajectory.len();
        for event in events {
            match event {
                Event::User(text) => {
                    new_question = true;
                    self.push_message(ChatMessage::user(text));
                }
                Event::Done(job_id) => {
                    if let Some((tool, result)) = jobs.notify(&job_id) {
                        let mut output = self.prepare_result(result, c, skills)?;
                        self.push_trajectory_message(TrajectoryMessage::Reminder {
                            reminder: Reminder::ToolCompleted {
                                job_id,
                                tool: tool.into(),
                                image: output.take_image(),
                                exit_code: output.exit_code,
                                output: output.text,
                            },
                        });
                    }
                }
            }
        }
        if self.trajectory.len() != before {
            self.write_trajectory();
        }
        Ok(new_question)
    }

    fn context_tokens_limit_error(&self) -> Option<String> {
        if self.auto_compact {
            return None;
        }
        let context_tokens = self.latest_context_tokens()?;
        if context_tokens <= self.max_context_tokens as u64 {
            return None;
        }

        self.log_event(
            "warn",
            "context_tokens_limit_exceeded",
            json!({
                "context_tokens": context_tokens,
                "max_context_tokens": self.max_context_tokens,
            }),
        );

        Some(format!(
            "Agent stopped: context tokens limit exceeded ({context_tokens} > {}). Run /compact to summarize agent context or /reset to clear it.\n",
            self.max_context_tokens
        ))
    }

    fn push_tool_output_message(&mut self, tool_call_id: String, mut output: ToolOutput) {
        if let Some(data_url) = output.take_image() {
            self.push_message(ChatMessage::tool_multimodal(
                tool_call_id,
                output.text,
                data_url,
            ));
        } else {
            self.push_message(ChatMessage::tool(tool_call_id, output.text));
        }
    }
}

fn log_assistant_tool_message(content: &str) -> io::Result<()> {
    let content = content.trim();
    if content.is_empty() {
        return Ok(());
    }

    terminal_output::with_stdout(|stdout| {
        writeln!(stdout, "\n{}\n", format_assistant_tool_message(content))?;
        stdout.flush()
    })
}

fn format_assistant_tool_message(content: &str) -> String {
    colorize_tag("bright-black", &colorize_tag("italic", content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AgentConfig,
        messages::{ChatUsage, MessageContent},
    };
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn reports_context_tokens_limit_without_erroring() {
        let mut config = AgentConfig::default_empty();
        config.agent_settings.max_context_tokens = 10;
        config.agent_settings.auto_compact = false;
        let mut agent = Agent::new(config);
        agent.push_trajectory_message(TrajectoryMessage::with_usage(
            ChatMessage::user("done"),
            Some(ChatUsage {
                prompt_tokens: Some(11),
                completion_tokens: None,
                total_tokens: None,
                prompt_tokens_details: None,
                completion_tokens_details: None,
                cost: None,
                is_byok: None,
                cost_details: None,
            }),
        ));

        let error = agent.context_tokens_limit_error().unwrap();

        assert_eq!(
            error,
            "Agent stopped: context tokens limit exceeded (11 > 10). Run /compact to summarize agent context or /reset to clear it.\n"
        );
    }

    #[test]
    fn rejects_new_prompt_when_context_tokens_are_already_over_limit() {
        let mut config = AgentConfig::default_empty();
        config.agent_settings.max_context_tokens = 10;
        config.agent_settings.auto_compact = false;
        config
            .llm_request_settings
            .custom
            .header
            .insert("Authorization".to_string(), "Bearer secret".to_string());
        config.llm_request_settings.provider = crate::agent::config::Provider::Custom;
        config.llm_request_settings.custom.base_url = "http://127.0.0.1:1/chat".to_string();
        let mut agent = Agent::new(config);
        agent.push_trajectory_message(TrajectoryMessage::with_usage(
            ChatMessage::user("previous answer"),
            Some(ChatUsage {
                prompt_tokens: Some(11),
                completion_tokens: None,
                total_tokens: None,
                prompt_tokens_details: None,
                completion_tokens_details: None,
                cost: None,
                is_byok: None,
                cost_details: None,
            }),
        ));

        let output = agent.run("new prompt").unwrap();

        assert_eq!(
            output,
            "Agent stopped: context tokens limit exceeded (11 > 10). Run /compact to summarize agent context or /reset to clear it.\n"
        );
        assert_eq!(agent.trajectory.len(), 3);
    }

    #[test]
    fn formats_assistant_tool_message_as_gray_italic_plain_text() {
        assert_eq!(
            format_assistant_tool_message("Reading <src> before calling a tool."),
            "\x1b[90m\x1b[3mReading <src> before calling a tool.\x1b[0m\x1b[0m"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_json_turns_preserve_reasoning_content_and_real_tool_output() {
        use crate::common::{
            cancellation::CancellationEvent,
            events::{BlockKind, EventSink, OperationId, OutputEvent},
        };
        use std::{
            io::{BufRead, BufReader},
            time::{Duration, Instant},
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/chat", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            let messages = [
                json!({"role":"assistant", "reasoning":"REASON_BEFORE", "content":"**CONTENT_BEFORE**",
                    "tool_calls":[{"id":"call_mixed", "type":"function", "function":{
                        "name":"bash", "arguments":"{\"command\":\"printf 'REAL_TOOL_OUTPUT\\\\n'\"}"}}]}),
                json!({"role":"assistant", "reasoning":"REASON_AFTER", "content":"**CONTENT_AFTER**"}),
            ];
            for message in messages {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "agent did not request next turn");
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let mut body = vec![0; length.unwrap()];
                reader.read_exact(&mut body).unwrap();
                requests.push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                let body = json!({"choices":[{"message":message}]}).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        let mut config = AgentConfig::default_empty();
        config.skills.enabled = false;
        config.llm_request_settings.provider = crate::agent::config::Provider::Custom;
        config.llm_request_settings.custom.base_url = url;
        config.llm_request_settings.custom.retries = 1;
        config.llm_request_settings.custom.request_timeout_seconds = 2;
        config
            .llm_request_settings
            .custom
            .header
            .insert("Authorization".into(), "Bearer fixture".into());
        let mut agent = Agent::new(config);
        let directory = std::env::temp_dir().join(format!(
            "theseus-mixed-json-{}-{}",
            std::process::id(),
            OperationId::next().0
        ));
        let (output, events) = EventSink::channel(CancellationEvent::new());
        let context = AgentRunContext {
            output: Some(output),
            tmp_dir: Some(directory.clone()),
            ..AgentRunContext::default()
        };
        let result = agent.run_with_context("run mixed output", context);
        let requests = server.join().unwrap();
        let _ = std::fs::remove_dir_all(directory);
        assert_eq!(result.unwrap(), "**CONTENT_AFTER**\n");
        assert!(requests[1]["messages"].as_array().unwrap().iter().any(|message|
            message["role"] == "tool" && message["tool_call_id"] == "call_mixed"));
        let mut blocks = Vec::new();
        for envelope in events.try_iter() {
            match envelope.event {
                OutputEvent::BlockStarted { id, kind } => blocks.push((id, kind, String::new())),
                OutputEvent::TextAppended { id, text } => blocks
                    .iter_mut()
                    .find(|block| block.0 == id)
                    .unwrap()
                    .2
                    .push_str(&text),
                OutputEvent::BytesAppended { id, bytes, .. } => blocks
                    .iter_mut()
                    .find(|block| block.0 == id)
                    .unwrap()
                    .2
                    .push_str(&String::from_utf8(bytes).unwrap()),
                _ => {}
            }
        }
        let visible = blocks
            .iter()
            .filter(|(_, kind, _)| *kind != BlockKind::ToolPreview)
            .map(|(_, kind, text)| (*kind, text.trim()))
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            [
                (BlockKind::Reasoning, "REASON_BEFORE"),
                (BlockKind::Markdown, "**CONTENT_BEFORE**"),
                (BlockKind::ToolOutput(Some(5)), "REAL_TOOL_OUTPUT"),
                (BlockKind::Reasoning, "REASON_AFTER"),
                (BlockKind::Markdown, "**CONTENT_AFTER**"),
            ]
        );
        assert_eq!(
            blocks
                .iter()
                .filter(|(_, _, text)| text.contains("CONTENT_AFTER"))
                .count(),
            1
        );
    }

    #[test]
    fn interrupted_parallel_tool_calls_record_outputs_for_all_pending_calls() {
        use crate::common::events::{BlockKind, EventSink, OutputEvent};
        let mut context = AgentRunContext::default();
        let cancellation = context.cancellation.clone();
        let (sink, events) = EventSink::channel(cancellation.clone());
        context.output = Some(sink);
        let cancel_worker = thread::spawn(move || {
            let mut tool_block = None;
            let mut output = Vec::new();
            loop {
                let event = events
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .unwrap();
                match event.event {
                    OutputEvent::BlockStarted {
                        id,
                        kind: BlockKind::ToolOutput(_),
                    } => tool_block = Some(id),
                    OutputEvent::BytesAppended { id, bytes, .. } if Some(id) == tool_block => {
                        output.extend(bytes);
                        if String::from_utf8_lossy(&output).contains("TOOL_READY") {
                            cancellation.cancel();
                            return events;
                        }
                    }
                    _ => {}
                }
            }
        });
        let (base_url, server) = one_response_chat_server(json!({
            "choices": [
                {
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [
                            {
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "bash",
                                    "arguments": "{\"command\":\"printf TOOL_READY; sleep 10\"}"
                                }
                            },
                            {
                                "id": "call_2",
                                "type": "function",
                                "function": {
                                    "name": "bash",
                                    "arguments": "{\"command\":\"echo later\"}"
                                }
                            }
                        ]
                    }
                }
            ]
        }));
        let mut config = AgentConfig::default_empty();
        config.skills.enabled = false;
        config.llm_request_settings.provider = crate::agent::config::Provider::Custom;
        config.llm_request_settings.custom.base_url = base_url;
        config
            .llm_request_settings
            .custom
            .header
            .insert("Authorization".to_string(), "Bearer secret".to_string());
        config.agent_settings.max_turns = 1;
        let mut agent = Agent::new(config);

        let output = agent.run_with_context("run tools", context).unwrap();
        server.join().unwrap();
        let _events = cancel_worker.join().unwrap();

        assert_eq!(output, "Agent tool execution interrupted.\n");
        assert_eq!(
            tool_message_texts(&agent, "call_1"),
            ["Tool execution was interrupted by the user."]
        );
        assert_eq!(
            tool_message_texts(&agent, "call_2"),
            ["Tool execution was interrupted by the user."]
        );
    }

    fn one_response_chat_server(response: serde_json::Value) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            let body = response.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });

        (format!("http://{address}/chat"), handle)
    }

    fn tool_message_texts(agent: &Agent, tool_call_id: &str) -> Vec<String> {
        agent
            .trajectory
            .iter()
            .filter_map(TrajectoryMessage::message)
            .filter(|message| {
                message.role == "tool" && message.tool_call_id.as_deref() == Some(tool_call_id)
            })
            .filter_map(|message| match message.content.as_ref() {
                Some(MessageContent::Text(text)) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}
