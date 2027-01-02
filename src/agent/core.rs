use std::{
    collections::BTreeMap,
    io::{self, BufReader, Read},
    path::PathBuf,
    time::Duration,
};
#[cfg(test)]
use std::{fs, path::Path};

use reqwest::Client;
#[cfg(test)]
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{
    input::{ShellHighlightPalette, default_shell_highlight_palette},
    logging::AppLogger,
};

use super::{
    AgentConfig, config::ImageInputSettings, mcp::McpManager, messages::ChatMessage,
    messages::TrajectoryMessage,
};
use crate::common::cancellation::CancellationEvent;
use crate::common::events::EventSink;

#[derive(Clone)]
pub struct Agent {
    pub(crate) job_scope: uuid::Uuid,
    pub(super) skills: super::skills::Skills,
    pub(super) provider: super::config::Provider,
    pub(super) chatgpt: Option<super::chatgpt::Session>,
    pub(super) base_url: String,
    pub(super) body: Map<String, Value>,
    pub(super) header: BTreeMap<String, String>,
    pub(super) max_agent_turns: usize,
    pub(super) max_tool_output_bytes: usize,
    pub(super) max_tool_bash_bytes: usize,
    pub(super) tool_output_lines: Option<usize>,
    pub(super) max_context_tokens: usize,
    pub(super) auto_compact: bool,
    pub(super) compact_token_overdraft: usize,
    pub(super) compact_recent_user_messages_max_bytes: usize,
    pub(super) compact_trim_retry_limit: usize,
    pub(super) image_input: Option<ImageInputSettings>,
    pub(super) llm_request_retries: usize,
    pub(super) llm_request_timeout: Duration,
    pub(super) llm_connect_timeout: Duration,
    pub(super) stream_idle_timeout: Duration,
    pub(super) build_in_tools: Vec<String>,
    pub(super) web_search: super::config::WebSearchSettings,
    pub(super) mcp: McpManager,
    pub(super) system_prompt: String,
    pub(super) compact_prompt: String,
    pub(super) client: Result<Client, String>,
    pub(super) trajectory: Vec<TrajectoryMessage>,
    saved_messages: usize,
    pub(super) latest_request_usage: super::status::LatestRequestUsage,
    pub(super) logger: Option<AppLogger>,
    pub(super) output: Option<EventSink>,
}

#[derive(Debug, Clone)]
pub struct AgentRunContext {
    pub shell: PathBuf,
    #[cfg(unix)]
    pub(crate) shell_session: Option<crate::shell::pty::SharedShell>,
    pub(crate) job_scope: uuid::Uuid,
    pub(crate) inbox: super::inbox::Inbox,
    pub(crate) live_status: Option<super::status::LiveStatus>,
    pub(crate) background: super::background::Jobs,
    pub(crate) ui_colors: super::config::themes::UiColors,
    pub shell_prompt: String,
    pub shell_highlight: ShellHighlightPalette,
    pub env_vars: Vec<(String, String)>,
    pub working_dir: Option<PathBuf>,
    pub(crate) shell_history: Option<crate::common::shell_history::History>,
    pub last_shell_command: Option<ShellCommandContext>,
    pub logger: Option<AppLogger>,
    pub(crate) cancellation: CancellationEvent,
    pub(crate) output: Option<EventSink>,
    pub(crate) announce_skills: bool,
    pub(crate) skill_snapshot: Option<super::skills::SkillSnapshot>,
    pub(crate) skill_paths: BTreeMap<PathBuf, String>,
    pub(crate) image_input: Option<ImageInputSettings>,
    pub(crate) max_tool_output_bytes: usize,
    pub(crate) max_tool_bash_bytes: usize,
    pub(crate) tool_output_lines: Option<usize>,
    pub(crate) tmp_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommandContext {
    pub history_id: Option<i64>,
    pub exit_code: Option<i32>,
    pub command: String,
    pub output: String,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("provider", &self.provider)
            .field("model", &self.model_name())
            .finish_non_exhaustive()
    }
}

impl Agent {
    pub fn new(config: AgentConfig) -> Self {
        Self::new_with_config_path(config, None)
    }

