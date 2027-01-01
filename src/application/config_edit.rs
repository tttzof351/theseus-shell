use crate::agent::{
    AgentConfig,
    config::{
        ConfigUpdate, KeyProvider, config_input, jsonc_parse_options,
        model_catalog::LiteLlmConnection,
    },
};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use std::{io, path::Path};

pub(super) enum ConfigPatch {
    Theme(serde_json::Value),
    OpenRouterModel(String),
    ProviderModel(KeyProvider, String),
    LiteLlm(LiteLlmConnection, String),
    ProviderKey(KeyProvider, String),
    ChatGpt(uuid::Uuid, String),
    WebSearchDisabled(bool),
    SetAuthorization(String),
    TavilyKey(String),
}

pub(super) fn patch_config_jsonc_file(path: &Path, patch: ConfigPatch) -> io::Result<AgentConfig> {
    let update = ConfigUpdate::start(path)?;
    let patched = patch_config_jsonc_text(&update.read_settings()?, patch)?;
    update.commit(&patched)
}

pub(super) fn patch_config_jsonc_text(text: &str, patch: ConfigPatch) -> io::Result<String> {
    let root = CstRootNode::parse(text, &jsonc_parse_options())
        .map_err(|error| invalid_config(format!("config must be valid JSONC: {error}")))?;
    let object = root
        .object_value()
        .ok_or_else(|| invalid_config("config root must be an object"))?;

    if let ConfigPatch::Theme(fields) = patch {
        patch_colors(&object, &fields)?;
        return Ok(root.to_string());
    }
    let settings = config_object_field(&object, "llm_request_settings", "llm_request_settings")?;
    let router = config_object_field(&settings, "openrouter", "llm_request_settings.openrouter")?;
    match patch {
        ConfigPatch::Theme(_) => unreachable!(),
        ConfigPatch::LiteLlm(connection, model) => {
            let plan = provider_section(&settings, KeyProvider::LiteLlm)?;
            set_or_insert_config_string(&plan, "base_url", connection.base_url, &["api_key"]);
            set_or_insert_config_string(&plan, "api_key", connection.api_key, &["model"]);
            set_or_insert_config_string(&plan, "model", model, &["retries"]);
            set_or_insert_config_string(&settings, "provider", "litellm".into(), &["openrouter"]);
        }
        ConfigPatch::ProviderKey(provider, key) => {
            let plan = provider_section(&settings, provider)?;
            set_or_insert_config_string(&plan, "api_key", key, &["model"]);
        }
        ConfigPatch::ProviderModel(provider, model) => {
            let plan = provider_section(&settings, provider)?;
            set_or_insert_config_string(&plan, "model", model, &["retries"]);
            set_or_insert_config_string(
                &settings,
                "provider",
                provider.section().into(),
                &["openrouter"],
            );
        }
        ConfigPatch::TavilyKey(key) => {
            let web = object
                .object_value_or_create("web_search")
                .ok_or_else(|| invalid_config("config field `web_search` must be an object"))?;
            set_or_insert_config_string(&web, "tavily_api_key", key, &[]);
            if let Some(field) = web.get("disabled") {
                field.set_value(false.into());
            }
        }
        ConfigPatch::WebSearchDisabled(disabled) => {
            let web = config_object_field(&object, "web_search", "web_search")?;
            if let Some(field) = web.get("disabled") {
                field.set_value(disabled.into());
            } else {
                web.append("disabled", disabled.into());
            }
        }
        ConfigPatch::ChatGpt(id, model) => {
            set_or_insert_config_string(&settings, "provider", "chatgpt".into(), &["openrouter"]);
            let plan = config_object_field(&settings, "chatgpt", "llm_request_settings.chatgpt")?;
            set_or_insert_config_string(&plan, "account", id.to_string(), &["retries"]);
            set_or_insert_config_string(&plan, "model", model, &["retries"]);
        }
        ConfigPatch::OpenRouterModel(model) => {
            set_or_insert_config_string(
                &settings,
                "provider",
                "openrouter".into(),
                &["openrouter"],
            );
            let body =
                config_object_field(&router, "body", "llm_request_settings.openrouter.body")?;
            set_or_insert_config_string(
                &body,
                "model",
                model,
                &[
                    "tool_choice",
                    "parallel_tool_calls",
                    "include_reasoning",
                    "max_tokens",
                ],
            );
        }
        ConfigPatch::SetAuthorization(authorization) => {
            let header =
                config_object_field(&router, "header", "llm_request_settings.openrouter.header")?;
            set_or_insert_config_string(&header, "Authorization", authorization, &["Content-Type"]);
        }
    }

    Ok(root.to_string())
}

