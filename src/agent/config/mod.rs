use std::{collections::BTreeMap, path::PathBuf};

use serde_json::{Map, Value, json};

use crate::input::ShellHighlightPalette;
use crate::terminal_renderer::TerminalColor;
mod jsonc;
mod migration;
mod palette;
pub(crate) mod themes;
use migration::normalize;
mod key_provider;
pub(crate) mod model_catalog;
pub(crate) mod models;
mod store;
pub(crate) use jsonc::{config_input, jsonc_parse_options};
pub(crate) use key_provider::{KeyProvider, litellm_base_url, provider_url};
pub(crate) use store::{ConfigUpdate, default_config_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    pub workspace_settings: WorkspaceSettings,
    pub palette: palette::Palette,
    pub history_settings: crate::common::shell_history::HistorySettings,
    pub logging_settings: crate::logging::LoggingSettings,
    pub agent_settings: AgentSettings,
    pub shell_settings: ShellSettings,
    pub llm_request_settings: LlmRequestSettings,
    pub skills: SkillsSettings,
    pub web_search: WebSearchSettings,
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsSettings {
    pub enabled: bool,
    pub project_dirs: Vec<PathBuf>,
    pub global_dirs: Vec<PathBuf>,
    pub search_parents: bool,
    pub max_depth: usize,
}

impl Default for SkillsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            project_dirs: vec![".agents/skills".into()],
            global_dirs: vec!["$WORKSPACE/skills".into()],
            search_parents: false,
            max_depth: 1,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct WebSearchSettings {
    pub tavily_api_key: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

impl WebSearchSettings {
    pub fn api_key(&self) -> Option<&str> {
        let key = self.tavily_api_key.trim();
        (!self.disabled && !key.is_empty()).then_some(key)
    }
}

impl std::fmt::Debug for WebSearchSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchSettings")
            .field("enabled", &self.api_key().is_some())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettings {
    pub max_turns: usize,
    pub max_tool_output_bytes: usize,
    pub max_tool_bash_bytes: usize,
    pub max_context_tokens: usize,
    pub auto_compact: bool,
    pub compact_token_overdraft: usize,
    pub compact_recent_user_messages_max_bytes: usize,
    pub compact_trim_retry_limit: usize,
    pub tmp_files_ttl_min: usize,
    pub build_in_tools: Vec<String>,
    pub image_input: ImageInputSettings,
    pub system_prompt: Vec<String>,
    pub compact_prompt: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInputSettings {
    pub max_width: usize,
    pub max_height: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSettings {
    pub appearance: themes::Appearance,
    pub autosuggestions: bool,
    pub save_command_output: bool,
    pub message_backgrounds: bool,
    pub message_palette: MessagePalette,
    pub tool_output_lines: Option<usize>,
    pub prompt: PromptSettings,
    pub completion: CompletionSettings,
    pub shell_highlight: ShellHighlightPalette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePalette {
    pub user: Option<TerminalColor>,
    pub tool_call: Option<TerminalColor>,
    pub tool_output: Option<TerminalColor>,
    pub llm_content: Option<TerminalColor>,
    pub llm_reasoning: Option<TerminalColor>,
}

impl Default for MessagePalette {
    fn default() -> Self {
        Self {
            user: None,
            tool_call: Some(palette::PALE_ORANGE),
            tool_output: Some(palette::PALE_BLUE),
            llm_content: Some(palette::PALE_GREEN),
            llm_reasoning: Some(palette::PALE_GREEN),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptSettings {
    pub show_route: bool,
    pub show_workspace: bool,
    pub git_branch: bool,
    pub git_dirty: bool,
    pub exit_code: bool,
    pub duration: bool,
    pub duration_threshold_ms: u64,
}

impl Default for PromptSettings {
    fn default() -> Self {
        Self {
            show_route: true,
            show_workspace: true,
            git_branch: false,
            git_dirty: false,
            exit_code: false,
            duration: false,
            duration_threshold_ms: 3000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompletionSettings {
    pub enabled: bool,
    pub builtin_specs: bool,
    pub docker: bool,
    pub kubectl: bool,
    pub spec_dirs: Vec<std::path::PathBuf>,
    pub max_visible_items: usize,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            builtin_specs: true,
            docker: false,
            kubectl: false,
            spec_dirs: vec!["$WORKSPACE/completions".into()],
            max_visible_items: 8,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    OpenRouter,
    ChatGpt,
    Zai,
    Fireworks,
    LiteLlm,
    Custom,
}

impl Provider {
    pub(crate) const ALL: [Self; 6] = [
        Self::OpenRouter,
        Self::Custom,
        Self::ChatGpt,
        Self::Zai,
        Self::Fireworks,
        Self::LiteLlm,
    ];

    pub(crate) fn section(self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::Custom => "custom",
            Self::ChatGpt => "chatgpt",
            Self::Zai => "zai",
            Self::Fireworks => "fireworks",
            Self::LiteLlm => "litellm",
        }
    }

    pub(crate) fn defaults(self) -> RequestSettings {
        match self {
            Self::OpenRouter => RequestSettings::openrouter_defaults(),
            Self::Custom => RequestSettings::custom_defaults(),
            Self::ChatGpt => RequestSettings::chatgpt_defaults(),
            Self::Zai => KeyProvider::Zai.defaults(),
            Self::Fireworks => KeyProvider::Fireworks.defaults(),
            Self::LiteLlm => KeyProvider::LiteLlm.defaults(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmRequestSettings {
    pub provider: Provider,
    pub openrouter: RequestSettings,
    pub custom: RequestSettings,
    pub chatgpt: RequestSettings,
    pub zai: RequestSettings,
    pub fireworks: RequestSettings,
    pub litellm: RequestSettings,
    // The picker can use defaults for absent providers without adding them on save.
    omitted: Vec<Provider>,
}

impl serde::Serialize for LlmRequestSettings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", &self.provider)?;
        for provider in Provider::ALL {
            let section = self.get(provider);
            if provider != self.provider
                && self.omitted.contains(&provider)
                && section == &provider.defaults()
            {
                continue;
            }
            map.serialize_entry(provider.section(), section)?;
        }
        map.end()
    }
}

// Match ergonomics return a reference, a mutable reference or the owned
// section depending on how the caller passes the settings.
macro_rules! request_section {
    ($settings:expr, $provider:expr) => {
        match ($provider, $settings) {
            (Provider::OpenRouter, Self { openrouter, .. }) => openrouter,
            (Provider::Custom, Self { custom, .. }) => custom,
            (Provider::ChatGpt, Self { chatgpt, .. }) => chatgpt,
            (Provider::Zai, Self { zai, .. }) => zai,
            (Provider::Fireworks, Self { fireworks, .. }) => fireworks,
            (Provider::LiteLlm, Self { litellm, .. }) => litellm,
        }
    };
}

impl LlmRequestSettings {
    pub fn get(&self, provider: Provider) -> &RequestSettings {
        request_section!(self, provider)
    }

    pub fn get_mut(&mut self, provider: Provider) -> &mut RequestSettings {
        request_section!(self, provider)
    }

    pub fn active(&self) -> &RequestSettings {
        self.get(self.provider)
    }

    pub(super) fn into_active(self) -> RequestSettings {
        request_section!(self, self.provider)
    }

    pub(crate) fn saved_model(&self, provider: Provider) -> Option<&str> {
        let settings = self.get(provider);
        settings.model().filter(|model| {
            provider != Provider::Fireworks
                || KeyProvider::Fireworks.accepts_model(settings.api_key(), model)
        })
    }

    pub(crate) fn active_model(&self) -> Option<&str> {
        self.saved_model(self.provider)
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct RequestSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub models_url: String,
    pub image_input: bool,
    pub base_url: String,
    pub retries: usize,
    pub connect_timeout_seconds: usize,
    pub request_timeout_seconds: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout_seconds: Option<usize>,
    pub body: Map<String, Value>,
    pub header: BTreeMap<String, String>,
}

impl std::fmt::Debug for RequestSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestSettings").finish_non_exhaustive()
    }
}

impl RequestSettings {
    fn template(base_url: &str) -> Self {
        Self {
            account: None,
            models_url: String::new(),
            image_input: false,
            base_url: base_url.into(),
            retries: models::DEFAULT_LLM_REQUEST_RETRIES,
            request_timeout_seconds: models::DEFAULT_LLM_REQUEST_TIMEOUT_SECONDS,
            connect_timeout_seconds: models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS,
            stream_idle_timeout_seconds: Some(models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS),
            body: Map::from_iter([("model".into(), json!("")), ("stream".into(), json!(true))]),
            header: BTreeMap::new(),
        }
    }

    fn with_bearer(base_url: &str) -> Self {
        let mut template = Self::template(base_url);
        template
            .header
            .insert("Authorization".into(), String::new());
        template
            .header
            .insert("Content-Type".into(), "application/json".into());
        template
    }

    fn openrouter_defaults() -> Self {
        let mut template = Self::with_bearer(models::DEFAULT_BASE_URL);
        template.body.extend([
            ("tool_choice".into(), json!("auto")),
            ("parallel_tool_calls".into(), json!(true)),
            ("include_reasoning".into(), json!(true)),
            (
                "max_tokens".into(),
                json!(models::DEFAULT_MAX_COMPLETION_TOKENS),
            ),
        ]);
        template
    }

    fn chatgpt_defaults() -> Self {
        let mut template = Self::template(models::CHATGPT_RESPONSES_URL);
        template
            .header
            .insert("Content-Type".into(), "application/json".into());
        template.body.extend([
            ("store".into(), json!(false)),
            ("include".into(), json!(["reasoning.encrypted_content"])),
        ]);
        template
    }

    pub(crate) fn api_key(&self) -> &str {
        self.header
            .get("Authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default()
    }

    pub(crate) fn custom_defaults() -> Self {
        let mut template = Self::template("");
        template
            .body
            .insert("stream_options".into(), json!({"include_usage": null}));
        template
    }

    pub(crate) fn model(&self) -> Option<&str> {
        self.body
            .get("model")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
    }
}

pub(crate) fn validate_chatgpt_template(
    body: &Map<String, Value>,
    header: &BTreeMap<String, String>,
) -> std::io::Result<()> {
    let invalid = |msg| std::io::Error::new(std::io::ErrorKind::InvalidData, msg);
    if header.keys().any(|name| {
        ["Authorization", "Host", "Proxy-Authorization", "Cookie"]
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
    }) {
        return Err(invalid(
            "llm_request_settings.chatgpt.header cannot override authentication or Host",
        ));
    }
    if !body.get("model").is_some_and(Value::is_string)
        || body.get("stream") != Some(&Value::Bool(true))
        || body.get("store") != Some(&Value::Bool(false))
        || !body
            .get("include")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|v| v == "reasoning.encrypted_content"))
    {
        return Err(invalid(
            "llm_request_settings.chatgpt.body requires a model string, stream: true, store: false and reasoning.encrypted_content in include",
        ));
    }
    Ok(())
}

pub(crate) fn has_authorization(header: &BTreeMap<String, String>) -> bool {
    header.get("Authorization").is_some_and(|value| {
        let value = value.trim();
        !value.is_empty()
            && value
                .strip_prefix("Bearer")
                .is_none_or(|token| !token.trim().is_empty())
    })
}

pub(crate) fn validate_stream_settings(
    body: &Map<String, Value>,
    idle: Option<usize>,
) -> std::io::Result<bool> {
    let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let stream = match body.get("stream") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(invalid("body.stream must be a boolean"));
        }
    };
    if stream && body.get("n").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err(invalid("Streaming supports exactly one choice (n = 1)"));
    }
    if idle == Some(0) {
        return Err(invalid("stream_idle_timeout_seconds must be positive"));
    }
    Ok(stream)
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub enabled: bool,
    pub transport: McpTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub tools: Vec<String>,
    pub timeout_seconds: usize,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("enabled", &self.enabled)
            .field("transport", &self.transport)
            .field("env_keys", &self.env.keys())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    Stdio,
    StreamableHttp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigInit {
    pub config: AgentConfig,
    pub path: PathBuf,
    pub created: bool,
}

impl AgentConfig {
    pub(crate) fn shell_history_enabled(&self) -> bool {
        self.agent_settings
            .build_in_tools
            .iter()
            .any(|tool| tool == "shell_history")
    }

    pub(crate) fn default_empty() -> Self {
        Self {
            palette: Default::default(),
            workspace_settings: Default::default(),
            history_settings: Default::default(),
            logging_settings: Default::default(),
            agent_settings: AgentSettings {
                max_turns: models::DEFAULT_MAX_AGENT_TURNS,
                max_tool_output_bytes: models::DEFAULT_MAX_TOOL_OUTPUT_BYTES,
                max_tool_bash_bytes: models::DEFAULT_MAX_TOOL_BASH_BYTES,
                max_context_tokens: models::DEFAULT_MAX_CONTEXT_TOKENS,
                auto_compact: true,
                compact_token_overdraft: models::DEFAULT_COMPACT_TOKEN_OVERDRAFT,
                compact_recent_user_messages_max_bytes:
                    models::DEFAULT_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES,
                compact_trim_retry_limit: models::DEFAULT_COMPACT_TRIM_RETRY_LIMIT,
                tmp_files_ttl_min: models::DEFAULT_TMP_FILES_TTL_MIN,
                build_in_tools: super::tools::built_in_tool_names(),
                image_input: ImageInputSettings::default(),
                system_prompt: default_system_prompt(),
                compact_prompt: default_compact_prompt(),
            },
            // Only newly generated configs opt into a line limit.
            shell_settings: ShellSettings {
                tool_output_lines: Some(5),
                ..ShellSettings::default()
            },
            llm_request_settings: LlmRequestSettings {
                omitted: Vec::new(),
                provider: Provider::OpenRouter,
                chatgpt: RequestSettings::chatgpt_defaults(),
                zai: KeyProvider::Zai.defaults(),
                fireworks: KeyProvider::Fireworks.defaults(),
                litellm: KeyProvider::LiteLlm.defaults(),
                custom: RequestSettings::custom_defaults(),
                openrouter: RequestSettings::openrouter_defaults(),
            },
            skills: Default::default(),
            web_search: WebSearchSettings::default(),
            mcp_servers: BTreeMap::new(),
        }
    }
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            appearance: Default::default(),
            autosuggestions: true,
            save_command_output: true,
            message_backgrounds: true,
            message_palette: MessagePalette::default(),
            tool_output_lines: None,
            prompt: PromptSettings::default(),
            completion: CompletionSettings::default(),
            shell_highlight: palette::default_highlights(),
        }
    }
}

impl Default for ImageInputSettings {
    fn default() -> Self {
        Self {
            max_width: 640,
            max_height: 640,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceSettings {
    pub env: BTreeMap<String, String>,
}

impl std::fmt::Debug for WorkspaceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceSettings")
            .field("env_keys", &self.env.keys())
            .finish()
    }
}

pub(super) fn default_system_prompt() -> Vec<String> {
    [
        "You are an autonomous coding agent running inside the theseus shell.",
        "Use tools when you need local context or need to make a change.",
        "Prefer small, explicit steps. After tool use, explain the result plainly.",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

pub(super) fn default_compact_prompt() -> Vec<String> {
    [
        "You are performing a CONTEXT CHECKPOINT COMPACTION.",
        "Create a concise handoff summary for the same coding agent that will continue this session.",
        "",
        "Include:",
        "- current user goal and active task;",
        "- repository and files touched;",
        "- environment details relevant to the task: OS, shell, working directory, toolchain, commands run, logs/trajectory paths, config values, and any external files referenced;",
        "- code context in enough detail to continue without rereading everything: modules, functions, structs/enums, data flow, contracts, invariants, and important line-level references when known;",
        "- implemented changes and key decisions;",
        "- constraints, user preferences, and rejected approaches;",
        "- current test/build status;",
        "- unresolved blockers, risks, and exact next steps;",
        "- important paths, commands, config values, or error messages needed to continue.",
        "",
        "Do not invent results. If something is unknown, say so.",
        "Keep the summary structured and compact.",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, env, fs};

    use serde_json::json;

    use crate::input::ShellHighlightStyle;

    use super::{
        AgentConfig, AgentSettings, ImageInputSettings, KeyProvider, LlmRequestSettings,
        McpServerConfig, McpTransport, Provider, RequestSettings, ShellSettings, WebSearchSettings,
        default_compact_prompt, default_system_prompt, models,
    };

    #[test]
    fn provider_accessors_select_only_the_corresponding_json_section() {
        let mut settings = AgentConfig::default_empty().llm_request_settings;
        for provider in Provider::ALL {
            let name = json!(provider);
            settings
                .get_mut(provider)
                .body
                .insert("model".into(), name.clone());
            assert_eq!(settings.provider, Provider::OpenRouter);
            assert_eq!(
                json!(&settings)[name.as_str().unwrap()]["body"]["model"],
                name
            );
        }
        for provider in Provider::ALL {
            settings.provider = provider;
            let name = json!(provider);
            assert_eq!(settings.active_model(), name.as_str());
            assert!(std::ptr::eq(settings.active(), settings.get(provider)));
            assert_eq!(&settings.clone().into_active(), settings.active());
        }
    }

    #[test]
    fn saved_model_checks_fire_pass_even_when_fireworks_is_inactive() {
        let mut settings = AgentConfig::default_empty().llm_request_settings;
        settings
            .fireworks
            .header
            .insert("Authorization".into(), "Bearer fpk_test".into());
        settings
            .fireworks
            .body
            .insert("model".into(), json!("accounts/fireworks/models/test"));
        assert_eq!(settings.saved_model(Provider::Fireworks), None);
        settings.provider = Provider::Fireworks;
        assert_eq!(settings.active_model(), None);
        let router = "accounts/fireworks/routers/test";
        settings
            .fireworks
            .body
            .insert("model".into(), json!(router));
        assert_eq!(settings.active_model(), Some(router));
    }

    #[test]
    fn streaming_defaults_and_legacy_settings_round_trip_with_opaque_body_options() {
        let defaults = AgentConfig::default_empty();
        let parsed = AgentConfig::from_jsonc(&defaults.to_jsonc()).unwrap();
        assert_eq!(parsed, defaults);
        assert_eq!(
            parsed
                .llm_request_settings
                .openrouter
                .stream_idle_timeout_seconds,
            Some(models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS)
        );
        assert!(
            super::validate_stream_settings(&parsed.llm_request_settings.openrouter.body, None)
                .unwrap()
        );
        for stream in [None, Some(json!(false))] {
            let mut legacy = defaults.clone();
            legacy
                .llm_request_settings
                .openrouter
                .stream_idle_timeout_seconds = None;
            legacy.llm_request_settings.openrouter.body.remove("stream");
            if let Some(stream) = stream {
                legacy
                    .llm_request_settings
                    .openrouter
                    .body
                    .insert("stream".into(), stream);
            }
            let parsed = AgentConfig::from_jsonc(&legacy.to_jsonc()).unwrap();
            assert_eq!(parsed, legacy);
            assert!(
                !super::validate_stream_settings(
                    &parsed.llm_request_settings.openrouter.body,
                    None
                )
                .unwrap()
            );
            assert_eq!(
                crate::agent::Agent::new(parsed).stream_idle_timeout,
                std::time::Duration::from_secs(models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS as u64)
            );
        }
        let mut config = defaults;
        config
            .llm_request_settings
            .openrouter
            .stream_idle_timeout_seconds = Some(17);
        config
            .llm_request_settings
            .openrouter
            .body
            .insert("stream".into(), json!(true));
        config
            .llm_request_settings
            .openrouter
            .body
            .insert("stream_options".into(), json!({"include_usage":true}));
        let parsed = AgentConfig::from_jsonc(&config.to_jsonc()).unwrap();
        assert_eq!(parsed, config);
        assert_eq!(
            crate::agent::Agent::new(parsed).stream_idle_timeout,
            std::time::Duration::from_secs(17)
        );
    }

    #[test]
    fn streaming_settings_reject_invalid_types_choices_and_idle_timeout() {
        for value in [json!(0), json!(2), json!("1"), json!(null)] {
            let mut config = AgentConfig::default_empty();
            config
                .llm_request_settings
                .openrouter
                .body
                .insert("stream".into(), json!(true));
            config
                .llm_request_settings
                .openrouter
                .body
                .insert("n".into(), value);
            assert!(AgentConfig::from_jsonc(&config.to_jsonc()).is_err());
        }
        let mut config = AgentConfig::default_empty();
        config
            .llm_request_settings
            .openrouter
            .body
            .insert("stream".into(), json!("true"));
        assert!(AgentConfig::from_jsonc(&config.to_jsonc()).is_err());
        config
            .llm_request_settings
            .openrouter
            .body
            .insert("stream".into(), json!(false));
        config
            .llm_request_settings
            .openrouter
            .stream_idle_timeout_seconds = Some(0);
        assert!(AgentConfig::from_jsonc(&config.to_jsonc()).is_err());
    }

    #[test]
    fn creates_default_config_file() {
        let path = env::temp_dir().join(format!(
            "theseus-config-create-{}.jsonc",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        let init = AgentConfig::load_or_create_at(&path).unwrap();

        assert!(init.created);
        assert!(init.config.shell_settings.save_command_output);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""save_command_output": true"#)
        );
        assert_eq!(
            init.config.llm_request_settings.openrouter.base_url,
            models::DEFAULT_BASE_URL
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("model"),
            Some(&json!(""))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("stream"),
            Some(&json!(true))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("tool_choice"),
            Some(&json!("auto"))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("parallel_tool_calls"),
            Some(&json!(true))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("include_reasoning"),
            Some(&json!(true))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .body
                .get("max_tokens"),
            Some(&json!(models::DEFAULT_MAX_COMPLETION_TOKENS))
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .header
                .get("Authorization"),
            Some(&String::new())
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .header
                .get("Content-Type"),
            Some(&"application/json".to_string())
        );
        assert_eq!(
            init.config.agent_settings.max_turns,
            models::DEFAULT_MAX_AGENT_TURNS
        );
        assert_eq!(
            init.config.agent_settings.max_tool_output_bytes,
            models::DEFAULT_MAX_TOOL_OUTPUT_BYTES
        );
        assert_eq!(
            init.config.agent_settings.max_tool_bash_bytes,
            models::DEFAULT_MAX_TOOL_BASH_BYTES
        );
        assert_eq!(
            init.config.agent_settings.max_context_tokens,
            models::DEFAULT_MAX_CONTEXT_TOKENS
        );
        assert_eq!(
            init.config.agent_settings.compact_token_overdraft,
            models::DEFAULT_COMPACT_TOKEN_OVERDRAFT
        );
        assert_eq!(
            init.config
                .agent_settings
                .compact_recent_user_messages_max_bytes,
            models::DEFAULT_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES
        );
        assert_eq!(
            init.config.agent_settings.compact_trim_retry_limit,
            models::DEFAULT_COMPACT_TRIM_RETRY_LIMIT
        );
        assert_eq!(init.config.logging_settings.max_trajectories, 100);
        assert_eq!(
            init.config.agent_settings.tmp_files_ttl_min,
            models::DEFAULT_TMP_FILES_TTL_MIN
        );
        assert_eq!(
            init.config.agent_settings.build_in_tools,
            [
                "read_file",
                "write_file",
                "edit_file",
                "bash",
                "shell_history"
            ]
        );
        assert_eq!(
            init.config.agent_settings.image_input,
            ImageInputSettings::default()
        );
        assert_eq!(
            init.config.agent_settings.system_prompt,
            default_system_prompt()
        );
        assert_eq!(
            init.config.agent_settings.compact_prompt,
            default_compact_prompt()
        );
        assert_eq!(
            init.config.shell_settings,
            ShellSettings {
                tool_output_lines: Some(5),
                ..ShellSettings::default()
            }
        );
        assert_eq!(
            init.config.shell_settings.shell_highlight.get("command"),
            Some(&None)
        );
        assert_eq!(
            init.config.llm_request_settings.openrouter.retries,
            models::DEFAULT_LLM_REQUEST_RETRIES
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .request_timeout_seconds,
            models::DEFAULT_LLM_REQUEST_TIMEOUT_SECONDS
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .connect_timeout_seconds,
            models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS
        );
        assert_eq!(
            init.config
                .llm_request_settings
                .openrouter
                .stream_idle_timeout_seconds,
            Some(models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS)
        );
        assert!(init.config.web_search.api_key().is_none());
        assert!(init.config.mcp_servers.is_empty());
        assert!(path.exists());

        let loaded = AgentConfig::load_or_create_at(&path).unwrap();
        assert!(!loaded.created);
        assert_eq!(loaded.config, init.config);

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"stream_idle_timeout_seconds\": 60"));
        assert_field_order(
            &text,
            &[
                "\"llm_request_settings\"",
                "\"agent_settings\"",
                "\"shell_settings\"",
                "\"web_search\"",
                "\"tavily_api_key\"",
                "\"mcp_servers\"",
            ],
        );
        assert_field_order(
            &text,
            &[
                "\"base_url\"",
                "\"retries\"",
                "\"connect_timeout_seconds\"",
                "\"request_timeout_seconds\"",
                "\"body\"",
                "\"header\"",
            ],
        );
        assert_field_order(
            text.split_once("\"agent_settings\"").unwrap().1,
            &[
                "\"max_tool_output_bytes\"",
                "\"max_tool_bash_bytes\"",
                "\"max_turns\"",
                "\"max_context_tokens\"",
                "\"compact_token_overdraft\"",
                "\"compact_recent_user_messages_max_bytes\"",
                "\"compact_trim_retry_limit\"",
                "\"tmp_files_ttl_min\"",
                "\"system_prompt\"",
                "\"compact_prompt\"",
                "\"build_in_tools\"",
                "\"image_input\"",
            ],
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn reads_jsonc_config_with_comments() {
        let text = r#"
        {
          // request
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": {
              "model": "test/model",
              "provider": {
                "allow_fallbacks": true
              }
            },
            "header": {
              "Authorization": "Bearer secret",
              "Content-Type": "application/json"
            }
          },
            "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_tool_bash_bytes": 2048,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "tmp_files_ttl_min": 30,
            "build_in_tools": [
              "read_file",
              "bash"
            ],
            "image_input": {
              "enable": true,
              "max_width": 320,
              "max_height": 240
            },
            "system_prompt": [
              "line one",
              "line two"
            ]
            },
          "shell_settings": {
            "shell_highlight": {
              "command": "yellow",
              "keyword": ["bold", "green"],
              "comment": null
            }
          },
          "mcp_servers": {
            "filesystem": {
              "command": "npx",
              "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
              "env": {
                "DEBUG": "1"
              },
              "tools": ["read_file"],
              "timeout": 30000
            }
          }
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config.llm_request_settings.custom.base_url,
            "https://example.test/chat"
        );
        assert_eq!(
            config.llm_request_settings.custom.body.get("model"),
            Some(&json!("test/model"))
        );
        assert_eq!(
            config.llm_request_settings.custom.body.get("provider"),
            Some(&json!({ "allow_fallbacks": true }))
        );
        assert_eq!(
            config
                .llm_request_settings
                .custom
                .header
                .get("Authorization"),
            Some(&"Bearer secret".to_string())
        );
        assert_eq!(
            config.shell_settings.shell_highlight.get("command"),
            Some(&Some(ShellHighlightStyle::single("#cdac08")))
        );
        assert_eq!(
            config.shell_settings.shell_highlight.get("keyword"),
            Some(&Some(ShellHighlightStyle::tags(vec![
                "bold".to_string(),
                "#26a439".to_string()
            ])))
        );
        assert_eq!(
            config.shell_settings.shell_highlight.get("comment"),
            Some(&None)
        );
        assert_eq!(config.agent_settings.max_turns, 12);
        assert_eq!(config.agent_settings.max_tool_output_bytes, 4096);
        assert_eq!(config.agent_settings.max_tool_bash_bytes, 2048);
        assert_eq!(config.agent_settings.max_context_tokens, 8192);
        assert_eq!(
            config.agent_settings.compact_token_overdraft,
            models::DEFAULT_COMPACT_TOKEN_OVERDRAFT
        );
        assert_eq!(
            config.agent_settings.compact_recent_user_messages_max_bytes,
            models::DEFAULT_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES
        );
        assert_eq!(
            config.agent_settings.compact_trim_retry_limit,
            models::DEFAULT_COMPACT_TRIM_RETRY_LIMIT
        );
        assert_eq!(config.logging_settings.max_trajectories, 100);
        assert_eq!(config.agent_settings.tmp_files_ttl_min, 30);
        assert_eq!(config.agent_settings.build_in_tools, ["read_file", "bash"]);
        assert!(config.llm_request_settings.custom.image_input);
        assert_eq!(
            config.agent_settings.image_input,
            ImageInputSettings {
                max_width: 320,
                max_height: 240,
            }
        );
        assert_eq!(
            config.agent_settings.system_prompt,
            ["line one", "line two"]
        );
        assert_eq!(
            config.agent_settings.compact_prompt,
            default_compact_prompt()
        );
        assert_eq!(config.llm_request_settings.custom.retries, 4);
        assert_eq!(
            config.llm_request_settings.custom.request_timeout_seconds,
            240
        );
        assert_eq!(
            config.llm_request_settings.custom.connect_timeout_seconds,
            45
        );
        let filesystem = config.mcp_servers.get("filesystem").unwrap();
        assert!(filesystem.enabled);
        assert_eq!(filesystem.transport, McpTransport::Stdio);
        assert_eq!(filesystem.command.as_deref(), Some("npx"));
        assert_eq!(filesystem.env.get("DEBUG"), Some(&"1".to_string()));
        assert_eq!(filesystem.tools, ["read_file"]);
        assert_eq!(filesystem.timeout_seconds, 30);
    }

    #[test]
    fn keeps_url_slashes_inside_strings() {
        let text = r#"{ "llm_request_settings": { "base_url": "https://example.test/a//b", "retries": 3, "request_timeout_seconds": 180, "connect_timeout_seconds": 30, "body": { "model": "m" }, "header": { "Authorization": "Bearer k", "Content-Type": "application/json" } }, "agent_settings": { "max_turns": 32, "max_tool_output_bytes": 32768, "max_context_tokens": 131072, "max_resume_traj": 100, "build_in_tools": ["read_file"], "system_prompt": ["prompt"] }, "mcp_servers": {} }"#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config.llm_request_settings.custom.base_url,
            "https://example.test/a//b"
        );
    }

    #[test]
    fn reads_jsonc_config_with_trailing_commas() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": {
              "model": "test/model",
            },
            "header": {
              "Authorization": "Bearer secret",
              "Content-Type": "application/json",
            },
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file",],
            "system_prompt": ["prompt",],
          },
          "mcp_servers": {},
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config.llm_request_settings.custom.body.get("model"),
            Some(&json!("test/model"))
        );
        assert_eq!(config.agent_settings.build_in_tools, ["read_file"]);
    }

    #[test]
    fn rejects_non_string_header_values() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": 42
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("Authorization"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_unknown_build_in_tools() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file", "unknown_tool"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("unknown_tool"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_invalid_image_input_dimensions() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "image_input": {
              "enable": true,
              "max_width": 640,
              "max_height": 0
            },
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("max_height"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn accepts_zero_compact_token_overdraft() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "compact_token_overdraft": 0,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(config.agent_settings.compact_token_overdraft, 0);
    }

    #[test]
    fn accepts_zero_compact_recent_user_messages_and_trim_limit() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "compact_recent_user_messages_max_bytes": 0,
            "compact_trim_retry_limit": 0,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config.agent_settings.compact_recent_user_messages_max_bytes,
            0
        );
        assert_eq!(config.agent_settings.compact_trim_retry_limit, 0);
    }

    #[test]
    fn rejects_unknown_shell_highlight_key() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "shell_settings": {
            "shell_highlight": {
              "commnad": "yellow"
            }
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("unknown key `commnad`"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_unknown_shell_highlight_color() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "shell_settings": {
            "shell_highlight": {
              "keyword": "ultraviolet"
            }
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("unknown color tag `ultraviolet`"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn normalizes_shell_highlight_color_tags() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "shell_settings": {
            "shell_highlight": {
              "command": ["Bold", "Green"],
              "keyword": "Bright-Magenta"
            }
          },
          "mcp_servers": {}
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config.shell_settings.shell_highlight.get("command"),
            Some(&Some(ShellHighlightStyle::tags(vec![
                "bold".to_string(),
                "#26a439".to_string()
            ])))
        );
        assert_eq!(
            config.shell_settings.shell_highlight.get("keyword"),
            Some(&Some(ShellHighlightStyle::single("#bf5af2")))
        );
    }

    #[test]
    fn accepts_multiline_submit_shell_highlight_key() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "shell_settings": {
            "shell_highlight": {
              "multiline_submit": ["Bold", "Bright-Cyan"]
            }
          },
          "mcp_servers": {}
        }
        "#;

        let config = AgentConfig::from_jsonc(text).unwrap();

        assert_eq!(
            config
                .shell_settings
                .shell_highlight
                .get("multiline_submit"),
            Some(&Some(ShellHighlightStyle::tags(vec![
                "bold".to_string(),
                "#69c9f2".to_string()
            ])))
        );
    }

    #[test]
    fn rejects_non_string_shell_highlight_array_item() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "shell_settings": {
            "shell_highlight": {
              "keyword": ["bold", 1]
            }
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("shell_highlight.keyword[1]"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_huge_compact_token_overdraft() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "compact_token_overdraft": 262145,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("compact_token_overdraft"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_huge_compact_recent_user_messages_max_bytes() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "compact_recent_user_messages_max_bytes": 1048577,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(
            err.to_string()
                .contains("compact_recent_user_messages_max_bytes")
        );
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_huge_compact_trim_retry_limit() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": {
              "Authorization": "Bearer secret"
            }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "compact_trim_retry_limit": 65,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {}
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("compact_trim_retry_limit"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn saves_config_file() {
        let path =
            env::temp_dir().join(format!("theseus-config-save-{}.jsonc", std::process::id()));
        let _ = fs::remove_file(&path);
        let config = AgentConfig {
            palette: Default::default(),
            workspace_settings: Default::default(),
            history_settings: Default::default(),
            logging_settings: crate::logging::LoggingSettings {
                max_trajectories: 24,
                ..Default::default()
            },
            agent_settings: AgentSettings {
                max_turns: 16,
                max_tool_output_bytes: 8192,
                max_tool_bash_bytes: 4096,
                max_context_tokens: 65_536,
                auto_compact: false,
                compact_token_overdraft: 4096,
                compact_recent_user_messages_max_bytes: 16 * 1024,
                compact_trim_retry_limit: 4,
                tmp_files_ttl_min: 60,
                build_in_tools: vec!["read_file".to_string(), "edit_file".to_string()],
                image_input: ImageInputSettings {
                    max_width: 800,
                    max_height: 600,
                },
                system_prompt: vec!["custom".to_string(), "prompt".to_string()],
                compact_prompt: vec!["compact".to_string(), "prompt".to_string()],
            },
            shell_settings: ShellSettings::default(),
            llm_request_settings: LlmRequestSettings {
                omitted: Vec::new(),
                provider: Provider::Custom,
                chatgpt: RequestSettings::chatgpt_defaults(),
                zai: KeyProvider::Zai.defaults(),
                fireworks: KeyProvider::Fireworks.defaults(),
                litellm: KeyProvider::LiteLlm.defaults(),
                openrouter: AgentConfig::default_empty().llm_request_settings.openrouter,
                custom: RequestSettings {
                    account: None,
                    models_url: String::new(),
                    image_input: true,
                    base_url: "https://example.test/chat".to_string(),
                    retries: 5,
                    request_timeout_seconds: 300,
                    connect_timeout_seconds: 60,
                    stream_idle_timeout_seconds: None,
                    body: serde_json::Map::from_iter([
                        ("model".to_string(), json!("minimax/minimax-m2.7")),
                        ("temperature".to_string(), json!(0.2)),
                    ]),
                    header: std::collections::BTreeMap::from([
                        ("Authorization".to_string(), "Bearer secret".to_string()),
                        ("Content-Type".to_string(), "application/json".to_string()),
                    ]),
                },
            },
            skills: Default::default(),
            web_search: WebSearchSettings::default(),
            mcp_servers: BTreeMap::from([(
                "docs".to_string(),
                McpServerConfig {
                    enabled: false,
                    transport: McpTransport::StreamableHttp,
                    command: None,
                    args: Vec::new(),
                    env: BTreeMap::new(),
                    url: Some("https://example.test/mcp".to_string()),
                    headers: BTreeMap::from([(
                        "Authorization".to_string(),
                        "Bearer token".to_string(),
                    )]),
                    tools: vec!["search".to_string()],
                    timeout_seconds: 45,
                },
            )]),
        };

        config.save_at(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"type\": \"http\""));
        assert!(text.contains("\"timeout\": 45000"));
        assert!(text.contains("\"disabled\": true"));
        let parsed = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            &text,
            &super::jsonc_parse_options(),
        )
        .unwrap();
        assert_eq!(parsed["skills"]["enabled"], true);
        assert!(parsed["mcp_servers"]["docs"].get("enabled").is_none());
        assert!(!text.contains("\"transport\""));
        assert!(!text.contains("\"timeout_seconds\""));
        let loaded = AgentConfig::load_or_create_at(&path).unwrap();

        assert!(!loaded.created);
        assert_eq!(loaded.config, config);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn prompt_defaults_are_explicit_and_partial_settings_round_trip() {
        let defaults = AgentConfig::default_empty();
        let mut root = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            &defaults.to_jsonc(),
            &super::jsonc_parse_options(),
        )
        .unwrap();
        let prompt = root["shell_settings"]
            .as_object_mut()
            .unwrap()
            .remove("prompt")
            .unwrap();
        assert_eq!(
            prompt,
            json!({
                "show_route":true, "show_workspace":true,
                "git_branch":false, "git_dirty":false, "exit_code":false,
                "duration":false, "duration_threshold_ms":3000
            })
        );
        assert_eq!(
            AgentConfig::from_jsonc(&root.to_string()).unwrap(),
            defaults
        );
        root["shell_settings"]["prompt"] = json!({"git_dirty": true, "duration": true});
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert_eq!(
            config.shell_settings.prompt,
            super::PromptSettings {
                git_dirty: true,
                duration: true,
                ..Default::default()
            }
        );
        assert_eq!(AgentConfig::from_jsonc(&config.to_jsonc()).unwrap(), config);
        for bad in [
            json!({"show_route": "false"}),
            json!({"duration_threshold_ms": -1}),
            json!({"git_branch": 1}),
            json!({"typo":true}),
        ] {
            root["shell_settings"]["prompt"] = bad;
            assert!(
                AgentConfig::from_jsonc(&root.to_string())
                    .unwrap_err()
                    .to_string()
                    .contains("shell_settings.prompt")
            );
        }
    }

    #[test]
    fn completion_settings_are_optional_and_round_trip() {
        let defaults = AgentConfig::default_empty();
        let mut root = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            &defaults.to_jsonc(),
            &super::jsonc_parse_options(),
        )
        .unwrap();
        let settings = &mut root["shell_settings"];
        assert_eq!(
            settings["completion"]["spec_dirs"],
            json!(["$WORKSPACE/completions"])
        );
        assert_eq!(settings["autosuggestions"], true);
        settings.as_object_mut().unwrap().remove("autosuggestions");
        settings.as_object_mut().unwrap().remove("completion");
        assert_eq!(
            AgentConfig::from_jsonc(&root.to_string()).unwrap(),
            defaults
        );
        root["shell_settings"]["autosuggestions"] = json!("no");
        assert!(AgentConfig::from_jsonc(&root.to_string()).is_err());
        root["shell_settings"]["autosuggestions"] = json!(false);
        root["shell_settings"]["completion"] = json!({"enabled":false,"spec_dirs":[]});
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(!config.shell_settings.autosuggestions);
        assert!(!config.shell_settings.completion.enabled);
        assert!(config.shell_settings.completion.builtin_specs);
        assert!(!config.shell_settings.completion.docker);
        assert!(!config.shell_settings.completion.kubectl);
        assert!(config.shell_settings.completion.spec_dirs.is_empty());
        assert_eq!(AgentConfig::from_jsonc(&config.to_jsonc()).unwrap(), config);
        for bad in [
            json!({"max_visible_items":0}),
            json!({"spec_dirs":["."]}),
            json!({"spec_dirs":["~/../x"]}),
            json!({"enabled":1}),
            json!({"script":"pwd"}),
        ] {
            root["shell_settings"]["completion"] = bad;
            assert!(AgentConfig::from_jsonc(&root.to_string()).is_err());
        }
    }

    #[test]
    fn skills_default_when_missing_preserve_empty_lists_and_validate_search_bounds() {
        let defaults = AgentConfig::default_empty();
        let mut root = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
            &defaults.to_jsonc(),
            &super::jsonc_parse_options(),
        )
        .unwrap();
        assert_eq!(root["skills"]["global_dirs"], json!(["$WORKSPACE/skills"]));
        root.as_object_mut().unwrap().remove("skills");
        assert_eq!(
            AgentConfig::from_jsonc(&root.to_string()).unwrap(),
            defaults
        );
        root["skills"] = json!({"enabled":false,"global_dirs":[],"project_dirs":[]});
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(!config.skills.enabled);
        assert!(config.skills.project_dirs.is_empty() && config.skills.global_dirs.is_empty());
        assert_eq!(config.skills.max_depth, 1);
        assert_eq!(AgentConfig::from_jsonc(&config.to_jsonc()).unwrap(), config);
        for bad in [
            json!(null),
            json!({"max_depth":0}),
            json!({"max_depth":9}),
            json!({"project_dirs":["../bad"]}),
            json!({"global_dirs":["relative"]}),
            json!({"unknown":true}),
        ] {
            root["skills"] = bad;
            assert!(AgentConfig::from_jsonc(&root.to_string()).is_err());
        }
        let duplicate =
            defaults
                .to_jsonc()
                .replacen("\"skills\": {", "\"skills\": {\"enabled\": false,", 1);
        assert!(AgentConfig::from_jsonc(&duplicate).is_err());
    }

    #[test]
    fn rejects_invalid_mcp_server_id() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {
            "bad server": {
              "command": "npx",
              "args": [],
              "env": {},
              "tools": ["*"],
              "timeout": 60000
            }
          }
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("bad server"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_invalid_mcp_transport() {
        let text = r#"
        {
          "llm_request_settings": {
            "base_url": "https://example.test/chat",
            "retries": 4,
            "request_timeout_seconds": 240,
            "connect_timeout_seconds": 45,
            "body": { "model": "test/model" },
            "header": { "Authorization": "Bearer secret" }
          },
          "agent_settings": {
            "max_turns": 12,
            "max_tool_output_bytes": 4096,
            "max_context_tokens": 8192,
            "max_resume_traj": 100,
            "build_in_tools": ["read_file"],
            "system_prompt": ["prompt"]
          },
          "mcp_servers": {
            "docs": {
              "type": "websocket",
              "url": "https://example.test/mcp",
              "headers": {}
            }
          }
        }
        "#;

        let err = AgentConfig::from_jsonc(text).unwrap_err();

        assert!(err.to_string().contains("websocket"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn reads_minimal_stdio_mcp_server_with_defaults() {
        let text = base_config_with_mcp(
            r#"
            "pdf-mcp": {
              "command": "pdf-mcp"
            }
            "#,
        );

        let config = AgentConfig::from_jsonc(&text).unwrap();
        let server = config.mcp_servers.get("pdf-mcp").unwrap();

        assert!(server.enabled);
        assert_eq!(server.transport, McpTransport::Stdio);
        assert_eq!(server.command.as_deref(), Some("pdf-mcp"));
        assert!(server.args.is_empty());
        assert!(server.env.is_empty());
        assert_eq!(server.tools, ["*"]);
        assert_eq!(server.timeout_seconds, 60);
    }

    #[test]
    fn reads_http_mcp_server_with_http_type() {
        let text = base_config_with_mcp(
            r#"
            "tavily-remote-mcp": {
              "type": "http",
              "url": "https://mcp.tavily.com/mcp/?tavilyApiKey=...",
              "headers": {
                "Authorization": "Bearer token"
              },
              "tools": ["search"],
              "timeout": 45000,
              "disabled": true
            }
            "#,
        );

        let config = AgentConfig::from_jsonc(&text).unwrap();
        let server = config.mcp_servers.get("tavily-remote-mcp").unwrap();

        assert!(!server.enabled);
        assert_eq!(server.transport, McpTransport::StreamableHttp);
        assert_eq!(
            server.url.as_deref(),
            Some("https://mcp.tavily.com/mcp/?tavilyApiKey=...")
        );
        assert_eq!(
            server.headers.get("Authorization"),
            Some(&"Bearer token".to_string())
        );
        assert_eq!(server.tools, ["search"]);
        assert_eq!(server.timeout_seconds, 45);
    }

    #[test]
    fn reads_http_mcp_server_with_streamable_http_alias() {
        let text = base_config_with_mcp(
            r#"
            "docs": {
              "type": "streamable-http",
              "url": "https://example.test/mcp"
            }
            "#,
        );

        let config = AgentConfig::from_jsonc(&text).unwrap();
        let server = config.mcp_servers.get("docs").unwrap();

        assert_eq!(server.transport, McpTransport::StreamableHttp);
        assert_eq!(server.timeout_seconds, 60);
    }

    #[test]
    fn save_omits_default_mcp_fields() {
        let path = env::temp_dir().join(format!(
            "theseus-config-save-default-mcp-{}.jsonc",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        let mut config = AgentConfig::default_empty();
        config.mcp_servers.insert(
            "pdf-mcp".to_string(),
            McpServerConfig {
                enabled: true,
                transport: McpTransport::Stdio,
                command: Some("pdf-mcp".to_string()),
                args: Vec::new(),
                env: BTreeMap::new(),
                url: None,
                headers: BTreeMap::new(),
                tools: vec!["*".to_string()],
                timeout_seconds: 60,
            },
        );

        config.save_at(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();

        assert!(text.contains("\"command\": \"pdf-mcp\""));
        assert!(!text.contains("\"args\""));
        let root: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(root["mcp_servers"]["pdf-mcp"].get("env").is_none());
        assert!(!text.contains("\"tools\""));
        assert!(!text.contains("\"timeout\""));
        assert!(!text.contains("\"disabled\""));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_legacy_mcp_fields() {
        for field in ["enabled", "transport", "timeout_seconds"] {
            let value = match field {
                "enabled" => "true",
                "transport" => "\"stdio\"",
                "timeout_seconds" => "60",
                _ => unreachable!(),
            };
            let text = base_config_with_mcp(&format!(
                r#"
                "docs": {{
                  "command": "docs",
                  "{field}": {value}
                }}
                "#
            ));

            let err = AgentConfig::from_jsonc(&text).unwrap_err();

            assert!(err.to_string().contains(field));
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn rejects_unsupported_mcp_fields() {
        for field in ["oauth", "headersHelper", "alwaysLoad", "channels"] {
            let text = base_config_with_mcp(&format!(
                r#"
                "docs": {{
                  "command": "docs",
                  "{field}": {{}}
                }}
                "#
            ));

            let err = AgentConfig::from_jsonc(&text).unwrap_err();

            assert!(err.to_string().contains(field));
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn rejects_ambiguous_mcp_transport() {
        let text = base_config_with_mcp(
            r#"
            "docs": {
              "command": "docs",
              "url": "https://example.test/mcp"
            }
            "#,
        );

        let err = AgentConfig::from_jsonc(&text).unwrap_err();

        assert!(err.to_string().contains("ambiguous"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_transport_specific_mcp_fields() {
        let stdio_headers = base_config_with_mcp(
            r#"
            "docs": {
              "command": "docs",
              "headers": {}
            }
            "#,
        );
        let http_args = base_config_with_mcp(
            r#"
            "docs": {
              "type": "http",
              "url": "https://example.test/mcp",
              "args": []
            }
            "#,
        );
        let http_env = base_config_with_mcp(
            r#"
            "docs": {
              "type": "http",
              "url": "https://example.test/mcp",
              "env": {}
            }
            "#,
        );

        for (text, field) in [
            (stdio_headers, "headers"),
            (http_args, "args"),
            (http_env, "env"),
        ] {
            let err = AgentConfig::from_jsonc(&text).unwrap_err();

            assert!(err.to_string().contains(field));
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn rejects_subsecond_mcp_timeout() {
        let text = base_config_with_mcp(
            r#"
            "docs": {
              "command": "docs",
              "timeout": 500
            }
            "#,
        );

        let err = AgentConfig::from_jsonc(&text).unwrap_err();

        assert!(err.to_string().contains("timeout"));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    fn assert_field_order(text: &str, fields: &[&str]) {
        let mut previous = 0;
        for field in fields {
            let index = text
                .find(field)
                .unwrap_or_else(|| panic!("missing {field}"));
            assert!(
                index >= previous,
                "{field} appears before previous field in:\n{text}"
            );
            previous = index;
        }
    }

    fn base_config_with_mcp(mcp_servers: &str) -> String {
        format!(
            r#"
            {{
              "llm_request_settings": {{
                "base_url": "https://example.test/chat",
                "retries": 4,
                "request_timeout_seconds": 240,
                "connect_timeout_seconds": 45,
                "body": {{ "model": "test/model" }},
                "header": {{ "Authorization": "Bearer secret" }}
              }},
              "agent_settings": {{
                "max_turns": 12,
                "max_tool_output_bytes": 4096,
                "max_context_tokens": 8192,
                "max_resume_traj": 100,
                "build_in_tools": ["read_file"],
                "system_prompt": ["prompt"]
              }},
              "mcp_servers": {{
                {mcp_servers}
              }}
            }}
            "#
        )
    }
}