    pub(crate) fn new_with_config_path(config: AgentConfig, path: Option<PathBuf>) -> Self {
        use super::config::{KeyProvider, Provider, RequestSettings, models};
        let settings = config.llm_request_settings;
        let (chatgpt, request) = match settings.provider {
            Provider::OpenRouter => (
                None,
                RequestSettings {
                    base_url: models::DEFAULT_BASE_URL.into(),
                    ..settings.openrouter
                },
            ),
            Provider::Custom => (None, settings.custom),
            Provider::Zai => (None, KeyProvider::Zai.request(settings.zai)),
            Provider::Fireworks => (None, KeyProvider::Fireworks.request(settings.fireworks)),
            Provider::LiteLlm => (None, KeyProvider::LiteLlm.request(settings.litellm)),
            Provider::ChatGpt => {
                let plan = settings.chatgpt;
                let session = super::chatgpt::Session::new(plan.account, path);
                // Only the selected model enters the streaming Responses body.
                let request = RequestSettings {
                    image_input: plan.image_input,
                    base_url: plan.base_url,
                    body: Map::from_iter([
                        ("stream".into(), Value::Bool(true)),
                        ("model".into(), serde_json::json!(plan.model)),
                    ]),
                    header: BTreeMap::new(),
                    retries: plan.retries,
                    connect_timeout_seconds: plan.connect_timeout_seconds,
                    stream_idle_timeout_seconds: Some(plan.stream_idle_timeout_seconds),
                    request_timeout_seconds: 0, // JSON-only deadline, unused for streams.
                };
                (Some(session), request)
            }
        };
        let llm_connect_timeout = Duration::from_secs(request.connect_timeout_seconds as u64);

        let system_prompt = config.agent_settings.system_prompt.join("\n");
        let compact_prompt = config.agent_settings.compact_prompt.join("\n");
        let trajectory = initial_trajectory(
            request
                .body
                .get("model")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
            system_prompt.clone(),
        );

        Self {
            job_scope: uuid::Uuid::new_v4(),
            provider: settings.provider,
            chatgpt,
            base_url: request.base_url,
            body: request.body,
            header: request.header,
            max_agent_turns: config.agent_settings.max_turns,
            max_tool_output_bytes: config.agent_settings.max_tool_output_bytes,
            max_tool_bash_bytes: config.agent_settings.max_tool_bash_bytes,
            tool_output_lines: config.shell_settings.tool_output_lines,
            max_context_tokens: config.agent_settings.max_context_tokens,
            auto_compact: config.agent_settings.auto_compact,
            compact_token_overdraft: config.agent_settings.compact_token_overdraft,
            compact_recent_user_messages_max_bytes: config
                .agent_settings
                .compact_recent_user_messages_max_bytes,
            compact_trim_retry_limit: config.agent_settings.compact_trim_retry_limit,
            image_input: request
                .image_input
                .then_some(config.agent_settings.image_input),
            llm_request_retries: request.retries.max(1),
            llm_request_timeout: Duration::from_secs(request.request_timeout_seconds as u64),
            llm_connect_timeout,
            stream_idle_timeout: Duration::from_secs(
                request
                    .stream_idle_timeout_seconds
                    .unwrap_or(models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS) as u64,
            ),
            build_in_tools: config.agent_settings.build_in_tools,
            skills: super::skills::Skills::new(config.skills),
            web_search: config.web_search,
            mcp: McpManager::new(config.mcp_servers),
            system_prompt,
            compact_prompt,
            client: super::llm::llm_client(llm_connect_timeout),
            trajectory,
            saved_messages: 0,
            latest_request_usage: super::status::LatestRequestUsage::default(),
            logger: None,
            output: None,
        }
    }

    pub(super) fn has_authorization(&self) -> bool {
        self.chatgpt.is_some()
            || self.provider == super::config::Provider::Custom
            || super::config::has_authorization(&self.header)
    }

    pub fn reset_context(&mut self) {
        self.job_scope = uuid::Uuid::new_v4();
        self.skills.reset();
        self.saved_messages = 0;
        self.trajectory = initial_trajectory(self.model_name(), self.system_prompt.clone());
        self.latest_request_usage.set(None);
    }

    pub(crate) fn model_name(&self) -> Option<String> {
        self.body
            .get("model")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    }

