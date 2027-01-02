use std::{collections::BTreeMap, io};

use jsonc_parser::{ParseOptions, cst::CstInputValue, parse_to_serde_value};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{Map, Value, json};

use crate::input::{ShellHighlightStyle, is_known_color_tag};

use super::palette::Palette;
use super::{
    AgentConfig, AgentSettings, ImageInputSettings, LlmRequestSettings, McpServerConfig,
    McpTransport, MessagePalette, Provider, RequestSettings, ShellSettings, WebSearchSettings,
    default_compact_prompt, models,
};
use crate::terminal_renderer::TerminalColor;

const DEFAULT_MCP_TIMEOUT_SECONDS: usize = 60;

impl AgentConfig {
    pub(crate) fn to_jsonc(&self) -> String {
        format!(
            "{{\n  \"llm_request_settings\": {},\n  \"agent_settings\": {},\n  \"logging_settings\": {},\n  \"history_settings\": {},\n  \"workspace_settings\": {},\n  \"palette\": {},\n  \"shell_settings\": {},\n  \"skills\": {},\n  \"web_search\": {},\n  \"mcp_servers\": {}\n}}\n",
            llm_request_settings_jsonc(&self.llm_request_settings),
            agent_settings_jsonc(&self.agent_settings),
            pretty_json_indented(&json!(self.logging_settings), "  "),
            pretty_json_indented(&json!(self.history_settings), "  "),
            pretty_json_indented(&json!(self.workspace_settings), "  "),
            pretty_json_indented(&self.palette.to_json(), "  "),
            shell_settings_jsonc(&self.shell_settings, &self.palette),
            pretty_json_indented(&json!(self.skills), "  "),
            pretty_json_indented(&json!(self.web_search), "  "),
            mcp_servers_jsonc(&self.mcp_servers),
        )
    }

    pub(crate) fn from_jsonc(text: &str) -> io::Result<Self> {
        let normalized = super::normalize(text)?;
        Self::parse_normalized(&normalized)
    }

    pub(super) fn parse_normalized(text: &str) -> io::Result<Self> {
        let value = parse_to_serde_value::<Value>(text, &jsonc_parse_options()).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config must be valid JSONC: {err}"),
            )
        })?;
        let object = value.as_object().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "config root must be an object")
        })?;

        let mut palette = Palette::read(object)?;
        if object.contains_key("workspace_settings") {
            read_object_ref(object, "workspace_settings")?;
        }
        let workspace_settings: super::WorkspaceSettings = object
            .get("workspace_settings")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "workspace_settings.env must be a map of strings",
                )
            })?
            .unwrap_or_default();
        for (key, value) in &workspace_settings.env {
            if key.is_empty()
                || key.contains(['=', '\0'])
                || value.contains('\0')
                || matches!(key.as_str(), "HOME" | "PWD" | "OLDPWD" | "THESEUS_ACTIVE")
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid or reserved variable in workspace_settings.env",
                ));
            }
        }
        Ok(Self {
            workspace_settings,
            shell_settings: read_shell_settings(object, &mut palette)?,
            palette,
            history_settings: if object.contains_key("history_settings") {
                read_object_ref(object, "history_settings")?;
                serde_json::from_value(object["history_settings"].clone()).map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("history_settings: {err}"),
                    )
                })?
            } else {
                Default::default()
            },
            logging_settings: object
                .get("logging_settings")
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()
                .map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("logging_settings: {err}"),
                    )
                })?
                .unwrap_or_default(),
            agent_settings: read_agent_settings(object)?,
            llm_request_settings: read_llm_request_settings(object)?,
            skills: read_skills(object)?,
            web_search: if object.contains_key("web_search") {
                let settings = read_object_ref(object, "web_search")?;
                WebSearchSettings {
                    disabled: read_optional_bool_field(settings, "disabled")?.unwrap_or(false),
                    tavily_api_key: match settings.get("tavily_api_key") {
                        None => String::new(),
                        Some(_) => read_string_field(settings, "tavily_api_key")?,
                    },
                }
            } else {
                WebSearchSettings::default()
            },
            mcp_servers: read_mcp_servers(object)?,
        })
    }
}

fn read_skills(object: &Map<String, Value>) -> io::Result<super::SkillsSettings> {
    use std::path::Component;
    let Some(value) = object.get("skills") else {
        return Ok(Default::default());
    };
    let invalid = |msg: &str| io::Error::new(io::ErrorKind::InvalidData, format!("skills: {msg}"));
    read_object_ref(object, "skills")?;
    let settings: super::SkillsSettings =
        serde_json::from_value(value.clone()).map_err(|e| invalid(&e.to_string()))?;
    if !(1..=8).contains(&settings.max_depth) {
        return Err(invalid("max_depth must be between 1 and 8"));
    }
    for path in &settings.project_dirs {
        if path.as_os_str().is_empty()
            || path.is_absolute()
            || path.starts_with("~")
            || path.starts_with("$WORKSPACE")
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(invalid(
                "project_dirs must be relative paths within the project",
            ));
        }
    }
    for path in &settings.global_dirs {
        if !(path.is_absolute() || path.starts_with("~") || path.starts_with("$WORKSPACE"))
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(invalid(
                "global_dirs must be absolute or start with ~/ or $WORKSPACE/ and contain no ..",
            ));
        }
    }
    Ok(settings)
}