fn patch_colors(object: &CstObject, fields: &serde_json::Value) -> io::Result<()> {
    for (key, value) in fields.as_object().expect("theme sections are objects") {
        if value.is_object() {
            let child = object
                .object_value_or_create(key)
                .ok_or_else(|| invalid_config(format!("{key} must be an object")))?;
            patch_colors(&child, value)?;
        } else if let Some(field) = object.get(key) {
            // The patch changes color tags in place. Preserve array comments.
            if let Some(array) = field.value().and_then(|v| v.as_array()) {
                let elements = array.elements();
                let values = value
                    .as_array()
                    .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
                if elements.len() == values.len() && values.iter().all(|s| s.is_string()) {
                    for (node, tag) in elements.into_iter().zip(values) {
                        if let Some(lit) = node.as_string_lit() {
                            lit.set_raw_value(tag.to_string());
                        }
                    }
                    continue;
                }
            }
            field.set_value(config_input(value.clone()));
        } else {
            object.append(key, config_input(value.clone()));
        }
    }
    Ok(())
}

fn provider_section(settings: &CstObject, provider: KeyProvider) -> io::Result<CstObject> {
    let name = provider.section();
    if settings.get(name).is_none() {
        settings.append(
            name,
            config_input(serde_json::to_value(provider.defaults())?),
        );
    }
    config_object_field(settings, name, &format!("llm_request_settings.{name}"))
}

fn config_object_field(object: &CstObject, name: &str, path: &str) -> io::Result<CstObject> {
    object
        .object_value(name)
        .ok_or_else(|| invalid_config(format!("config field `{path}` must be an object")))
}

fn set_or_insert_config_string(object: &CstObject, name: &str, value: String, before: &[&str]) {
    let value = CstInputValue::String(value);
    match object.get(name) {
        Some(property) => property.set_value(value),
        None => {
            if let Some(index) = before.iter().find_map(|candidate| {
                object
                    .get(candidate)
                    .map(|property| property.property_index())
            }) {
                object.insert(index, name, value);
            } else {
                object.append(name, value);
            }
        }
    }
}