    pub(crate) fn chat_message_count(&self) -> usize {
        self.trajectory
            .iter()
            .filter_map(TrajectoryMessage::message)
            .count()
    }

    pub(super) fn compact_context_token_limit(&self) -> usize {
        self.max_context_tokens
            .saturating_add(self.compact_token_overdraft)
    }

    pub(crate) fn resume_session(
        &mut self,
        logs: &std::path::Path,
        id: &str,
        cancellation: &CancellationEvent,
    ) -> io::Result<usize> {
        let messages = crate::logging::read_messages(logs, id, |row| {
            read_cancellable::<TrajectoryMessage>(row, cancellation)
        })?;
        self.install_snapshot(messages, id, cancellation)
    }

    #[cfg(test)]
    pub(crate) fn resume_trajectory_from_path(
        &mut self,
        path: &Path,
        cancellation: &CancellationEvent,
    ) -> io::Result<usize> {
        if cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.resume_trajectory_from_reader(fs::File::open(path)?, path, cancellation)
    }

    #[cfg(test)]
    fn resume_trajectory_from_reader(
        &mut self,
        reader: impl Read,
        path: &Path,
        cancellation: &CancellationEvent,
    ) -> io::Result<usize> {
        #[derive(Deserialize)]
        struct TrajectorySnapshot {
            messages: Vec<TrajectoryMessage>,
        }
        let snapshot: TrajectorySnapshot = read_cancellable(reader, cancellation)?;
        self.install_snapshot(snapshot.messages, &path.display().to_string(), cancellation)
    }

    fn install_snapshot(
        &mut self,
        messages: Vec<TrajectoryMessage>,
        source: &str,
        cancellation: &CancellationEvent,
    ) -> io::Result<usize> {
        if messages.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trajectory has no messages",
            ));
        }
        // Commit only a complete, validated snapshot. No file/log/context change
        // occurs during loading, including cancellation at the end of JSON.
        if cancellation.cancel_if_interrupted() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.job_scope = uuid::Uuid::new_v4();
        self.skills.reset();
        self.saved_messages = 0;
        self.trajectory = messages;
        // A snapshot may have been saved between committing a tool batch
        // and receiving its last result. Close only missing pairs, in order.
        let mut tail = self
            .trajectory
            .iter()
            .rev()
            .filter_map(TrajectoryMessage::message)
            .peekable();
        let mut answered = std::collections::HashSet::new();
        while let Some(reply) = tail.next_if(|message| message.role == "tool") {
            if let Some(id) = &reply.tool_call_id {
                answered.insert(id);
            }
        }
        if let Some(calls) = tail.next().and_then(|message| message.tool_calls.as_ref()) {
            let missing = calls
                .iter()
                .filter(|call| !answered.contains(&call.id))
                .map(|call| {
                    TrajectoryMessage::new(ChatMessage::tool(
                        &call.id,
                        "Outcome unknown after resume. Check for side effects before retrying.",
                    ))
                })
                .collect::<Vec<_>>();
            self.trajectory.extend(missing);
        }
        let latest = self.trajectory.iter().rev().find(|entry| {
            entry
                .message()
                .is_some_and(|message| matches!(message.role.as_str(), "user" | "assistant"))
        });
        self.latest_request_usage
            .set(latest.and_then(|entry| entry.usage().cloned()));
        self.log_event(
            "info",
            "agent_trajectory_resumed",
            serde_json::json!({
                "session_id": source,
                "messages": self.trajectory.len(),
            }),
        );
        self.write_trajectory();
        Ok(self.trajectory.len())
    }

    pub fn set_logger(&mut self, logger: AppLogger) {
        self.mcp.set_logger(logger.clone());
        self.logger = Some(logger);
        self.saved_messages = 0;
        self.write_trajectory();
    }

    pub fn with_logger(mut self, logger: AppLogger) -> Self {
        self.set_logger(logger);
        self
    }

    pub(super) fn write_trajectory(&mut self) {
        let Some(logger) = self.logger.as_ref().filter(|logger| logger.id().is_some()) else {
            return;
        };
        let new = &self.trajectory[self.saved_messages..];
        let question = new
            .iter()
            .rev()
            .filter_map(TrajectoryMessage::message)
            .filter(|message| message.role == "user")
            .filter_map(ChatMessage::content_text)
            .find(|text| {
                !text.trim().is_empty() && !text.trim_start().starts_with("Last shell command:")
            });
        if self.saved_messages == 0 && question.is_none() {
            return;
        }
        match logger.append(self.saved_messages, new, question.as_deref()) {
            Ok(()) => self.saved_messages = self.trajectory.len(),
            Err(error) => self.log_event(
                "error",
                "trajectory_write_failed",
                serde_json::json!({"error":error.to_string()}),
            ),
        }
    }

    pub(crate) fn log_event(&self, level: &str, event: &str, fields: Value) {
        if let Some(logger) = &self.logger {
            let _ = logger.event(level, event, fields);
        }
    }

    pub(super) fn push_message(&mut self, message: ChatMessage) {
        self.trajectory.push(TrajectoryMessage::new(message));
    }

    pub(super) fn push_trajectory_message(&mut self, message: TrajectoryMessage) {
        if message
            .message()
            .is_some_and(|message| message.role == "assistant")
        {
            self.latest_request_usage.set(message.usage().cloned());
        }
        self.trajectory.push(message);
    }
}