pub(crate) fn config_input(value: Value) -> CstInputValue {
    match value {
        Value::Object(fields) => CstInputValue::Object(
            fields
                .into_iter()
                .map(|(k, v)| (k, config_input(v)))
                .collect(),
        ),
        Value::Array(items) => CstInputValue::Array(items.into_iter().map(config_input).collect()),
        Value::Null => CstInputValue::Null,
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => s.into(),
        Value::Bool(b) => b.into(),
    }
}

pub(crate) fn jsonc_parse_options() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_loose_object_property_names: false,
        allow_trailing_commas: true,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
    }
}

fn llm_request_settings_jsonc(settings: &LlmRequestSettings) -> String {
    let json = serde_json::to_string_pretty(settings).expect("settings serialize");
    pretty_json_indented_string(&json, "  ")
}

fn agent_settings_jsonc(settings: &AgentSettings) -> String {
    format!(
        "{{\n    \"max_tool_output_bytes\": {},\n    \"max_tool_bash_bytes\": {},\n    \"max_turns\": {},\n    \"max_context_tokens\": {},\n    \"auto_compact\": {},\n    \"compact_token_overdraft\": {},\n    \"compact_recent_user_messages_max_bytes\": {},\n    \"compact_trim_retry_limit\": {},\n    \"tmp_files_ttl_min\": {},\n    \"system_prompt\": {},\n    \"compact_prompt\": {},\n    \"build_in_tools\": {},\n    \"image_input\": {}\n  }}",
        settings.max_tool_output_bytes,
        settings.max_tool_bash_bytes,
        settings.max_turns,
        settings.max_context_tokens,
        settings.auto_compact,
        settings.compact_token_overdraft,
        settings.compact_recent_user_messages_max_bytes,
        settings.compact_trim_retry_limit,
        settings.tmp_files_ttl_min,
        pretty_json_indented(&json!(settings.system_prompt), "      "),
        pretty_json_indented(&json!(settings.compact_prompt), "      "),
        pretty_json_indented(&json!(settings.build_in_tools), "      "),
        image_input_settings_jsonc(&settings.image_input),
    )
}

fn image_input_settings_jsonc(settings: &ImageInputSettings) -> String {
    format!(
        "{{\n      \"max_width\": {},\n      \"max_height\": {}\n    }}",
        settings.max_width, settings.max_height,
    )
}

fn shell_settings_jsonc(settings: &ShellSettings, colors: &Palette) -> String {
    let appearance = settings.appearance.to_json(colors);
    format!(
        "{{\n    \"background\": {},\n    \"foreground\": {},\n    \"cursor\": {},\n    \"ui_colors\": {},\n    \"autosuggestions\": {},\n    \"save_command_output\": {},\n    \"tool_output_lines\": {},\n    \"message_backgrounds\": {},\n    \"message_palette\": {},\n    \"prompt\": {},\n    \"completion\": {},\n    \"shell_highlight\": {}\n  }}",
        appearance["background"],
        appearance["foreground"],
        appearance["cursor"],
        pretty_json_indented(&appearance["ui_colors"], "    "),
        settings.autosuggestions,
        settings.save_command_output,
        json!(settings.tool_output_lines),
        settings.message_backgrounds,
        pretty_json_indented(&settings.message_palette.to_json(colors), "    "),
        pretty_json_indented(&json!(settings.prompt), "    "),
        pretty_json_indented(&json!(settings.completion), "    "),
        pretty_json_indented(
            &shell_highlight_palette_json(&settings.shell_highlight, colors),
            "      "
        ),
    )
}

impl MessagePalette {
    pub(super) fn to_json(self, colors: &Palette) -> Value {
        let encode = |field: &str, color: Option<TerminalColor>| {
            color.map(|color| {
                colors.encode(
                    &format!("shell_settings.message_palette.{field}"),
                    &color.literal(),
                )
            })
        };
        json!({
            "user": encode("user", self.user),
            "tool_call": encode("tool_call", self.tool_call),
            "tool_output": encode("tool_output", self.tool_output),
            "llm_content": encode("llm_content", self.llm_content),
            "llm_reasoning": encode("llm_reasoning", self.llm_reasoning),
        })
    }