fn invalid_config(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::temporary_test_path;
    use serde_json::Value;
    use std::fs;

    #[test]
    fn web_search_patch_upgrades_missing_section_without_changing_other_settings() {
        let path = temporary_test_path("web-search-config");
        AgentConfig::load_or_create_at(&path).unwrap();
        let mut old: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("web_search");
        old["chatgpt_auth"] = serde_json::json!({"accounts":[{"client_id":"existing"}]});
        let text = format!("// Keep this comment\n{old}");
        fs::write(&path, &text).unwrap();
        assert!(
            AgentConfig::load_or_create_at(&path)
                .unwrap()
                .config
                .web_search
                .api_key()
                .is_none()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        for key in ["tvly-first", "tvly-replaced", ""] {
            let config =
                patch_config_jsonc_file(&path, ConfigPatch::TavilyKey(key.into())).unwrap();
            assert_eq!(config.web_search.tavily_api_key, key);
            assert!(!format!("{config:?}").contains("tvly-"));
            let text = fs::read_to_string(&path).unwrap();
            let mut updated: Value =
                serde_json::from_str(text.strip_prefix("// Keep this comment\n").unwrap()).unwrap();
            assert_eq!(
                updated
                    .as_object_mut()
                    .unwrap()
                    .remove("web_search")
                    .unwrap(),
                serde_json::json!({"tavily_api_key":key})
            );
            assert_eq!(old, updated);
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn disabling_web_search_keeps_the_key_for_reactivation() {
        let path = temporary_test_path("web-search-disabled");
        AgentConfig::load_or_create_at(&path).unwrap();
        let patch = |edit| patch_config_jsonc_file(&path, edit).unwrap().web_search;
        patch(ConfigPatch::TavilyKey("tvly-first".into()));
        let disabled = patch(ConfigPatch::WebSearchDisabled(true));
        assert_eq!(disabled.api_key(), None);
        assert_eq!(disabled.tavily_api_key, "tvly-first");
        assert_eq!(
            patch(ConfigPatch::WebSearchDisabled(false)).api_key(),
            Some("tvly-first")
        );
        patch(ConfigPatch::WebSearchDisabled(true));
        assert_eq!(
            patch(ConfigPatch::TavilyKey("tvly-second".into())).api_key(),
            Some("tvly-second")
        );
        assert_eq!(patch(ConfigPatch::TavilyKey(String::new())).api_key(), None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn config_patch_preserves_jsonc_comments_and_validates_result() {
        let path = temporary_test_path("config-patch");
        let init = AgentConfig::load_or_create_at(path.clone()).unwrap();
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, original.replacen("{\n", "{\n  // keep me\n", 1)).unwrap();

        let config = patch_config_jsonc_file(
            &path,
            ConfigPatch::OpenRouterModel("example/new-model".to_string()),
        )
        .unwrap();
        let patched = fs::read_to_string(&path).unwrap();

        assert_eq!(init.path, path);
        assert!(patched.contains("// keep me"));
        assert!(patched.contains(r#""model": "example/new-model""#));
        assert_eq!(
            config
                .llm_request_settings
                .openrouter
                .body
                .get("model")
                .and_then(Value::as_str),
            Some("example/new-model")
        );
        let validation_prefix = format!(
            ".{}.application-",
            path.file_name().unwrap().to_string_lossy()
        );
        assert!(
            fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .all(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with(&validation_prefix) || !name.ends_with(".tmp")
                })
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn config_model_and_key_edits_preserve_streaming_settings_and_comments() {
        let path = temporary_test_path("streaming-config-patch");
        AgentConfig::load_or_create_at(path.clone()).unwrap();
        let original = fs::read_to_string(&path).unwrap()
            .replacen("\"stream_idle_timeout_seconds\": 60", "// keep network timeout\n    \"stream_idle_timeout_seconds\": 17", 1)
            .replacen("\"body\": {", "\"body\": {\n      // explicit streaming options\n      \"stream_options\": { \"include_usage\": true },", 1);
        fs::write(&path, &original).unwrap();
        for patch in [
            ConfigPatch::OpenRouterModel("example/stream-model".into()),
            ConfigPatch::SetAuthorization("Bearer new-fixture-key".into()),
        ] {
            let config = patch_config_jsonc_file(&path, patch).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains("// keep network timeout"));
            assert!(text.contains("// explicit streaming options"));
            assert!(text.contains("\"stream_options\": { \"include_usage\": true }"));
            assert_eq!(
                config
                    .llm_request_settings
                    .openrouter
                    .stream_idle_timeout_seconds,
                Some(17)
            );
            assert_eq!(config.llm_request_settings.openrouter.body["stream"], true);
            assert_eq!(
                config.llm_request_settings.openrouter.body["stream_options"]["include_usage"],
                true
            );
            assert_eq!(
                config.llm_request_settings.openrouter.body["model"],
                "example/stream-model"
            );
        }
        fs::remove_file(path).unwrap();
    }
}