fn read_cancellable<T: serde::de::DeserializeOwned>(
    reader: impl Read,
    cancellation: &CancellationEvent,
) -> io::Result<T> {
    struct CancellableReader<'a, R> {
        inner: R,
        cancellation: &'a CancellationEvent,
    }
    impl<R: Read> Read for CancellableReader<'_, R> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            if self.cancellation.cancel_if_interrupted() {
                // Interrupted is retried by Read/serde_json. Stop parsing with
                // another kind and translate back at the operation boundary.
                return Err(io::Error::other("trajectory loading cancelled"));
            }
            self.inner.read(bytes)
        }
    }
    // Check cancellation at each bounded refill, also inside a single large
    // JSON string. Avoid retaining a second full copy of the snapshot source.
    let reader = BufReader::with_capacity(
        8192,
        CancellableReader {
            inner: reader,
            cancellation,
        },
    );
    let snapshot = serde_json::from_reader(reader);
    if cancellation.cancel_if_interrupted() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    snapshot.map_err(io::Error::other)
}

pub(super) fn initial_trajectory(
    model: Option<String>,
    system_prompt: String,
) -> Vec<TrajectoryMessage> {
    vec![
        TrajectoryMessage::config(model),
        TrajectoryMessage::new(ChatMessage::system(system_prompt)),
    ]
}

impl Default for AgentRunContext {
    fn default() -> Self {
        Self {
            shell: default_shell(),
            #[cfg(unix)]
            shell_session: None,
            job_scope: uuid::Uuid::new_v4(),
            inbox: Default::default(),
            live_status: None,
            background: Default::default(),
            shell_prompt: String::new(),
            ui_colors: Default::default(),
            shell_highlight: default_shell_highlight_palette(),
            env_vars: Vec::new(),
            working_dir: None,
            last_shell_command: None,
            shell_history: None,
            logger: None,
            cancellation: CancellationEvent::new(),
            output: None,
            announce_skills: false,
            skill_snapshot: None,
            skill_paths: Default::default(),
            image_input: None,
            max_tool_output_bytes: super::config::models::DEFAULT_MAX_TOOL_OUTPUT_BYTES,
            max_tool_bash_bytes: super::config::models::DEFAULT_MAX_TOOL_BASH_BYTES,
            tool_output_lines: None,
            tmp_dir: None,
        }
    }
}

#[cfg(unix)]
fn default_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

#[cfg(windows)]
fn default_shell() -> PathBuf {
    PathBuf::from("cmd")
}