    fn read(settings: &Map<String, Value>, colors: &mut Palette) -> io::Result<Self> {
        let mut palette = Self::default();
        let Some(value) = settings.get("message_palette") else {
            return Ok(palette);
        };
        let fields = value.as_object().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "shell_settings.message_palette must be an object",
            )
        })?;
        for (name, value) in fields {
            let invalid = |reason: &str| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("shell_settings.message_palette.{name} {reason}"),
                )
            };
            let color = match name.as_str() {
                "user" => &mut palette.user,
                "tool_call" => &mut palette.tool_call,
                "tool_output" => &mut palette.tool_output,
                "llm_content" => &mut palette.llm_content,
                "llm_reasoning" => &mut palette.llm_reasoning,
                _ => return Err(invalid("is not a known message type")),
            };
            *color = if value.is_null() {
                None
            } else {
                let literal = value
                    .as_str()
                    .ok_or_else(|| invalid("must be a color or null"))?;
                let resolved =
                    colors.resolve(literal, &format!("shell_settings.message_palette.{name}"))?;
                Some(TerminalColor::parse(&resolved).ok_or_else(|| {
                    invalid("must be a terminal color, #RRGGBB, #palette:name or null")
                })?)
            };
        }
        Ok(palette)
    }
}

pub(super) fn shell_highlight_palette_json(
    palette: &BTreeMap<String, Option<ShellHighlightStyle>>,
    colors: &Palette,
) -> Value {
    let values = palette
        .iter()
        .map(|(key, style)| {
            let field = format!("shell_settings.shell_highlight.{key}");
            let value = match style {
                Some(ShellHighlightStyle::Tags(tags)) if tags.len() == 1 => {
                    json!(colors.encode(&field, &tags[0]))
                }
                Some(ShellHighlightStyle::Tags(tags)) => {
                    json!(
                        tags.iter()
                            .enumerate()
                            .map(|(index, tag)| colors.encode(&format!("{field}[{index}]"), tag))
                            .collect::<Vec<_>>()
                    )
                }
                None => Value::Null,
            };
            (key.clone(), value)
        })
        .collect::<Map<_, _>>();
    Value::Object(values)
}

fn mcp_servers_jsonc(servers: &BTreeMap<String, McpServerConfig>) -> String {
    let mut result = String::from("{");
    if !servers.is_empty() {
        result.push('\n');
    }

    for (index, (server_id, server)) in servers.iter().enumerate() {
        if index > 0 {
            result.push_str(",\n");
        }
        result.push_str(&format!(
            "    {}: {}",
            pretty_json(&json!(server_id)),
            pretty_json_indented_string(&mcp_server_jsonc(server), "    ")
        ));
    }

    if !servers.is_empty() {
        result.push('\n');
        result.push_str("  ");
    }
    result.push('}');
    result
}

fn mcp_server_jsonc(server: &McpServerConfig) -> String {
    let mut fields = Vec::new();
    match server.transport {
        McpTransport::Stdio => {
            fields.push(format!(
                "\"command\": {}",
                pretty_json(&json!(server.command.as_deref().unwrap_or_default()))
            ));
            if !server.args.is_empty() {
                fields.push(format!(
                    "\"args\": {}",
                    pretty_json_indented(&json!(server.args), "  ")
                ));
            }
            if !server.env.is_empty() {
                fields.push(format!(
                    "\"env\": {}",
                    pretty_json_indented(&json!(server.env), "  ")
                ));
            }
        }
        McpTransport::StreamableHttp => {
            fields.push("\"type\": \"http\"".to_string());
            fields.push(format!(
                "\"url\": {}",
                pretty_json(&json!(server.url.as_deref().unwrap_or_default()))
            ));
            if !server.headers.is_empty() {
                fields.push(format!(
                    "\"headers\": {}",
                    pretty_json_indented(&json!(server.headers), "  ")
                ));
            }
        }
    }

    if server.tools != default_mcp_tools() {
        fields.push(format!(
            "\"tools\": {}",
            pretty_json_indented(&json!(server.tools), "  ")
        ));
    }
    if server.timeout_seconds != DEFAULT_MCP_TIMEOUT_SECONDS {
        fields.push(format!("\"timeout\": {}", server.timeout_seconds * 1000));
    }
    if !server.enabled {
        fields.push("\"disabled\": true".to_string());
    }

    let body = fields
        .into_iter()
        .map(|field| format!("  {field}"))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("{{\n{body}\n}}")
}

fn pretty_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("config serializes")
}

fn pretty_json_indented(value: &Value, indent: &str) -> String {
    pretty_json_indented_string(&pretty_json(value), indent)
}

