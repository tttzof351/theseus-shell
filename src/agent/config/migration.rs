//! Upgrade config sections without reserializing credentials, opaque request
//! bodies, or unrelated sections of the file.
use super::{AgentConfig, ConfigUpdate, jsonc_parse_options, models, palette::Palette};
use jsonc_parser::{CollectOptions, ast::Object, common::Ranged, parse_to_ast, tokens::Token};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn unique_keys(object: &Object<'_>, path: &str) -> io::Result<()> {
    let mut names = HashSet::new();
    for property in &object.properties {
        if !names.insert(property.name.as_str()) {
            return Err(invalid(format!("Duplicate key in {path}")));
        }
    }
    Ok(())
}

const ROUTER: &[&str] = &[
    "base_url",
    "retries",
    "connect_timeout_seconds",
    "request_timeout_seconds",
    "stream_idle_timeout_seconds",
    "body",
    "header",
];
const PROVIDERS: &[&str] = &[
    "openrouter",
    "custom",
    "chatgpt",
    "zai",
    "fireworks",
    "litellm",
];
const PLAN: &[&str] = &["chatgpt_account", "chatgpt_model"];

pub(super) fn normalize(text: &str) -> io::Result<Cow<'_, str>> {
    let (normalized, _) = normalize_sections(text)?;
    Ok(normalized)
}

struct SectionUpdates {
    add_custom: bool,
    add_litellm_usage: bool,
    migrate_image_input: bool,
    legacy_limit: Option<usize>,
    add_show_route: bool,
    workspace: bool,
    add_shell_history: bool,
    add_tool_output_lines: bool,
    add_message_backgrounds: bool,
    add_message_palette: bool,
    add_theme_fields: bool,
    add_palette: bool,
    add_auto_compact: bool,
    add_history_settings: bool,
}