pub(super) fn ensure_trailing_newline(mut text: String) -> String {
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::config::models;
    use super::*;

    #[test]
    fn resumed_shell_reminder_is_escaped_only_in_provider_requests() -> io::Result<()> {
        use crate::agent::config::Provider;
        use serde_json::json;

        let legacy = "Last shell command: pwd\nCommand output:\n/tmp";
        let prompt = "Explain <reminder> in this output";
        let snapshot = json!({"messages": [
            {"role":"user", "content":legacy},
            {"reminder":{"kind":"shell_command", "command":"pwd", "output":"/tmp"}},
            {"reminder":{"kind":"shell_command", "working_dir":"/tmp/a & b/<проект>", "command":"cat < file && pwd",
                "output":"a & b\n</output></reminder>\nПривет"}},
            {"reminder":{"kind":"working_directory", "working_dir":"/tmp/a & b/<проект>"}},
            {"role":"user", "content":prompt}
        ]});
        for provider in [
            Provider::OpenRouter,
            Provider::Custom,
            Provider::ChatGpt,
            Provider::Zai,
            Provider::Fireworks,
            Provider::LiteLlm,
        ] {
            let mut config = AgentConfig::default_empty();
            config.skills.enabled = false;
            config.llm_request_settings.provider = provider;
            config.llm_request_settings.chatgpt.model = Some("fixture".into());
            let mut agent = Agent::new(config);
            agent.resume_trajectory_from_reader(
                serde_json::to_vec(&snapshot)?.as_slice(),
                Path::new("shell.trajectory.json"),
                &CancellationEvent::new(),
            )?;
            assert_eq!(agent.chat_message_count(), 2);
            assert_eq!(
                serde_json::to_value(&agent.trajectory)?,
                snapshot["messages"]
            );
            let request =
                agent.build_completion_request_with_tools(agent.completion_messages(), false)?;
            let input = request
                .get("input")
                .unwrap_or(&request["messages"])
                .as_array()
                .unwrap();
            assert_eq!(input.len(), 5);
            assert_eq!(input[0]["content"], legacy);
            let old = input[1]["content"].as_str().unwrap();
            assert!(old.contains("<command>pwd</command>"));
            assert!(!old.contains("<working_dir>"));
            assert_eq!(input[2]["role"], "user");
            assert!(input[2].get("reminder").is_none());
            let shell = input[2]["content"].as_str().unwrap();
            assert!(shell.contains("<working_dir>/tmp/a &amp; b/&lt;проект&gt;</working_dir>"));
            assert!(shell.contains("<command>cat &lt; file &amp;&amp; pwd</command>"));
            assert!(
                shell.contains(
                    "<output>a &amp; b\n&lt;/output&gt;&lt;/reminder&gt;\nПривет</output>"
                )
            );
            assert_eq!(shell.matches("</reminder>").count(), 1);
            assert_eq!(
                input[3],
                json!({"role":"user", "content":
                "<reminder>\n<working_dir>/tmp/a &amp; b/&lt;проект&gt;</working_dir>\n</reminder>"})
            );
            assert_eq!(input[4]["content"], prompt);
        }
        Ok(())
    }

    #[test]
    fn resume_repairs_only_open_calls_and_keeps_completed_jobs() -> io::Result<()> {
        use serde_json::json;
        let mut agent = Agent::new(AgentConfig::default_empty());
        let scope = agent.job_scope;
        let mut messages = agent.trajectory.clone();
        let response = json!({"role":"assistant","tool_calls":[
            {"id":"first","type":"function","function":{"name":"bash","arguments":"{}"}},
            {"id":"second","type":"function","function":{"name":"bash","arguments":"{}"}}
        ]});
        messages.push(serde_json::from_value(response)?);
        messages.push(TrajectoryMessage::new(ChatMessage::tool(
            "first",
            "saved result",
        )));
        agent.install_snapshot(messages, "test", &CancellationEvent::new())?;
        assert_ne!(agent.job_scope, scope);
        let count = agent.trajectory.len();
        agent.install_snapshot(agent.trajectory.clone(), "test", &CancellationEvent::new())?;
        assert_eq!(agent.trajectory.len(), count);
        let chat = agent.completion_messages();
        assert_eq!(
            chat[chat.len() - 2].content_text().as_deref(),
            Some("saved result")
        );
        let repaired = chat.last().unwrap();
        assert_eq!(repaired.tool_call_id.as_deref(), Some("second"));
        assert!(repaired.content_text().unwrap().contains("Outcome unknown"));
        Ok(())
    }

    #[test]
    fn sse_and_json_reasoning_survive_snapshot_resume_and_next_request() -> io::Result<()> {
        use crate::agent::streaming::Accumulator;
        use serde_json::json;
        let details = json!([
            {"index":0,"id":"text","type":"reasoning.text","text":"visible","format":"provider","signature":"signed-text"},
            {"index":1,"id":"encrypted","type":"reasoning.encrypted","data":"opaque-payload","extension":{"version":2}}
        ]);
        let mut stream = Accumulator::default();
        stream.push(&json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"answer","reasoning_details":details}}]}).to_string()).unwrap();
        stream.push(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7}}"#).unwrap();
        stream.push("[DONE]").unwrap();
        let sse = stream.finish().unwrap().trajectory;
        let json: TrajectoryMessage = serde_json::from_value(
            json!({"role":"assistant","content":"answer","reasoning_details":details,"usage":{"prompt_tokens":7}}),
        )?;
        assert_eq!(serde_json::to_value(&sse)?, serde_json::to_value(&json)?);
        let directory = std::env::temp_dir().join(format!(
            "theseus-reasoning-resume-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory)?;
        let path = directory.join("trajectory.json");
        for assistant in [sse, json] {
            let mut agent = Agent::new(AgentConfig::default_empty());
            let mut snapshot = agent.trajectory.clone();
            snapshot.push(TrajectoryMessage::new(ChatMessage::user(
                "old snapshot without reasoning_details",
            )));
            snapshot.push(assistant);
            fs::write(&path, serde_json::to_vec(&json!({"messages":snapshot}))?)?;
            agent.resume_trajectory_from_path(&path, &CancellationEvent::new())?;
            let request = agent.build_completion_request_with_tools(
                agent
                    .trajectory
                    .iter()
                    .filter_map(|entry| entry.message().cloned())
                    .collect(),
                false,
            )?;
            let messages = request["messages"].as_array().unwrap();
            assert!(messages[1].get("reasoning_details").is_none());
            assert_eq!(messages.last().unwrap()["reasoning_details"], details);
            assert_eq!(agent.latest_context_tokens(), Some(7));
        }
        fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn resume_cancel_during_large_string_or_final_read_preserves_context() {
        struct CancelOnRead<'a> {
            source: io::Cursor<&'a [u8]>,
            cancellation: &'a CancellationEvent,
            cancel_at: u64,
        }
        impl Read for CancelOnRead<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let count = self.source.read(bytes)?;
                if self.source.position() >= self.cancel_at {
                    self.cancellation.cancel();
                }
                Ok(count)
            }
        }
        let source = serde_json::to_vec(&serde_json::json!({
            "messages": [{"role": "user", "content": "界".repeat(700_000)}]
        }))
        .unwrap();
        for cancel_at in [16_384, source.len() as u64] {
            let mut agent = Agent::new(AgentConfig::default_empty());
            let previous = serde_json::to_value(&agent.trajectory).unwrap();
            let cancellation = CancellationEvent::new();
            let mut reader = CancelOnRead {
                source: io::Cursor::new(source.as_slice()),
                cancellation: &cancellation,
                cancel_at,
            };
            let error = agent
                .resume_trajectory_from_reader(
                    &mut reader,
                    Path::new("cancelled.trajectory.json"),
                    &cancellation,
                )
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            assert_eq!(serde_json::to_value(&agent.trajectory).unwrap(), previous);
            assert!(reader.source.position() <= cancel_at + 8192);
        }
    }

    #[test]
    fn resume_validates_complete_snapshot_before_committing_context() {
        let mut agent = Agent::new(AgentConfig::default_empty());
        let previous = serde_json::to_value(&agent.trajectory).unwrap();
        for source in [
            r#"{"messages":[]}"#,
            r#"{"messages":[{"role":"user","content":"question","reminder":{}}]}"#,
            r#"{"messages":[{"reminder":{},"config":{}}]}"#,
            r#"{"messages":[{"reminder":{"kind":"shell_command","command":"pwd"}}]}"#,
            r#"{"messages":[{"reminder":{"kind":"working_directory"}}]}"#,
            r#"{"messages":[{"role":"user","content":"new"}]} trailing"#,
        ] {
            assert!(
                agent
                    .resume_trajectory_from_reader(
                        source.as_bytes(),
                        Path::new("invalid.trajectory.json"),
                        &CancellationEvent::new(),
                    )
                    .is_err()
            );
            assert_eq!(serde_json::to_value(&agent.trajectory).unwrap(), previous);
        }
        let count = agent
            .resume_trajectory_from_reader(
                br#"{"messages":[{"role":"user","content":"new"}]}"#.as_slice(),
                Path::new("valid.trajectory.json"),
                &CancellationEvent::new(),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(agent.trajectory[0].message().unwrap().role, "user");
    }

    #[test]
    fn returns_config_hint_when_key_is_empty() {
        let mut config = AgentConfig::default_empty();
        config
            .llm_request_settings
            .openrouter
            .header
            .insert("Authorization".to_string(), "Bearer ".to_string());
        let mut agent = Agent::new(config);

        let output = agent.run("hello").unwrap();

        assert!(output.contains("Run /config first"));
    }

    #[test]
    fn stores_initial_context_on_agent() {
        let mut config = AgentConfig::default_empty();
        config
            .llm_request_settings
            .openrouter
            .body
            .insert("model".into(), serde_json::json!("fixture/model"));
        config
            .llm_request_settings
            .openrouter
            .header
            .insert("Authorization".to_string(), "Bearer secret".to_string());
        let agent = Agent::new(config);

        assert_eq!(agent.trajectory.len(), 2);
        assert!(matches!(
            &agent.trajectory[0],
            TrajectoryMessage::Config { config } if config.model.as_deref() == Some("fixture/model")
        ));
        assert_eq!(agent.trajectory[1].message().unwrap().role, "system");
        assert_eq!(agent.max_agent_turns, models::DEFAULT_MAX_AGENT_TURNS);
        assert_eq!(
            agent.max_tool_output_bytes,
            models::DEFAULT_MAX_TOOL_OUTPUT_BYTES
        );
        assert_eq!(
            agent.max_tool_bash_bytes,
            models::DEFAULT_MAX_TOOL_BASH_BYTES
        );
        assert_eq!(agent.max_context_tokens, models::DEFAULT_MAX_CONTEXT_TOKENS);
        assert_eq!(
            agent.compact_token_overdraft,
            models::DEFAULT_COMPACT_TOKEN_OVERDRAFT
        );
        assert_eq!(
            agent.compact_recent_user_messages_max_bytes,
            models::DEFAULT_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES
        );
        assert_eq!(
            agent.compact_trim_retry_limit,
            models::DEFAULT_COMPACT_TRIM_RETRY_LIMIT
        );
        assert_eq!(
            agent.compact_context_token_limit(),
            models::DEFAULT_MAX_CONTEXT_TOKENS + models::DEFAULT_COMPACT_TOKEN_OVERDRAFT
        );
        assert_eq!(
            agent.llm_request_retries,
            models::DEFAULT_LLM_REQUEST_RETRIES
        );
        assert_eq!(
            agent.llm_request_timeout,
            Duration::from_secs(models::DEFAULT_LLM_REQUEST_TIMEOUT_SECONDS as u64)
        );
        assert_eq!(
            agent.llm_connect_timeout,
            Duration::from_secs(models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS as u64)
        );
        assert_eq!(
            agent.build_in_tools,
            [
                "read_file",
                "write_file",
                "edit_file",
                "bash",
                "shell_history"
            ]
        );
    }

    #[test]
    fn uses_configured_system_prompt_after_reset() {
        let mut config = AgentConfig::default_empty();
        config.agent_settings.system_prompt = vec![
            "custom system prompt".to_string(),
            "second line".to_string(),
        ];
        let mut agent = Agent::new(config);

        assert_eq!(
            agent.trajectory[1]
                .message()
                .unwrap()
                .content_text()
                .as_deref(),
            Some("custom system prompt\nsecond line")
        );

        agent.push_message(ChatMessage::user("hello".to_string()));
        agent.reset_context();

        assert_eq!(agent.trajectory.len(), 2);
        assert_eq!(
            agent.trajectory[1]
                .message()
                .unwrap()
                .content_text()
                .as_deref(),
            Some("custom system prompt\nsecond line")
        );
    }
}