fn pretty_json_indented_string(value: &str, indent: &str) -> String {
    value
        .lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 {
                line.to_string()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_agent_settings(object: &Map<String, Value>) -> io::Result<AgentSettings> {
    let settings = read_object_ref(object, "agent_settings")?;
    let build_in_tools = read_string_array_field(settings, "build_in_tools")?;
    validate_build_in_tools(&build_in_tools)?;

    let compact_token_overdraft = read_optional_usize_field(settings, "compact_token_overdraft")?
        .unwrap_or(models::DEFAULT_COMPACT_TOKEN_OVERDRAFT);
    validate_compact_token_overdraft(compact_token_overdraft)?;
    let compact_recent_user_messages_max_bytes =
        read_optional_usize_field(settings, "compact_recent_user_messages_max_bytes")?
            .unwrap_or(models::DEFAULT_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES);
    validate_compact_recent_user_messages_max_bytes(compact_recent_user_messages_max_bytes)?;
    let compact_trim_retry_limit = read_optional_usize_field(settings, "compact_trim_retry_limit")?
        .unwrap_or(models::DEFAULT_COMPACT_TRIM_RETRY_LIMIT);
    validate_compact_trim_retry_limit(compact_trim_retry_limit)?;
    let max_tool_bash_bytes = read_optional_usize_field(settings, "max_tool_bash_bytes")?
        .unwrap_or(models::DEFAULT_MAX_TOOL_BASH_BYTES);
    let tmp_files_ttl_min = read_optional_usize_field(settings, "tmp_files_ttl_min")?
        .unwrap_or(models::DEFAULT_TMP_FILES_TTL_MIN);

    Ok(AgentSettings {
        max_turns: read_usize_field(settings, "max_turns")?,
        max_tool_output_bytes: read_usize_field(settings, "max_tool_output_bytes")?,
        max_tool_bash_bytes,
        max_context_tokens: read_usize_field(settings, "max_context_tokens")?,
        auto_compact: read_optional_bool_field(settings, "auto_compact")?.unwrap_or(true),
        compact_token_overdraft,
        compact_recent_user_messages_max_bytes,
        compact_trim_retry_limit,
        tmp_files_ttl_min,
        build_in_tools,
        image_input: read_image_input_settings(settings)?,
        system_prompt: read_string_array_field(settings, "system_prompt")?,
        compact_prompt: read_optional_string_array_field(settings, "compact_prompt")?
            .unwrap_or_else(default_compact_prompt),
    })
}

fn read_image_input_settings(settings: &Map<String, Value>) -> io::Result<ImageInputSettings> {
    let Some(value) = settings.get("image_input") else {
        return Ok(ImageInputSettings::default());
    };
    let object = value.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "config field `agent_settings.image_input` must be an object",
        )
    })?;

    let image_input = ImageInputSettings {
        max_width: read_usize_field(object, "max_width")?,
        max_height: read_usize_field(object, "max_height")?,
    };
    validate_image_input_settings(&image_input)?;
    Ok(image_input)
}

pub(super) fn read_shell_settings(
    object: &Map<String, Value>,
    colors: &mut Palette,
) -> io::Result<ShellSettings> {
    let Some(value) = object.get("shell_settings") else {
        return Ok(ShellSettings::default());
    };
    let settings = value.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "config field `shell_settings` must be an object",
        )
    })?;
    let mut shell_highlight = ShellSettings::default().shell_highlight;
    if let Some(overrides) = read_shell_highlight(settings, colors)? {
        validate_shell_highlight_palette(&overrides, &shell_highlight)?;
        shell_highlight.extend(overrides);
    }

    let invalid = |msg: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("shell_settings.completion: {msg}"),
        )
    };
    let completion: super::CompletionSettings = settings
        .get("completion")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|e| invalid(&e.to_string()))?
        .unwrap_or_default();
    if completion.max_visible_items == 0 {
        return Err(invalid("max_visible_items must be positive"));
    }
    for path in &completion.spec_dirs {
        if !(path.is_absolute() || path.starts_with("~") || path.starts_with("$WORKSPACE"))
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(invalid(
                "spec_dirs must be absolute or start with ~/ or $WORKSPACE/ and contain no ..",
            ));
        }
    }
    let prompt = settings
        .get("prompt")
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("shell_settings.prompt: {e}"),
            )
        })?
        .unwrap_or_default();
    Ok(ShellSettings {
        appearance: super::themes::Appearance::read(settings, colors)?,
        prompt,
        save_command_output: read_optional_bool_field(settings, "save_command_output")?
            .unwrap_or(true),
        message_palette: MessagePalette::read(settings, colors)?,
        message_backgrounds: read_optional_bool_field(settings, "message_backgrounds")?
            .unwrap_or(true),
        tool_output_lines: match settings.get("tool_output_lines") {
            None | Some(Value::Null) => None,
            Some(value) => Some(read_usize_value("shell_settings.tool_output_lines", value)?),
        },
        autosuggestions: read_optional_bool_field(settings, "autosuggestions")?.unwrap_or(true),
        shell_highlight,
        completion,
    })
}

fn validate_shell_highlight_palette(
    overrides: &BTreeMap<String, Option<ShellHighlightStyle>>,
    defaults: &BTreeMap<String, Option<ShellHighlightStyle>>,
) -> io::Result<()> {
    for (key, style) in overrides {
        if !defaults.contains_key(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `shell_settings.shell_highlight` contains unknown key `{key}`"
                ),
            ));
        }
        let Some(style) = style else {
            continue;
        };
        let ShellHighlightStyle::Tags(tags) = style;
        if tags.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `shell_settings.shell_highlight.{key}` must not be an empty array"
                ),
            ));
        }
        for tag in tags {
            if !is_known_color_tag(tag) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "config field `shell_settings.shell_highlight.{key}` contains unknown color tag `{tag}`"
                    ),
                ));
            }
        }
    }

    Ok(())
}