// Only the old provider migration owns the .pre-providers.bak snapshot.
fn normalize_sections(text: &str) -> io::Result<(Cow<'_, str>, bool)> {
    let (providers, updates) = normalize_providers(text)?;
    let upgraded_providers = matches!(providers, Cow::Owned(_));
    if !updates.add_custom
        && !updates.add_litellm_usage
        && !updates.migrate_image_input
        && updates.legacy_limit.is_none()
        && !updates.workspace
        && !updates.add_show_route
        && !updates.add_shell_history
        && !updates.add_tool_output_lines
        && !updates.add_message_backgrounds
        && !updates.add_message_palette
        && !updates.add_theme_fields
        && !updates.add_palette
        && !updates.add_auto_compact
        && !updates.add_history_settings
    {
        return Ok((providers, upgraded_providers));
    }
    let root = jsonc_parser::cst::CstRootNode::parse(&providers, &jsonc_parse_options())
        .map_err(|e| invalid(e.to_string()))?;
    let object = root
        .object_value()
        .ok_or_else(|| invalid("Expected config object"))?;
    if updates.add_custom {
        migrate_custom(&object)?;
    }
    if updates.add_litellm_usage {
        object
            .object_value("llm_request_settings")
            .and_then(|settings| settings.object_value("litellm"))
            .ok_or_else(|| invalid("Expected llm_request_settings.litellm object"))?
            .append(
                "include_usage",
                models::DEFAULT_LITELLM_INCLUDE_USAGE.into(),
            );
    }
    if updates.migrate_image_input {
        migrate_image_input(&object)?;
    }
    if let Some(limit) = updates.legacy_limit {
        migrate_logging_limit(&object, limit)?;
    }
    if updates.add_auto_compact {
        object
            .object_value("agent_settings")
            .ok_or_else(|| invalid("Expected agent_settings object"))?
            .append("auto_compact", true.into());
    }
    if updates.add_history_settings {
        object.insert(
            1,
            "history_settings",
            super::config_input(serde_json::json!(crate::agent::HistorySettings::default())),
        );
    }
    if updates.add_show_route {
        let enabled = super::PromptSettings::default().show_route;
        if object.get("shell_settings").is_none() {
            object.insert(
                1,
                "shell_settings",
                super::config_input(serde_json::json!({"prompt": {"show_route": enabled}})),
            );
        } else {
            let prompt = object
                .object_value("shell_settings")
                .and_then(|shell| shell.object_value_or_create("prompt"))
                .ok_or_else(|| invalid("shell_settings.prompt must be an object"))?;
            prompt.append("show_route", enabled.into());
        }
    }
    if updates.workspace {
        if object.get("workspace_settings").is_none() {
            object.insert(
                1,
                "workspace_settings",
                super::config_input(serde_json::json!({"env":{}})),
            );
        }
        let section = object
            .object_value("workspace_settings")
            .ok_or_else(|| invalid("Expected workspace_settings object"))?;
        if section.get("env").is_none() {
            section.append("env", super::config_input(serde_json::json!({})));
        }
        let shell = object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?;
        let prompt = shell
            .object_value("prompt")
            .ok_or_else(|| invalid("Expected prompt object"))?;
        if prompt.get("show_workspace").is_none() {
            prompt.append("show_workspace", true.into());
        }
        for (section, key, folder) in [
            (object.object_value("skills"), "global_dirs", "skills"),
            (shell.object_value("completion"), "spec_dirs", "completions"),
        ] {
            if let Some(items) = section.and_then(|s| s.array_value(key)) {
                for item in items.elements() {
                    if let Some(lit) = item.as_string_lit()
                        && lit
                            .decoded_value()
                            .is_ok_and(|v| v == format!("~/.theseus/{folder}"))
                    {
                        lit.set_raw_value(format!(r#""$WORKSPACE/{folder}""#));
                    }
                }
            }
        }
    }
    if updates.add_shell_history {
        object
            .object_value("agent_settings")
            .and_then(|agent| agent.array_value("build_in_tools"))
            .ok_or_else(|| invalid("Expected build_in_tools array"))?
            .append("shell_history".into());
        object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?
            .append("save_command_output", true.into());
    }
    if updates.add_message_backgrounds {
        object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?
            .append("message_backgrounds", true.into());
    }
    if updates.add_palette {
        migrate_colors(&object);
    }
    if updates.add_message_palette {
        let colors = if updates.add_palette {
            Palette::default()
        } else {
            // Do not emit references to missing or redefined default colors.
            let value = jsonc_parser::parse_to_serde_value::<serde_json::Value>(
                &providers,
                &jsonc_parse_options(),
            )
            .map_err(|e| invalid(e.to_string()))?;
            Palette::read(value.as_object().expect("validated config object"))?
        };
        object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?
            .append(
                "message_palette",
                super::config_input(super::MessagePalette::default().to_json(&colors)),
            );
    }
    if updates.add_theme_fields {
        let shell = object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?;
        for key in super::themes::FIELDS {
            if shell.get(key).is_none() {
                let value = if key == "ui_colors" {
                    serde_json::json!({})
                } else {
                    serde_json::Value::Null
                };
                shell.append(key, super::config_input(value));
            }
        }
    }
    if updates.add_tool_output_lines {
        object
            .object_value("shell_settings")
            .ok_or_else(|| invalid("Expected shell_settings object"))?
            .append(
                "tool_output_lines",
                super::config_input(serde_json::Value::Null),
            );
    }
    Ok((Cow::Owned(root.to_string()), upgraded_providers))
}

// Run after moving legacy custom endpoints so the flag follows the selected model.
fn migrate_image_input(object: &jsonc_parser::cst::CstObject) -> io::Result<()> {
    let settings = object
        .object_value("llm_request_settings")
        .ok_or_else(|| invalid("Expected llm_request_settings"))?;
    let active = settings
        .get("provider")
        .and_then(|p| p.value()?.as_string_lit()?.decoded_value().ok());
    let legacy = object
        .object_value("agent_settings")
        .and_then(|s| s.object_value("image_input"))
        .and_then(|s| s.get("enable"));
    let enabled = if let Some(property) = legacy {
        let flag = property
            .value()
            .and_then(|v| v.as_boolean_lit())
            .ok_or_else(|| invalid("agent_settings.image_input.enable must be a boolean"))?;
        let value = flag.value();
        property.remove();
        value
    } else {
        false
    };
    for &name in PROVIDERS {
        if let Some(section) = settings.object_value(name)
            && section.get("image_input").is_none()
        {
            section.append(
                "image_input",
                (enabled && active.as_deref() == Some(name)).into(),
            );
        }
    }
    Ok(())
}

fn migrate_custom(object: &jsonc_parser::cst::CstObject) -> io::Result<()> {
    let settings = object
        .object_value("llm_request_settings")
        .ok_or_else(|| invalid("Expected llm_request_settings"))?;
    let router = settings
        .object_value("openrouter")
        .ok_or_else(|| invalid("Expected openrouter settings"))?;
    let string = |obj: &jsonc_parser::cst::CstObject, key: &str| {
        obj.get(key)?.value()?.as_string_lit()?.decoded_value().ok()
    };
    let defaults = AgentConfig::default_empty().llm_request_settings;
    if string(&router, "base_url").is_some_and(|url| url != models::DEFAULT_BASE_URL) {
        // Rename in place so even comments within opaque request bodies survive.
        // Never copy credentials from a private endpoint to OpenRouter.
        settings
            .get("openrouter")
            .and_then(|p| p.name()?.as_string_lit())
            .ok_or_else(|| invalid("Expected openrouter property"))?
            .set_raw_value(r#""custom""#.into());
        if string(&settings, "provider").as_deref() == Some("openrouter") {
            settings.get("provider").unwrap().set_value("custom".into());
        }
        settings.append(
            "openrouter",
            super::config_input(serde_json::json!(defaults.openrouter)),
        );
    } else {
        settings.append(
            "custom",
            super::config_input(serde_json::json!(defaults.custom)),
        );
    }
    Ok(())
}

fn migrate_colors(object: &jsonc_parser::cst::CstObject) {
    let colors = Palette::default();
    object.insert(1, "palette", super::config_input(colors.to_json()));
    let Some(shell) = object.object_value("shell_settings") else {
        return;
    };
    // Edit only individual string literals, retaining array comments and spacing.
    let replace = |node: jsonc_parser::cst::CstNode| {
        if let Some(literal) = node.as_string_lit()
            && let Ok(old) = literal.decoded_value()
            && let Some(reference) = colors.legacy_reference(&old)
        {
            literal.set_raw_value(serde_json::json!(reference).to_string());
        }
    };
    for key in ["shell_highlight", "message_palette"] {
        if let Some(section) = shell.object_value(key) {
            for value in section.properties().iter().filter_map(|p| p.value()) {
                if let Some(array) = value.as_array() {
                    for item in array.elements() {
                        replace(item);
                    }
                } else {
                    replace(value);
                }
            }
        }
    }
}

fn migrate_logging_limit(object: &jsonc_parser::cst::CstObject, limit: usize) -> io::Result<()> {
    let old = object
        .object_value("agent_settings")
        .and_then(|s| s.get("max_resume_traj"))
        .ok_or_else(|| invalid("Could not move max_resume_traj"))?;
    if let Some(prop) = object.get("logging_settings") {
        let section = prop
            .object_value()
            .ok_or_else(|| invalid("logging_settings must be an object"))?;
        if section.get("max_trajectories").is_none() {
            section.append(
                "max_trajectories",
                super::config_input(serde_json::json!(limit)),
            );
        }
    } else {
        let settings = crate::logging::LoggingSettings {
            max_trajectories: limit,
            ..Default::default()
        };
        object.insert(
            1,
            "logging_settings",
            super::config_input(serde_json::json!(settings)),
        );
    }
    old.remove();
    Ok(())
}

fn normalize_providers(text: &str) -> io::Result<(Cow<'_, str>, SectionUpdates)> {
    let parsed = parse_to_ast(
        text,
        &CollectOptions {
            tokens: true,
            ..Default::default()
        },
        &jsonc_parse_options(),
    )
    .map_err(|e| invalid(format!("config must be valid JSONC: {e}")))?;
    let root = parsed
        .value
        .as_ref()
        .and_then(|v| v.as_object())
        .ok_or_else(|| invalid("config root must be an object"))?;
    unique_keys(root, "config")?;
    let legacy_limit = root
        .get_object("agent_settings")
        .and_then(|s| s.get("max_resume_traj"))
        .map(|p| {
            p.value
                .text(text)
                .parse::<usize>()
                .map_err(|_| invalid("max_resume_traj must be an unsigned integer"))
        })
        .transpose()?;
    for key in [
        "agent_settings",
        "logging_settings",
        "palette",
        "history_settings",
        "workspace_settings",
        "shell_settings",
    ] {
        if let Some(section) = root.get_object(key) {
            unique_keys(section, key)?;
        }
    }
    let shell = root.get_object("shell_settings");
    if let Some(styles) = shell.and_then(|s| s.get_object("shell_highlight")) {
        unique_keys(styles, "shell_settings.shell_highlight")?;
    }
    if let Some(ui) = shell.and_then(|s| s.get_object("ui_colors")) {
        unique_keys(ui, "shell_settings.ui_colors")?;
    }
    if let Some(palette) = shell.and_then(|s| s.get_object("message_palette")) {
        unique_keys(palette, "shell_settings.message_palette")?;
    }
    let prompt = shell.and_then(|s| s.get_object("prompt"));
    if let Some(prompt) = prompt {
        unique_keys(prompt, "shell_settings.prompt")?;
    }
    // The new output preference also distinguishes an explicit opt-out from
    // an old default allowlist. Never re-enable a tool removed after migration.
    let old_tools = ["read_file", "write_file", "edit_file", "bash"];
    let add_shell_history = shell.is_none_or(|s| s.get("save_command_output").is_none())
        && root
            .get_object("agent_settings")
            .and_then(|a| a.get_array("build_in_tools"))
            .is_some_and(|tools| {
                tools.elements.len() == old_tools.len()
                    && old_tools.iter().all(|name| {
                        tools
                            .elements
                            .iter()
                            .any(|v| v.as_string_lit().is_some_and(|s| s.value == *name))
                    })
            });
    let workspace = root.get_object("workspace_settings");
    if let Some(env) = workspace.and_then(|s| s.get_object("env")) {
        unique_keys(env, "workspace_settings.env")?;
    }
    let old_paths = [
        (
            root.get_object("skills"),
            "global_dirs",
            "~/.theseus/skills",
        ),
        (
            shell.and_then(|s| s.get_object("completion")),
            "spec_dirs",
            "~/.theseus/completions",
        ),
    ]
    .into_iter()
    .any(|(section, key, old)| {
        section.and_then(|s| s.get_array(key)).is_some_and(|a| {
            a.elements
                .iter()
                .any(|v| v.as_string_lit().is_some_and(|s| s.value == old))
        })
    });
    let settings = root
        .get_object("llm_request_settings")
        .ok_or_else(|| invalid("config field `llm_request_settings` must be an object"))?;
    unique_keys(settings, "llm_request_settings")?;
    let image_input = root
        .get_object("agent_settings")
        .and_then(|s| s.get_object("image_input"));
    if let Some(limits) = image_input {
        unique_keys(limits, "agent_settings.image_input")?;
    }
    let updates = SectionUpdates {
        migrate_image_input: settings.get("openrouter").is_none()
            || image_input.is_some_and(|s| s.get("enable").is_some())
            || PROVIDERS.iter().any(|key| {
                settings
                    .get_object(key)
                    .is_some_and(|s| s.get("image_input").is_none())
            }),
        add_custom: settings.get("custom").is_none(),
        add_litellm_usage: settings
            .get_object("litellm")
            .is_some_and(|section| section.get("include_usage").is_none()),
        workspace: old_paths
            || workspace.is_none_or(|s| s.get("env").is_none())
            || prompt.is_none_or(|p| p.get("show_workspace").is_none()),
        add_palette: root.get("palette").is_none(),
        add_auto_compact: root
            .get_object("agent_settings")
            .is_some_and(|s| s.get("auto_compact").is_none()),
        add_history_settings: root.get("history_settings").is_none(),
        add_shell_history,
        add_message_backgrounds: shell.is_none_or(|s| s.get("message_backgrounds").is_none()),
        add_theme_fields: shell
            .is_none_or(|s| super::themes::FIELDS.iter().any(|key| s.get(key).is_none())),
        add_message_palette: shell.is_none_or(|s| s.get("message_palette").is_none()),
        add_tool_output_lines: shell.is_none_or(|s| s.get("tool_output_lines").is_none()),
        legacy_limit,
        add_show_route: prompt.is_none_or(|p| p.get("show_route").is_none()),
    };
    if let Some(skills) = root.get_object("skills") {
        unique_keys(skills, "skills")?;
    }
    if let Some(web) = root.get_object("web_search") {
        unique_keys(web, "web_search")?;
    }
    for key in ["zai", "fireworks", "litellm", "custom"] {
        if let Some(section) = settings.get_object(key) {
            unique_keys(section, &format!("llm_request_settings.{key}"))?;
        }
    }
    if settings.get("openrouter").is_some() || settings.get("chatgpt").is_some() {
        if ROUTER
            .iter()
            .chain(PLAN)
            .any(|key| settings.get(key).is_some())
        {
            return Err(invalid(
                "Mixed flat and nested provider fields in llm_request_settings. Resolve the conflict before starting Theseus.",
            ));
        }
        for key in ["openrouter", "chatgpt"] {
            let section = settings
                .get_object(key)
                .ok_or_else(|| invalid(format!("llm_request_settings.{key} must be an object")))?;
            unique_keys(section, key)?;
        }
        return Ok((Cow::Borrowed(text), updates));
    }

    // Move whole properties including their leading comments. Locate commas by
    // token range so commas in strings, URLs and comments remain untouched.
    let tokens = parsed.tokens.expect("token collection enabled");
    let mut outer = Vec::new();
    let mut router = Vec::new();
    let mut plan = vec![format!(
        r#""base_url": "{}""#,
        models::CHATGPT_RESPONSES_URL
    )];
    let mut start = settings.start() + 1;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if settings.get("provider").is_none() {
        outer.push(r#""provider": "openrouter""#.to_string());
    }
    for prop in &settings.properties {
        let key = prop.name.as_str();
        let mut field = text[start..prop.start()].trim().to_owned();
        if !field.is_empty() {
            field.push_str(newline);
            field.push_str("    ");
        }
        match key {
            "chatgpt_account" | "chatgpt_model" => {
                field.push_str(&format!(r#""{}""#, key.trim_start_matches("chatgpt_")));
                field.push_str(&text[prop.name.end()..prop.end()]);
            }
            _ => field.push_str(prop.text(text)),
        }
        let next = tokens.partition_point(|t| t.start() < prop.end());
        start = prop.end();
        if let Some(comma) = tokens.get(next).filter(|t| matches!(t.token, Token::Comma)) {
            field.push_str(&text[start..comma.start()]);
            start = comma.end();
        }
        if ROUTER.contains(&key) {
            router.push(field);
        } else if PLAN.contains(&key) {
            plan.push(field);
        } else {
            outer.push(field);
        }
    }
    for key in [
        "retries",
        "connect_timeout_seconds",
        "stream_idle_timeout_seconds",
    ] {
        if let Some(prop) = settings.get(key) {
            plan.push(format!(r#""{key}": {}"#, prop.value.text(text)));
        } else if key == "stream_idle_timeout_seconds" {
            plan.push(format!(
                r#""{key}": {}"#,
                models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS
            ));
        }
    }
    let tail = &text[start..settings.end() - 1];
    let section = |fields: Vec<String>, indent: &str| {
        let lines = fields
            .into_iter()
            .map(|field| {
                let extra = if indent.len() > 4 { "  " } else { "" };
                format!("{indent}{}", field.replace('\n', &format!("\n{extra}")))
            })
            .collect::<Vec<_>>()
            .join(&format!(",{newline}"));
        format!("{{{newline}{lines}{newline}{}}}", &indent[2..])
    };
    outer.push(format!(r#""openrouter": {}"#, section(router, "      ")));
    outer.push(format!(r#""chatgpt": {}"#, section(plan, "      ")));
    let mut result = text.to_owned();
    let mut replacement = section(outer, "    ");
    if !tail.trim().is_empty() {
        replacement.insert_str(replacement.len() - 1, tail);
    }
    result.replace_range(settings.start()..settings.end(), &replacement);
    Ok((Cow::Owned(result), updates))
}

pub(super) fn load(path: &Path) -> io::Result<AgentConfig> {
    let original = fs::read_to_string(path)?;
    if let Cow::Borrowed(current) = normalize(&original)? {
        return AgentConfig::parse_normalized(current);
    }

    migrate_locked(path)
}

// Re-read under the same short-lived lock used by /config and OAuth refresh.
fn migrate_locked(path: &Path) -> io::Result<AgentConfig> {
    let update = ConfigUpdate::start(path)?;
    let latest = update.read()?;
    match prepare(&update, &latest)? {
        Cow::Borrowed(current) => AgentConfig::parse_normalized(current),
        Cow::Owned(migrated) => update.commit(&migrated),
    }
}

pub(super) fn prepare<'a>(update: &ConfigUpdate, latest: &'a str) -> io::Result<Cow<'a, str>> {
    let (normalized, upgraded_providers) = normalize_sections(latest)?;
    if let Cow::Owned(migrated) = &normalized {
        AgentConfig::parse_normalized(migrated)?;
        if upgraded_providers {
            let backup = update.path().with_added_extension("pre-providers.bak");
            backup_original(&backup, latest)?;
        }
    }
    Ok(normalized)
}

fn backup_original(backup: &Path, latest: &str) -> io::Result<()> {
    // A crash after syncing the backup may leave the flat original in place.
    // Only reuse a byte-identical backup, never overwrite one.
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(backup)
    {
        Ok(file) => file,
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(backup)?.is_file()
                && fs::read(backup)? == latest.as_bytes() =>
        {
            return Ok(());
        }
        Err(e) => {
            let hint = if e.kind() == io::ErrorKind::AlreadyExists {
                " Move the existing backup before retrying."
            } else {
                ""
            };
            return Err(io::Error::new(
                e.kind(),
                format!(
                    "Cannot back up config to {} ({e}). Original unchanged.{hint}",
                    backup.display()
                ),
            ));
        }
    };
    if let Err(e) = file
        .write_all(latest.as_bytes())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(backup);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, config::Provider};
    use serde_json::Value;
    use std::{
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
        time::Duration,
    };

    const LEGACY: &str = r#"{
  // global comment
  "llm_request_settings": {
    "base_url": "https://proxy.test/a//b",
    "retries": 7, // custom budget
    "request_timeout_seconds": 123,
    "connect_timeout_seconds": 9,
    "body": { /* nested */ "model": "router/model", "provider": {"order":["a","b"]}, "custom":"x, // y", },
    "header": {"Authorization": "Bearer fixture", "X-Other": "v"},
    "extension": [1,2], /* end */
  },
  "agent_settings": {"max_turns": 5, "max_context_tokens": 8192, "max_tool_output_bytes": 512,
    "max_resume_traj": 5, "build_in_tools": [], "system_prompt": ["example"]},
  "skills": { /* preserve */ "enabled": false, "project_dirs": [] },
  "mcp_servers": {},
  "other": {"base_url": "keep", "header": 1}
}"#;

    struct File(PathBuf);
    impl File {
        fn new(text: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("theseus-config-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("config.jsonc");
            fs::write(&path, text).unwrap();
            Self(path)
        }
        fn backup(&self) -> PathBuf {
            self.0.with_added_extension("pre-providers.bak")
        }
    }
    impl Drop for File {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    #[test]
    fn litellm_usage_migrates_once_and_preserves_explicit_values() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        for name in ["zai", "fireworks", "custom", "openrouter", "chatgpt"] {
            assert!(settings[name].get("include_usage").is_none());
        }
        let section = &mut settings["litellm"];
        assert_eq!(
            section.as_object_mut().unwrap().remove("include_usage"),
            Some(true.into())
        );
        section["base_url"] = "https://gateway.test/v1".into();
        section["api_key"] = "sk-fixture".into();
        let original = root
            .to_string()
            .replace(r#""litellm":{"#, r#""litellm":{/* preserve */"#);
        let file = File::new(&original);
        let config = load(&file.0).unwrap();
        assert_eq!(config.llm_request_settings.provider, Provider::OpenRouter);
        let text = fs::read_to_string(&file.0).unwrap();
        assert!(text.contains("/* preserve */"));
        assert!(matches!(normalize(&text).unwrap(), Cow::Borrowed(_)));
        let migrated: Value =
            jsonc_parser::parse_to_serde_value(&text, &jsonc_parse_options()).unwrap();
        root["llm_request_settings"]["litellm"]["include_usage"] = true.into();
        assert_eq!(migrated, root);
        for value in [
            Value::Bool(false),
            Value::Null,
            Value::String("true".into()),
        ] {
            root["llm_request_settings"]["litellm"]["include_usage"] = value.clone();
            let original = root.to_string();
            let file = File::new(&original);
            let result = load(&file.0);
            if value.is_string() {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("litellm.include_usage")
                );
            } else {
                let saved: Value = serde_json::from_str(&result.unwrap().to_jsonc()).unwrap();
                assert_eq!(
                    saved["llm_request_settings"]["litellm"].get("include_usage"),
                    Some(&value)
                );
            }
            assert_eq!(fs::read_to_string(&file.0).unwrap(), original);
        }
    }

    #[test]
    fn image_input_migrates_once_to_the_active_provider_and_keeps_limits() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        for &name in PROVIDERS {
            assert_eq!(
                settings[name]
                    .as_object_mut()
                    .unwrap()
                    .remove("image_input"),
                Some(Value::Bool(false))
            );
        }
        settings["provider"] = "zai".into();
        settings["zai"]["model"] = "example".into();
        settings["zai"]["api_key"] = "fixture".into();
        root["agent_settings"]["image_input"] = serde_json::json!({
            "enable":true, "max_width":320, "max_height":240
        });
        let file = File::new(&format!("// retained\n{root}"));
        let config = load(&file.0).unwrap();
        let text = fs::read_to_string(&file.0).unwrap();
        assert!(text.starts_with("// retained"));
        assert!(!file.backup().exists());
        assert!(matches!(normalize(&text).unwrap(), Cow::Borrowed(_)));
        let migrated: Value =
            jsonc_parser::parse_to_serde_value(&text, &jsonc_parse_options()).unwrap();
        assert_eq!(
            migrated["agent_settings"]["image_input"],
            serde_json::json!({"max_width":320,"max_height":240})
        );
        for &name in PROVIDERS {
            assert_eq!(
                migrated["llm_request_settings"][name]["image_input"],
                name == "zai"
            );
        }
        assert!(
            Agent::new(config)
                .status_text()
                .contains("| **image input** | enabled (320×240) |")
        );

        root["llm_request_settings"]["zai"]["image_input"] = false.into();
        root["llm_request_settings"]["chatgpt"]["image_input"] = true.into();
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(config.llm_request_settings.chatgpt.image_input);
        assert!(
            Agent::new(config)
                .status_text()
                .contains("| **image input** | disabled |")
        );
    }

    #[test]
    fn invalid_image_flags_leave_the_original_config_untouched() {
        for path in [
            "/agent_settings/image_input/enable",
            "/llm_request_settings/custom/image_input",
        ] {
            let mut root: Value =
                serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
            root["agent_settings"]["image_input"]["enable"] = true.into();
            *root.pointer_mut(path).unwrap() = "yes".into();
            let original = root.to_string();
            let file = File::new(&original);
            assert!(load(&file.0).unwrap_err().to_string().contains("boolean"));
            assert_eq!(fs::read_to_string(&file.0).unwrap(), original);
        }
    }

    #[test]
    fn theme_migration_keeps_user_colors_and_is_idempotent() {
        let mut old: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let shell = old["shell_settings"].as_object_mut().unwrap();
        shell.remove("background");
        shell.remove("cursor");
        shell.remove("ui_colors");
        shell.insert("foreground".into(), "#palette:blue".into());
        let text = format!("// keep me\n{old}");
        let migrated = normalize(&text).unwrap();
        let root: Value =
            jsonc_parser::parse_to_serde_value(&migrated, &super::jsonc_parse_options()).unwrap();
        let settings = &root["shell_settings"];
        assert!(settings.get("background").unwrap().is_null());
        assert!(settings.get("cursor").unwrap().is_null());
        assert_eq!(settings["foreground"], "#palette:blue");
        assert_eq!(old["palette"], root["palette"]);
        assert!(migrated.contains("// keep me"));
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
        for bad in ["blue", "#invalid", "#palette:missing"] {
            old["shell_settings"]["background"] = bad.into();
            assert!(
                AgentConfig::from_jsonc(&old.to_string())
                    .unwrap_err()
                    .to_string()
                    .contains("shell_settings.background")
            );
        }
    }

    #[test]
    fn generated_palette_uses_fixed_rgb_and_existing_palettes_stay_intact() {
        let original = AgentConfig::default_empty();
        let mut value: Value = serde_json::from_str(&original.to_jsonc()).unwrap();
        let palette = value["palette"].as_object_mut().unwrap();
        assert_eq!(palette.len(), 20);
        assert!(
            palette
                .values()
                .all(|v| v.as_str().unwrap().starts_with('#'))
        );
        assert_eq!(palette["orange"], "#FF8700");
        assert_eq!(palette["bright-magenta"], "#BF5AF2");
        assert_eq!(
            value["shell_settings"]["shell_highlight"]["keyword"],
            "#palette:bright-magenta"
        );
        assert_eq!(
            original.shell_settings.shell_highlight["keyword"]
                .as_ref()
                .unwrap()
                .tags_slice(),
            ["#bf5af2"]
        );
        for (key, color) in value["palette"].as_object_mut().unwrap() {
            if !key.starts_with("pale-") {
                *color = key.clone().into();
            }
        }
        let source = value.to_string();
        assert!(matches!(normalize(&source).unwrap(), Cow::Borrowed(_)));
    }

    #[test]
    fn palette_migration_only_replaces_matching_colors_in_shell_settings() {
        let source = LEGACY.replace(
            r#""skills":"#,
            r##"
          "shell_settings": {
            "shell_highlight": {
              "command": null,
              "keyword": ["bold", /* important */ "Bright-Magenta"],
              "comment": "dim",
              "string": "green"
            },
            "message_palette": {
              "tool_output": "#eaf3ff",
              "llm_reasoning": "#AB09cD",
              "llm_content": null
            }
          },
          "unrelated": "green",
          "skills":"##,
        );
        let file = File::new(&source);
        let before = load(&file.0).unwrap();
        let text = fs::read_to_string(&file.0).unwrap();
        assert!(text.contains(r##"["bold", /* important */ "#palette:bright-magenta"]"##));
        assert!(text.contains(r#""unrelated": "green""#));
        let parsed =
            jsonc_parser::parse_to_serde_value::<Value>(&text, &jsonc_parse_options()).unwrap();
        assert_eq!(parsed["palette"]["green"], "#26A439");
        assert_eq!(parsed["palette"]["pale-blue"], "#EAF3FF");
        let shell = &parsed["shell_settings"];
        assert_eq!(shell["shell_highlight"]["string"], "#palette:green");
        assert_eq!(shell["shell_highlight"]["comment"], "dim");
        assert_eq!(shell["shell_highlight"]["command"], Value::Null);
        assert_eq!(
            shell["message_palette"]["tool_output"],
            "#palette:pale-blue"
        );
        assert_eq!(shell["message_palette"]["llm_reasoning"], "#AB09cD");
        assert_eq!(shell["message_palette"]["llm_content"], Value::Null);
        assert!(matches!(normalize(&text).unwrap(), Cow::Borrowed(_)));
        assert_eq!(load(&file.0).unwrap(), before);
        assert_eq!(fs::read_to_string(&file.0).unwrap(), text);
    }

    #[test]
    fn palette_references_resolve_in_styles_and_backgrounds_and_survive_save() {
        use crate::terminal_renderer::TerminalColor;
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        root["palette"] =
            serde_json::json!({"Accent": "#ab12Cd", "Another": "#ab12cd", "muted": "bright-black"});
        root["shell_settings"]["shell_highlight"] = serde_json::json!({
            "keyword":["bold", "#palette:Accent"], "string":"#C678DD", "comment":"#palette:muted"
        });
        root["shell_settings"]["message_palette"] = serde_json::json!({
            "user":"#palette:Another", "tool_call":"#palette:Another", "tool_output":"blue", "llm_content":"#palette:muted", "llm_reasoning": "#AB12CD"
        });
        let file = File::new(&root.to_string());
        let config = load(&file.0).unwrap();
        let shell = &config.shell_settings;
        assert_eq!(
            shell.shell_highlight["keyword"]
                .as_ref()
                .unwrap()
                .tags_slice(),
            ["bold", "#ab12cd"]
        );
        assert_eq!(
            shell.message_palette.tool_call,
            Some(TerminalColor::Rgb(171, 18, 205))
        );
        assert_eq!(shell.message_palette.tool_output, Some(TerminalColor::Blue));
        assert_eq!(
            shell.message_palette.llm_content,
            Some(TerminalColor::BrightBlack)
        );
        assert_eq!(fs::read_to_string(&file.0).unwrap(), root.to_string());
        config.save_at(&file.0).unwrap();
        assert_eq!(load(&file.0).unwrap(), config);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&file.0).unwrap()).unwrap();
        assert_eq!(saved["palette"], root["palette"]);
        assert_eq!(
            saved["shell_settings"]["message_palette"],
            root["shell_settings"]["message_palette"]
        );
        assert_eq!(
            saved["shell_settings"]["shell_highlight"]["keyword"][1],
            "#palette:Accent"
        );
    }

    #[test]
    fn invalid_palette_or_reference_never_writes_partial_migrations() {
        for (fragment, field) in [
            (r#""palette":null"#, "palette"),
            (r#""palette":{"a":"red","a":"blue"}"#, "palette"),
            (r##""palette":{"a":"#palette:b","b":"red"}"##, "palette.a"),
            (r##""palette":{"a":"#00ZZ00"}"##, "palette.a"),
            (r##""palette":{"a":"bold"}"##, "palette.a"),
            (
                r##""shell_settings":{"shell_highlight":{"keyword":["bold","#palette:missing"]}}"##,
                "shell_highlight.keyword[1]",
            ),
            (
                r##""shell_settings":{"message_palette":{"tool_call":"#palette:missing"}}"##,
                "message_palette.tool_call",
            ),
        ] {
            let source = LEGACY.replacen('{', &format!("{{{fragment},"), 1);
            let file = File::new(&source);
            let err = load(&file.0).unwrap_err();
            assert!(err.to_string().contains(field), "{err}");
            assert_eq!(fs::read_to_string(&file.0).unwrap(), source);
            assert!(!file.backup().exists());
        }
    }

    #[test]
    fn message_palette_migrates_once_and_supports_partial_overrides() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let shell = value["shell_settings"].as_object_mut().unwrap();
        let defaults = shell.remove("message_palette").unwrap();
        assert_eq!(
            defaults,
            serde_json::json!({
                "user": null, "tool_call": "#palette:pale-orange", "tool_output": "#palette:pale-blue",
                "llm_content": "#palette:pale-green", "llm_reasoning": "#palette:pale-green"
            })
        );
        shell.insert("message_backgrounds".into(), false.into());
        let file = File::new(&format!("// keep\n{value}"));
        let config = load(&file.0).unwrap();
        assert!(!config.shell_settings.message_backgrounds);
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(migrated.starts_with("// keep"));
        let parsed =
            jsonc_parser::parse_to_serde_value::<Value>(&migrated, &jsonc_parse_options()).unwrap();
        assert_eq!(parsed["shell_settings"]["message_palette"], defaults);
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));

        value["shell_settings"]["message_palette"] = serde_json::json!({
            "tool_call": null, "llm_content": "#aB01cD"
        });
        let file = File::new(&value.to_string());
        let config = load(&file.0).unwrap();
        let palette = config.shell_settings.message_palette;
        assert_eq!(palette.user, None);
        assert_eq!(palette.tool_call, None);
        assert_eq!(
            palette.tool_output,
            Some(crate::terminal_renderer::TerminalColor::Rgb(234, 243, 255))
        );
        assert_eq!(
            palette.llm_content,
            Some(crate::terminal_renderer::TerminalColor::Rgb(171, 1, 205))
        );
        assert_eq!(
            palette.llm_reasoning,
            Some(crate::terminal_renderer::TerminalColor::Rgb(234, 248, 238))
        );
        assert_eq!(fs::read_to_string(&file.0).unwrap(), value.to_string());
        assert_eq!(
            AgentConfig::from_jsonc(&config.to_jsonc())
                .unwrap()
                .shell_settings
                .message_palette,
            palette
        );
    }

    #[test]
    fn invalid_palettes_report_the_setting_without_rewriting_the_config() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        value["shell_settings"]
            .as_object_mut()
            .unwrap()
            .remove("message_backgrounds");
        for invalid in [
            "false",
            "null",
            r#"{"unknown":null}"#,
            r#"{"tool_call":42}"#,
            r##"{"tool_output":"#123"}"##,
            r#"{"llm_content":"112233"}"#,
            r##"{"llm_content":"#ZX1234"}"##,
            r#"{"llm_content":null,"llm_content":null}"#,
        ] {
            value["shell_settings"]["message_palette"] = "invalid".into();
            let text = value.to_string().replace("\"invalid\"", invalid);
            let file = File::new(&text);
            let error = load(&file.0).unwrap_err();
            assert!(
                error.to_string().contains("shell_settings.message_palette"),
                "{error}"
            );
            assert_eq!(fs::read_to_string(&file.0).unwrap(), text);
        }
    }

    #[test]
    fn auto_compact_defaults_on_and_preserves_an_explicit_opt_out() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let agent = value["agent_settings"].as_object_mut().unwrap();
        assert_eq!(agent.remove("auto_compact"), Some(Value::from(true)));
        let file = File::new(&format!("// keep\n{value}"));
        assert!(load(&file.0).unwrap().agent_settings.auto_compact);
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(migrated.starts_with("// keep"));
        assert!(migrated.contains(r#""auto_compact": true"#));
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
        value["agent_settings"]["auto_compact"] = false.into();
        let file = File::new(&value.to_string());
        assert!(!load(&file.0).unwrap().agent_settings.auto_compact);
        assert_eq!(fs::read_to_string(&file.0).unwrap(), value.to_string());
        value["agent_settings"]["auto_compact"] = "false".into();
        assert!(AgentConfig::from_jsonc(&value.to_string()).is_err());
    }

    #[test]
    fn message_backgrounds_default_on_and_preserve_an_explicit_opt_out() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let shell = value["shell_settings"].as_object_mut().unwrap();
        assert_eq!(shell.remove("message_backgrounds"), Some(Value::from(true)));
        let file = File::new(&format!("// keep\n{value}"));
        assert!(load(&file.0).unwrap().shell_settings.message_backgrounds);
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(migrated.starts_with("// keep"));
        assert!(migrated.contains(r#""message_backgrounds": true"#));
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
        value["shell_settings"]["message_backgrounds"] = false.into();
        let file = File::new(&value.to_string());
        assert!(!load(&file.0).unwrap().shell_settings.message_backgrounds);
        assert_eq!(fs::read_to_string(&file.0).unwrap(), value.to_string());
        value["shell_settings"]["message_backgrounds"] = "false".into();
        assert!(AgentConfig::from_jsonc(&value.to_string()).is_err());
    }

    #[test]
    fn tool_output_lines_is_explicit_and_preserves_existing_limits() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let shell = value["shell_settings"].as_object_mut().unwrap();
        assert_eq!(shell.remove("tool_output_lines"), Some(Value::from(5)));
        let file = File::new(&format!("// keep\n{value}"));
        assert_eq!(
            load(&file.0).unwrap().shell_settings.tool_output_lines,
            None
        );
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(migrated.starts_with("// keep"));
        assert!(migrated.contains(r#""tool_output_lines": null"#));
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
        for limit in [None, Some(0), Some(12)] {
            value["shell_settings"]["tool_output_lines"] = serde_json::json!(limit);
            let file = File::new(&value.to_string());
            let config = load(&file.0).unwrap();
            assert_eq!(config.shell_settings.tool_output_lines, limit);
            assert_eq!(fs::read_to_string(&file.0).unwrap(), value.to_string());
        }
        for invalid in [
            Value::from(-1),
            Value::from(false),
            Value::from("5"),
            Value::from(1.5),
        ] {
            value["shell_settings"]["tool_output_lines"] = invalid;
            let err = AgentConfig::from_jsonc(&value.to_string()).unwrap_err();
            assert!(err.to_string().contains("shell_settings.tool_output_lines"));
        }
    }

    #[test]
    fn history_limits_are_explicit_after_upgrade_and_respect_partial_overrides() {
        let default = serde_json::json!({
            "max_entries":10000,"max_shared_entries":1000,
            "max_output_size_kb":64,"max_total_output_size_mb":50
        });
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        assert_eq!(value["history_settings"], default);
        value.as_object_mut().unwrap().remove("history_settings");
        let file = File::new(&format!("// keep\n{value}"));
        let config = load(&file.0).unwrap();
        assert_eq!(config.history_settings, Default::default());
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(migrated.starts_with("// keep"));
        let updated =
            jsonc_parser::parse_to_serde_value::<Value>(&migrated, &jsonc_parse_options()).unwrap();
        assert_eq!(updated["history_settings"], default);
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
        assert!(!file.backup().exists());
        value["history_settings"] =
            serde_json::json!({"max_shared_entries":0,"max_output_size_kb":128});
        let config = AgentConfig::from_jsonc(&value.to_string()).unwrap();
        assert_eq!(
            config.history_settings,
            crate::agent::HistorySettings {
                max_shared_entries: 0,
                max_output_size_kb: 128,
                ..Default::default()
            }
        );
        for bad in [
            r#"{"max_entries":-1}"#,
            r#"{"max_entries":1,"max_entries":2}"#,
            r#"{"unknown":1}"#,
            "[]",
            r#"{"max_output_size_kb":1.5}"#,
            "null",
        ] {
            let text = LEGACY.replacen('{', &format!("{{\"history_settings\":{bad},"), 1);
            let file = File::new(&text);
            assert!(load(&file.0).is_err());
            assert_eq!(fs::read_to_string(&file.0).unwrap(), text);
        }
    }

    #[test]
    fn shell_history_upgrades_only_the_old_default_once() {
        let old = LEGACY.replace(
            r#""build_in_tools": []"#,
            r#""build_in_tools": ["bash", /* keep */ "read_file", "write_file", "edit_file"]"#,
        );
        let file = File::new(&old);
        let config = load(&file.0).unwrap();
        assert!(config.shell_history_enabled());
        let text = fs::read_to_string(&file.0).unwrap();
        assert!(text.contains("/* keep */"));
        assert!(text.contains("save_command_output"));
        assert!(matches!(normalize(&text).unwrap(), Cow::Borrowed(_)));
        let disabled = text.replace(r#""shell_history""#, "");
        assert!(
            !AgentConfig::from_jsonc(&disabled)
                .unwrap()
                .shell_history_enabled()
        );
        for tools in [r#"[]"#, r#"["bash"]"#, r#"["read_file", "bash"]"#] {
            let source = LEGACY.replace(
                r#""build_in_tools": []"#,
                &format!(r#""build_in_tools": {tools}"#),
            );
            assert!(
                !AgentConfig::from_jsonc(&source)
                    .unwrap()
                    .shell_history_enabled()
            );
        }
    }

    #[test]
    fn flat_config_migrates_once_preserving_comments_mode_and_original() {
        let file = File::new(LEGACY);
        fs::set_permissions(&file.0, fs::Permissions::from_mode(0o640)).unwrap();
        let init = AgentConfig::load_or_create_at(&file.0).unwrap();
        assert!(!init.created);
        assert!(!init.config.skills.enabled);
        assert!(init.config.skills.project_dirs.is_empty());
        let settings = &init.config.llm_request_settings;
        assert_eq!(settings.provider, Provider::Custom);
        let router = &settings.custom;
        assert_eq!(router.base_url, "https://proxy.test/a//b");
        assert_eq!(router.header["Authorization"], "Bearer fixture");
        assert_eq!(router.header["X-Other"], "v");
        assert_eq!(router.body["provider"]["order"][1], "b");
        assert_eq!(router.body["custom"], "x, // y");
        assert!(!router.body.contains_key("stream"));
        assert_eq!(router.stream_idle_timeout_seconds, None);
        assert_eq!(router.request_timeout_seconds, 123);
        assert_eq!(settings.chatgpt.retries, 7);
        assert_eq!(settings.chatgpt.connect_timeout_seconds, 9);
        assert_eq!(settings.chatgpt.stream_idle_timeout_seconds, 60);
        let migrated = fs::read_to_string(&file.0).unwrap();
        for comment in [
            "// global comment",
            "// custom budget",
            "/* nested */",
            "/* end */",
        ] {
            assert_eq!(migrated.matches(comment).count(), 1);
        }
        assert!(migrated.contains(r#""extension": [1,2]"#));
        assert_eq!(init.config.logging_settings.max_trajectories, 5);
        assert!(!migrated.contains("max_resume_traj"));
        assert_eq!(
            LEGACY.split_once("\"skills\"").unwrap().1,
            migrated.split_once("\"skills\"").unwrap().1
        );
        assert_eq!(fs::read_to_string(file.backup()).unwrap(), LEGACY);
        assert_eq!(fs::metadata(file.backup()).unwrap().mode() & 0o777, 0o600);
        let meta = fs::metadata(&file.0).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o640);
        let _lock = ConfigUpdate::start(&file.0).unwrap();
        assert_eq!(
            AgentConfig::load_or_create_at(&file.0).unwrap().config,
            init.config
        );
        assert_eq!(fs::metadata(&file.0).unwrap().ino(), meta.ino());
        assert_eq!(fs::read_to_string(&file.0).unwrap(), migrated);
    }

    #[test]
    fn migrates_chatgpt_registration_without_touching_tokens_or_router_options() {
        let id = uuid::Uuid::new_v4();
        let source = LEGACY.replace("\"base_url\": \"https://", &format!(r#""provider":"chatgpt",
    "chatgpt_account": "{id}", /* модель, // */
    "chatgpt_model": "gpt-6-luna",
    "stream_idle_timeout_seconds": 77,
    "base_url": "https://"#)).replace("\"other\":", r#""chatgpt_auth": {"accounts":[{"credentials":{"refresh_token":"fixture"}}]}, "other":"#).replace('\n',"\r\n");
        let file = File::new(&source);
        let mut config = load(&file.0).unwrap();
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert!(!migrated.replace("\r\n", "").contains('\n'));
        assert_eq!(
            migrated.split_once("\"chatgpt_auth\"").unwrap().1,
            source.split_once("\"chatgpt_auth\"").unwrap().1
        );
        assert!(migrated.contains("/* модель, // */"));
        let settings = &mut config.llm_request_settings;
        assert_eq!(settings.provider, Provider::ChatGpt);
        assert_eq!(settings.chatgpt.account, Some(id));
        assert_eq!(settings.chatgpt.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(settings.custom.stream_idle_timeout_seconds, Some(77));
        assert_eq!(settings.chatgpt.stream_idle_timeout_seconds, 77);
        settings.chatgpt.retries = 2;
        settings.chatgpt.connect_timeout_seconds = 3;
        settings.chatgpt.stream_idle_timeout_seconds = 4;
        let plan = Agent::new(config.clone());
        assert_eq!(plan.base_url, models::CHATGPT_RESPONSES_URL);
        assert!(plan.header.is_empty());
        assert_eq!(plan.body.len(), 2);
        assert_eq!(plan.body["stream"], true);
        assert_eq!(plan.llm_request_retries, 2);
        assert_eq!(plan.llm_connect_timeout, Duration::from_secs(3));
        assert_eq!(plan.stream_idle_timeout, Duration::from_secs(4));
        config.llm_request_settings.provider = Provider::Custom;
        let router = Agent::new(config);
        assert_eq!(router.llm_request_retries, 7);
        assert_eq!(router.llm_connect_timeout, Duration::from_secs(9));
        assert_eq!(router.stream_idle_timeout, Duration::from_secs(77));
        assert_eq!(router.body["model"], "router/model");
        assert_eq!(router.header["Authorization"], "Bearer fixture");
    }

    #[test]
    fn logging_migration_preserves_provider_backup_and_explicit_limits() {
        let current = AgentConfig::default_empty().to_jsonc();
        let mut value: Value = serde_json::from_str(&current).unwrap();
        assert_eq!(
            value["logging_settings"],
            serde_json::json!({
                "enabled":true,"max_events_size_mb":100,"max_events_age_days":14,
                "max_trajectories_size_mb":500,"max_trajectories":100
            })
        );
        assert!(!current.contains("max_resume_traj"));
        value["agent_settings"]["max_resume_traj"] = 7.into();
        for (section, expected) in [
            (None, 7),
            (Some(serde_json::json!({"max_events_size_mb":2})), 7),
            (Some(serde_json::json!({"max_trajectories":3})), 3),
        ] {
            value.as_object_mut().unwrap().remove("logging_settings");
            if let Some(section) = section {
                value["logging_settings"] = section;
            }
            let file = File::new(&format!("// keep me\n{value}"));
            fs::write(file.backup(), "older provider backup").unwrap();
            let config = load(&file.0).unwrap();
            assert_eq!(config.logging_settings.max_trajectories, expected);
            if value["logging_settings"]["max_events_size_mb"] == 2 {
                assert_eq!(config.logging_settings.max_events_size_mb, 2);
            }
            let migrated = fs::read_to_string(&file.0).unwrap();
            assert!(migrated.starts_with("// keep me") && !migrated.contains("max_resume_traj"));
            assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
            assert_eq!(
                fs::read_to_string(file.backup()).unwrap(),
                "older provider backup"
            );
        }
    }

    #[test]
    fn show_route_is_written_once_even_if_prompt_or_shell_settings_are_missing() {
        let mut value: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        for shell in [
            None,
            Some(serde_json::json!({"autosuggestions": false})),
            Some(serde_json::json!({"prompt": {"git_branch": true}})),
        ] {
            value.as_object_mut().unwrap().remove("shell_settings");
            if let Some(shell) = shell {
                value["shell_settings"] = shell;
            }
            let source = value.to_string().replace(
                r#""git_branch":true"#,
                r#"/* keep this comment */ "git_branch":true,"#,
            );
            let file = File::new(&source);
            let config = load(&file.0).unwrap();
            assert!(config.shell_settings.prompt.show_route);
            let migrated = fs::read_to_string(&file.0).unwrap();
            let parsed =
                jsonc_parser::parse_to_serde_value::<Value>(&migrated, &jsonc_parse_options())
                    .unwrap();
            value["shell_settings"]["background"] = Value::Null;
            value["shell_settings"]["foreground"] = Value::Null;
            value["shell_settings"]["cursor"] = Value::Null;
            value["shell_settings"]["ui_colors"] = serde_json::json!({});
            value["shell_settings"]["prompt"]["show_route"] = true.into();
            value["shell_settings"]["prompt"]["show_workspace"] = true.into();
            value["shell_settings"]["tool_output_lines"] = Value::Null;
            value["shell_settings"]["message_backgrounds"] = true.into();
            value["shell_settings"]["message_palette"] =
                super::super::MessagePalette::default().to_json(&Palette::default());
            assert_eq!(parsed, value);
            if source.contains("/* keep this comment */") {
                assert!(migrated.contains("/* keep this comment */"));
            }
            assert!(!file.backup().exists());
            let _lock = ConfigUpdate::start(&file.0).unwrap();
            assert_eq!(load(&file.0).unwrap(), config);
        }
    }

    #[test]
    fn explicit_show_route_false_survives_other_migrations() {
        let source = LEGACY.replace(
            r#""skills":"#,
            r#""shell_settings": {"prompt": {"show_route": false}}, "skills":"#,
        );
        let file = File::new(&source);
        assert!(!load(&file.0).unwrap().shell_settings.prompt.show_route);
        let migrated = fs::read_to_string(&file.0).unwrap();
        assert_eq!(migrated.matches("show_route").count(), 1);
        assert!(migrated.contains(r#""show_route": false"#));
        assert!(matches!(normalize(&migrated).unwrap(), Cow::Borrowed(_)));
    }

    #[test]
    fn nested_custom_endpoint_moves_once_without_leaking_keys_or_switching_other_providers() {
        let defaults = AgentConfig::default_empty();
        for provider in ["openrouter", "zai"] {
            let mut root: Value = serde_json::from_str(&defaults.to_jsonc()).unwrap();
            let settings = &mut root["llm_request_settings"];
            settings.as_object_mut().unwrap().remove("custom");
            settings["provider"] = provider.into();
            settings["openrouter"]["base_url"] = "https://gateway.test/deployment?version=1".into();
            settings["openrouter"]["header"]["Authorization"] = "Bearer private".into();
            settings["openrouter"]["header"]["X-Tenant"] = "private".into();
            settings["openrouter"]["body"]["options"] = serde_json::json!({"temperature":0.4});
            let source = root
                .to_string()
                .replace(r#""options":"#, r#"/* preserve */ "options":"#);
            let file = File::new(&source);
            let migrated = load(&file.0).unwrap().llm_request_settings;
            assert_eq!(
                migrated.provider,
                if provider == "openrouter" {
                    Provider::Custom
                } else {
                    Provider::Zai
                }
            );
            assert_eq!(
                migrated.openrouter,
                defaults.llm_request_settings.openrouter
            );
            assert_eq!(
                serde_json::to_value(migrated.custom).unwrap(),
                root["llm_request_settings"]["openrouter"]
            );
            let text = fs::read_to_string(&file.0).unwrap();
            assert_eq!(text.matches("/* preserve */").count(), 1);
            assert!(matches!(normalize(&text).unwrap(), Cow::Borrowed(_)));
            assert!(!file.backup().exists());
        }
    }

    #[test]
    fn invalid_or_ambiguous_configs_are_never_rewritten() {
        let new = AgentConfig::default_empty().to_jsonc();
        for text in [
            new.replace(models::DEFAULT_BASE_URL, "https://conflict.test/chat"),
            new.replace(r#""custom": {"#, r#""custom": {"base_url":"duplicate","#),
            new.replace(r#""provider": "openrouter""#, r#""provider": "custom""#),
            new.replace(
                r#""show_route": true"#,
                r#""show_route": false, "show_route": true"#,
            ),
            new.replace(r#""show_route": true"#, r#""show_route": "false""#),
            LEGACY.replace("\"max_resume_traj\": 5", "\"max_resume_traj\": -1"),
            new.replace("\"max_trajectories\": 100", "\"max_trajectories\": -1"),
            new.replace(
                "\"max_trajectories\": 100",
                "\"max_trajectories\": 1, \"max_trajectories\": 2",
            ),
            LEGACY.replace("\"retries\": 7", "\"retries\": -1"),
            LEGACY.replace("\"retries\": 7", "\"retries\": 7, \"retries\": 8"),
            LEGACY.replace("\"retries\": 7", "\"retries\": 7, \"provider\":\"chatgpt\""),
            LEGACY.replace("\"retries\": 7", "\"openrouter\":{}, \"retries\": 7"),
            LEGACY.replace("\"max_turns\": 5", "\"max_turns\": false"),
            LEGACY[..LEGACY.len() - 1].to_owned(),
            new.replace(r#""tavily_api_key": """#, r#""tavily_api_key": 1"#),
            new.replace(
                r#""web_search": {"#,
                r#""web_search": {"tavily_api_key":"duplicate","#,
            ),
            new.replace(r#""litellm": {"#, r#""litellm": {"base_url":"duplicate","#),
            new.replace(
                r#""fireworks": {"#,
                r#""fireworks": {"api_key":"duplicate","#,
            ),
            new.replace("\"chatgpt\": {", "\"wrong\": {"),
            new.replace(
                models::CHATGPT_RESPONSES_URL,
                "https://other.test/v1/responses",
            ),
            new.replace(
                models::CHATGPT_RESPONSES_URL,
                "https://api.openai.com@other.test/v1/responses",
            ),
            new.replace(
                "\"chatgpt\": {",
                "\"provider\":\"openrouter\", \"chatgpt\": {",
            ),
            new.replace("\"chatgpt\": {", "\"header\":{}, \"chatgpt\": {"),
            new.replace(
                "\"stream_idle_timeout_seconds\": 60",
                "\"stream_idle_timeout_seconds\": 0",
            ),
        ] {
            let file = File::new(&text);
            assert_eq!(
                load(&file.0).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(fs::read_to_string(&file.0).unwrap(), text);
            assert!(!file.backup().exists());
        }
    }

    #[test]
    fn migration_never_clobbers_a_busy_file_or_an_older_backup() {
        let file = File::new(LEGACY);
        let lock = ConfigUpdate::start(&file.0).unwrap();
        assert_eq!(load(&file.0).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(!file.backup().exists());
        drop(lock);
        fs::write(file.backup(), "keep").unwrap();
        assert_eq!(
            load(&file.0).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(file.backup()).unwrap(), "keep");
        assert_eq!(fs::read_to_string(&file.0).unwrap(), LEGACY);
    }

    #[test]
    fn migration_recovers_after_backup_and_preserves_symlink() {
        let file = File::new(LEGACY);
        let link = file.0.with_file_name("link.jsonc");
        std::os::unix::fs::symlink(&file.0, &link).unwrap();
        backup_original(&file.backup(), LEGACY).unwrap();
        let previous = fs::metadata(file.backup()).unwrap().ino();
        load(&link).unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::metadata(file.backup()).unwrap().ino(), previous);
        assert_eq!(fs::read_to_string(file.backup()).unwrap(), LEGACY);
        assert!(
            fs::read_to_string(&link)
                .unwrap()
                .contains(models::CHATGPT_RESPONSES_URL)
        );
    }

    #[test]
    fn stale_snapshot_does_not_replace_newer_settings_before_migration() {
        let file = File::new(LEGACY);
        let initial = fs::read_to_string(&file.0).unwrap();
        assert!(matches!(normalize(&initial).unwrap(), Cow::Owned(_)));
        let newer = LEGACY.replace("router/model", "latest/model");
        fs::write(&file.0, &newer).unwrap();
        let settings = migrate_locked(&file.0).unwrap().llm_request_settings;
        assert_eq!(settings.custom.body["model"], "latest/model");
        assert_eq!(fs::read_to_string(file.backup()).unwrap(), newer);
        assert_eq!(
            migrate_locked(&file.0).unwrap().llm_request_settings,
            settings
        );
    }

    #[test]
    fn new_files_start_with_both_endpoints_and_need_no_migration() {
        let file = File::new("");
        fs::remove_file(&file.0).unwrap();
        assert!(AgentConfig::load_or_create_at(&file.0).unwrap().created);
        let json: Value = serde_json::from_str(&fs::read_to_string(&file.0).unwrap()).unwrap();
        assert_eq!(json["shell_settings"]["prompt"]["show_route"], true);
        let settings = &json["llm_request_settings"];
        assert_eq!(settings["provider"], "openrouter");
        assert_eq!(settings["openrouter"]["base_url"], models::DEFAULT_BASE_URL);
        assert_eq!(
            settings["chatgpt"]["base_url"],
            models::CHATGPT_RESPONSES_URL
        );
        assert!(settings.get("base_url").is_none());
        assert!(settings["chatgpt"].get("header").is_none());
        assert!(settings["chatgpt"].get("body").is_none());
        assert_eq!(load(&file.0).unwrap(), AgentConfig::default_empty());
        assert!(!file.backup().exists());
    }
}