fn validate_image_input_settings(settings: &ImageInputSettings) -> io::Result<()> {
    const MAX_IMAGE_DIMENSION: usize = 4096;

    if settings.max_width == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "config field `agent_settings.image_input.max_width` must be greater than 0",
        ));
    }
    if settings.max_height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "config field `agent_settings.image_input.max_height` must be greater than 0",
        ));
    }
    if settings.max_width > MAX_IMAGE_DIMENSION || settings.max_height > MAX_IMAGE_DIMENSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `agent_settings.image_input` dimensions must be at most {MAX_IMAGE_DIMENSION}"
            ),
        ));
    }

    Ok(())
}

fn validate_compact_token_overdraft(value: usize) -> io::Result<()> {
    const MAX_COMPACT_TOKEN_OVERDRAFT: usize = 262_144;

    if value > MAX_COMPACT_TOKEN_OVERDRAFT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `agent_settings.compact_token_overdraft` must be at most {MAX_COMPACT_TOKEN_OVERDRAFT}"
            ),
        ));
    }

    Ok(())
}

fn validate_compact_recent_user_messages_max_bytes(value: usize) -> io::Result<()> {
    const MAX_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES: usize = 1024 * 1024;

    if value > MAX_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `agent_settings.compact_recent_user_messages_max_bytes` must be at most {MAX_COMPACT_RECENT_USER_MESSAGES_MAX_BYTES}"
            ),
        ));
    }

    Ok(())
}

fn validate_compact_trim_retry_limit(value: usize) -> io::Result<()> {
    const MAX_COMPACT_TRIM_RETRY_LIMIT: usize = 64;

    if value > MAX_COMPACT_TRIM_RETRY_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `agent_settings.compact_trim_retry_limit` must be at most {MAX_COMPACT_TRIM_RETRY_LIMIT}"
            ),
        ));
    }

    Ok(())
}

fn validate_build_in_tools(build_in_tools: &[String]) -> io::Result<()> {
    let known_tools = super::super::tools::built_in_tool_names();
    for tool_name in build_in_tools {
        if !known_tools.contains(tool_name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `agent_settings.build_in_tools` contains unknown tool `{tool_name}`"
                ),
            ));
        }
    }

    Ok(())
}

fn read_key_provider(
    provider: super::KeyProvider,
    section: &Map<String, Value>,
    selected: super::Provider,
) -> io::Result<RequestSettings> {
    let name = provider.section();
    let invalid = |field: &str, message: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("llm_request_settings.{name}.{field} {message}"),
        )
    };
    let mut config = read_request_settings(section, true)?;
    config.models_url = provider.models_url().into();
    let auth = config.header.get("Authorization").map(String::as_str);
    if selected == provider.provider() && auth.is_none() {
        return Err(invalid("header.Authorization", "is required"));
    }
    if auth.is_some_and(|value| {
        !value.is_empty()
            && (config.api_key().is_empty()
                || !config.api_key().bytes().all(|b| b.is_ascii_graphic()))
    }) {
        return Err(invalid(
            "header.Authorization",
            "must be empty or a Bearer token",
        ));
    }
    let model = read_string_field(&config.body, "model")?;
    if !model.is_empty() && model.trim().is_empty() {
        return Err(invalid("body.model", "must not be blank"));
    }
    if provider == super::KeyProvider::LiteLlm {
        let options = read_object_ref(&config.body, "stream_options")?;
        if !matches!(
            options.get("include_usage"),
            Some(Value::Null | Value::Bool(_))
        ) {
            return Err(invalid(
                "body.stream_options.include_usage",
                "must be a boolean or null",
            ));
        }
        if section.contains_key("models_url") {
            return Err(invalid(
                "models_url",
                "is derived from base_url and cannot be set separately",
            ));
        }
        let url = &config.base_url;
        if !url.is_empty() || selected == provider.provider() || !config.api_key().is_empty() {
            config.base_url = super::litellm_base_url(url).ok_or_else(|| {
                invalid(
                    "base_url",
                    "must be an HTTP(S) API root without credentials, query or fragment",
                )
            })?;
        }
    } else if config.base_url != provider.endpoint() {
        return Err(invalid(
            "base_url",
            &format!("must be {}", provider.endpoint()),
        ));
    }
    if section.contains_key("models_url")
        && read_string_field(section, "models_url")? != provider.models_url()
    {
        return Err(invalid(
            "models_url",
            &format!("must be {}", provider.models_url()),
        ));
    }
    Ok(config)
}

fn read_request_settings(
    section: &Map<String, Value>,
    optional_defaults: bool,
) -> io::Result<RequestSettings> {
    let body = read_object_field(section, "body")?;
    let stream_idle_timeout_seconds =
        read_optional_usize_field(section, "stream_idle_timeout_seconds")?;
    super::validate_stream_settings(&body, stream_idle_timeout_seconds)?;
    let number = |key, default| {
        if optional_defaults {
            Ok(read_optional_usize_field(section, key)?.unwrap_or(default))
        } else {
            read_usize_field(section, key)
        }
    };
    let header = if optional_defaults {
        read_optional_header_map_field(section, "header")?
    } else {
        read_string_map_field(section, "header")?
    };
    Ok(RequestSettings {
        account: None,
        models_url: String::new(),
        image_input: read_bool_field(section, "image_input")?,
        base_url: read_string_field(section, "base_url")?,
        retries: number("retries", models::DEFAULT_LLM_REQUEST_RETRIES)?,
        request_timeout_seconds: number(
            "request_timeout_seconds",
            models::DEFAULT_LLM_REQUEST_TIMEOUT_SECONDS,
        )?,
        connect_timeout_seconds: number(
            "connect_timeout_seconds",
            models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS,
        )?,
        stream_idle_timeout_seconds,
        body,
        header,
    })
}

fn read_llm_request_settings(object: &Map<String, Value>) -> io::Result<LlmRequestSettings> {
    let settings = read_object_ref(object, "llm_request_settings")?;

    let provider: Provider = serde_json::from_value(settings.get("provider").cloned().unwrap_or_default())
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "llm_request_settings.provider must be openrouter, chatgpt, zai, fireworks, litellm, minimax or custom",
            )
        })?;
    if !settings.contains_key(provider.section()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Missing active provider section llm_request_settings.{}",
                provider.section()
            ),
        ));
    }

    let read = |kind: Provider| {
        let name = kind.section();
        if !settings.contains_key(name) {
            return Ok(None);
        }
        let section = read_object_ref(settings, name)?;
        match kind {
            Provider::OpenRouter => read_openrouter(section),
            Provider::Custom => read_custom(section, provider == kind),
            Provider::ChatGpt => read_chatgpt(section, provider == kind),
            Provider::MiniMax => read_key_provider(super::KeyProvider::MiniMax, section, provider),
            Provider::Zai => read_key_provider(super::KeyProvider::Zai, section, provider),
            Provider::Fireworks => {
                read_key_provider(super::KeyProvider::Fireworks, section, provider)
            }
            Provider::LiteLlm => read_key_provider(super::KeyProvider::LiteLlm, section, provider),
        }
        .map(Some)
    };
    Ok(LlmRequestSettings {
        provider,
        openrouter: read(Provider::OpenRouter)?,
        custom: read(Provider::Custom)?,
        chatgpt: read(Provider::ChatGpt)?,
        zai: read(Provider::Zai)?,
        fireworks: read(Provider::Fireworks)?,
        litellm: read(Provider::LiteLlm)?,
        minimax: read(Provider::MiniMax)?,
    })
}

fn read_openrouter(section: &Map<String, Value>) -> io::Result<RequestSettings> {
    let openrouter = read_request_settings(section, false)?;
    if openrouter.base_url != models::DEFAULT_BASE_URL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "OpenRouter has a fixed base_url. Use llm_request_settings.custom for a different endpoint.",
        ));
    }
    Ok(openrouter)
}

fn read_custom(section: &Map<String, Value>, active: bool) -> io::Result<RequestSettings> {
    let custom = read_request_settings(section, true)?;
    if (active || !custom.base_url.is_empty()) && super::provider_url(&custom.base_url).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "llm_request_settings.custom.base_url must be an HTTP(S) URL without credentials or a fragment",
        ));
    }

    Ok(custom)
}

fn read_chatgpt(plan: &Map<String, Value>, active: bool) -> io::Result<RequestSettings> {
    let mut chatgpt = read_request_settings(plan, true)?;
    if chatgpt.base_url != models::CHATGPT_RESPONSES_URL {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "llm_request_settings.chatgpt.base_url must be {} for ChatGPT OAuth",
                models::CHATGPT_RESPONSES_URL
            ),
        ));
    }
    chatgpt.account = plan
        .get("account")
        .map(|_| {
            read_string_field(plan, "account")?
                .parse::<uuid::Uuid>()
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid ChatGPT account ID")
                })
        })
        .transpose()?;
    super::validate_chatgpt_template(&chatgpt.body, &chatgpt.header)?;
    if active && (chatgpt.account.is_none() || chatgpt.model().is_none()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Select a ChatGPT account and model via /config",
        ));
    }
    Ok(chatgpt)
}

fn read_mcp_servers(object: &Map<String, Value>) -> io::Result<BTreeMap<String, McpServerConfig>> {
    read_object_ref(object, "mcp_servers")?
        .iter()
        .map(|(server_id, value)| {
            validate_mcp_server_id(server_id)?;
            let server = value.as_object().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("config field `mcp_servers.{server_id}` must be an object"),
                )
            })?;
            Ok((server_id.clone(), read_mcp_server(server_id, server)?))
        })
        .collect()
}

fn read_mcp_server(server_id: &str, object: &Map<String, Value>) -> io::Result<McpServerConfig> {
    reject_legacy_mcp_fields(server_id, object)?;
    reject_unsupported_mcp_fields(server_id, object)?;
    let transport = read_mcp_transport(object, server_id)?;
    let enabled = !read_optional_bool_field(object, "disabled")?.unwrap_or(false);
    let tools =
        read_optional_string_array_field(object, "tools")?.unwrap_or_else(default_mcp_tools);
    let timeout_seconds = read_optional_mcp_timeout_seconds(object, "timeout")?
        .unwrap_or(DEFAULT_MCP_TIMEOUT_SECONDS);

    match transport {
        McpTransport::Stdio => {
            if object.contains_key("url") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "config field `mcp_servers.{server_id}.url` cannot be used with stdio MCP servers"
                    ),
                ));
            }
            if object.contains_key("headers") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "config field `mcp_servers.{server_id}.headers` cannot be used with stdio MCP servers"
                    ),
                ));
            }
            Ok(McpServerConfig {
                enabled,
                transport,
                command: Some(read_string_field(object, "command")?),
                args: read_optional_string_array_field(object, "args")?.unwrap_or_default(),
                env: read_optional_string_map_field(object, "env")?,
                url: None,
                headers: BTreeMap::new(),
                tools,
                timeout_seconds,
            })
        }
        McpTransport::StreamableHttp => {
            if object.contains_key("command") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "config field `mcp_servers.{server_id}.command` cannot be used with http MCP servers"
                    ),
                ));
            }
            for field in ["args", "env"] {
                if object.contains_key(field) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "config field `mcp_servers.{server_id}.{field}` cannot be used with http MCP servers"
                        ),
                    ));
                }
            }
            Ok(McpServerConfig {
                enabled,
                transport,
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                url: Some(read_string_field(object, "url")?),
                headers: read_optional_header_map_field(object, "headers")?,
                tools,
                timeout_seconds,
            })
        }
    }
}

fn read_mcp_transport(object: &Map<String, Value>, server_id: &str) -> io::Result<McpTransport> {
    let transport = object.get("type").map(|value| {
        value.as_str().map(str::to_string).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `mcp_servers.{server_id}.type` must be a string"),
            )
        })
    });
    let has_command = object.contains_key("command");
    let has_url = object.contains_key("url");

    let Some(transport) = transport else {
        if has_command && has_url {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `mcp_servers.{server_id}` is ambiguous: specify `type` when both `command` and `url` are present"
                ),
            ));
        }
        if has_command {
            return Ok(McpTransport::Stdio);
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `mcp_servers.{server_id}` must contain `command` for stdio or `type` for http"
            ),
        ));
    };

    let transport = transport?;
    match transport.as_str() {
        "stdio" => Ok(McpTransport::Stdio),
        "http" | "streamable-http" => Ok(McpTransport::StreamableHttp),
        "sse" => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `mcp_servers.{server_id}.type` contains unsupported transport `sse`; use `http` instead"
            ),
        )),
        "ws" | "websocket" => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `mcp_servers.{server_id}.type` contains unsupported transport `{transport}`"
            ),
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "config field `mcp_servers.{server_id}.type` contains unsupported transport `{}`",
                transport
            ),
        )),
    }
}

fn reject_legacy_mcp_fields(server_id: &str, object: &Map<String, Value>) -> io::Result<()> {
    for field in ["enabled", "transport", "timeout_seconds"] {
        if object.contains_key(field) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `mcp_servers.{server_id}.{field}` is no longer supported; use Claude-like MCP fields"
                ),
            ));
        }
    }

    Ok(())
}

fn reject_unsupported_mcp_fields(server_id: &str, object: &Map<String, Value>) -> io::Result<()> {
    for field in ["oauth", "headersHelper", "alwaysLoad", "channels"] {
        if object.contains_key(field) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "config field `mcp_servers.{server_id}.{field}` is not supported by Theseus"
                ),
            ));
        }
    }

    Ok(())
}

fn default_mcp_tools() -> Vec<String> {
    vec!["*".to_string()]
}

fn validate_mcp_server_id(server_id: &str) -> io::Result<()> {
    let valid = !server_id.is_empty()
        && server_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');

    if valid {
        return Ok(());
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "config field `mcp_servers` contains invalid server id `{server_id}`; allowed characters are [a-zA-Z0-9_-]"
        ),
    ))
}

fn read_string_field(object: &Map<String, Value>, key: &str) -> io::Result<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `{key}` must be a string"),
            )
        })
}

fn read_optional_string_array_field(
    object: &Map<String, Value>,
    key: &str,
) -> io::Result<Option<Vec<String>>> {
    if object.get(key).is_none() {
        return Ok(None);
    }

    read_string_array_field(object, key).map(Some)
}

fn read_string_array_field(object: &Map<String, Value>, key: &str) -> io::Result<Vec<String>> {
    let values = object.get(key).and_then(Value::as_array).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be an array of strings"),
        )
    })?;

    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("config field `{key}[{index}]` must be a string"),
                )
            })
        })
        .collect()
}

fn read_optional_string_map_field(
    object: &Map<String, Value>,
    key: &str,
) -> io::Result<BTreeMap<String, String>> {
    match object.get(key) {
        Some(Value::Object(values)) => values
            .iter()
            .map(|(name, value)| {
                let value = value.as_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("config field `{key}.{name}` must be a string"),
                    )
                })?;
                Ok((name.clone(), value.to_string()))
            })
            .collect(),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be an object"),
        )),
        None => Ok(BTreeMap::new()),
    }
}

fn read_shell_highlight(
    object: &Map<String, Value>,
    colors: &mut Palette,
) -> io::Result<Option<BTreeMap<String, Option<ShellHighlightStyle>>>> {
    let key = "shell_highlight";
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let values = value.as_object().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be an object"),
        )
    })?;

    values
        .iter()
        .map(|(name, value)| match value {
            Value::String(style) => Ok((
                name.clone(),
                Some(ShellHighlightStyle::single(
                    colors.resolve(style, &format!("shell_settings.{key}.{name}"))?,
                )),
            )),
            Value::Array(styles) => styles
                .iter()
                .enumerate()
                .map(|(index, style)| {
                    let tag = style.as_str().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("config field `{key}.{name}[{index}]` must be a string"),
                        )
                    })?;
                    colors.resolve(
                        tag,
                        &if styles.len() == 1 {
                            format!("shell_settings.{key}.{name}")
                        } else {
                            format!("shell_settings.{key}.{name}[{index}]")
                        },
                    )
                })
                .collect::<io::Result<Vec<_>>>()
                .map(ShellHighlightStyle::tags)
                .map(Some)
                .map(|style| (name.clone(), style)),
            Value::Null => Ok((name.clone(), None)),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `{key}.{name}` must be a string, array of strings, or null"),
            )),
        })
        .collect::<io::Result<BTreeMap<_, _>>>()
        .map(Some)
}

fn read_optional_bool_field(object: &Map<String, Value>, key: &str) -> io::Result<Option<bool>> {
    match object.get(key) {
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be a boolean"),
        )),
        None => Ok(None),
    }
}

fn read_bool_field(object: &Map<String, Value>, key: &str) -> io::Result<bool> {
    object.get(key).and_then(Value::as_bool).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be a boolean"),
        )
    })
}

fn read_optional_mcp_timeout_seconds(
    object: &Map<String, Value>,
    key: &str,
) -> io::Result<Option<usize>> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let milliseconds = read_usize_value(key, value)?;
    if milliseconds < 1000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be at least 1000 milliseconds"),
        ));
    }
    if milliseconds % 1000 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be a whole number of seconds in milliseconds"),
        ));
    }

    Ok(Some(milliseconds / 1000))
}

fn read_optional_header_map_field(
    object: &Map<String, Value>,
    key: &str,
) -> io::Result<BTreeMap<String, String>> {
    if object.get(key).is_none() {
        return Ok(BTreeMap::new());
    }

    read_string_map_field(object, key)
}

fn read_usize_field(object: &Map<String, Value>, key: &str) -> io::Result<usize> {
    let value = object.get(key).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("missing config field `{key}`"),
        )
    })?;
    read_usize_value(key, value)
}

fn read_optional_usize_field(object: &Map<String, Value>, key: &str) -> io::Result<Option<usize>> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    read_usize_value(key, value).map(Some)
}

fn read_usize_value(key: &str, value: &Value) -> io::Result<usize> {
    let number = value.as_u64().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be an unsigned integer"),
        )
    })?;

    usize::try_from(number).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must fit in usize: {err}"),
        )
    })
}

fn read_object_field(object: &Map<String, Value>, key: &str) -> io::Result<Map<String, Value>> {
    Ok(read_object_ref(object, key)?.clone())
}

fn read_object_ref<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> io::Result<&'a Map<String, Value>> {
    object.get(key).and_then(Value::as_object).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("config field `{key}` must be an object"),
        )
    })
}

fn read_string_map_field(
    object: &Map<String, Value>,
    key: &str,
) -> io::Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    for (header, value) in read_object_ref(object, key)? {
        HeaderName::from_bytes(header.as_bytes()).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `{key}` contains invalid header name `{header}`: {err}"),
            )
        })?;
        let value = value.as_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `{key}.{header}` must be a string"),
            )
        })?;
        HeaderValue::from_str(value).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config field `{key}.{header}` must be a valid header value: {err}"),
            )
        })?;
        let name = if header.eq_ignore_ascii_case("Authorization") {
            "Authorization"
        } else {
            header
        };
        if headers.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Duplicate Authorization header",
            ));
        }
    }
    Ok(headers)
}
