use crate::agent::{
    AgentConfig,
    config::{
        ConfigUpdate, KeyProvider, Provider, config_input, jsonc_parse_options,
        model_catalog::{ModelCatalogSource, ProviderConnection},
    },
};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use std::{io, path::Path};

pub(super) enum ConfigPatch {
    Theme(serde_json::Value),
    Model {
        source: ModelCatalogSource,
        model: String,
        image_input: bool,
    },
    ProviderKey(KeyProvider, String),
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
    match patch {
        ConfigPatch::Theme(_) => unreachable!(),
        ConfigPatch::Model {
            source,
            model,
            image_input,
        } => {
            patch_model(&settings, source, model, image_input)?;
        }
        ConfigPatch::ProviderKey(provider, key) => {
            let plan = provider_section(&settings, provider.provider())?;
            patch_authorization(&plan, Some(bearer(&key)))?;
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
        ConfigPatch::SetAuthorization(authorization) => {
            let router = provider_section(&settings, Provider::OpenRouter)?;
            patch_authorization(&router, Some(authorization))?;
        }
    }

    Ok(root.to_string())
}

fn patch_model(
    settings: &CstObject,
    source: ModelCatalogSource,
    model: String,
    image_input: bool,
) -> io::Result<()> {
    let provider = source.provider();
    let name = provider.section();
    let section = provider_section(settings, provider)?;
    match source {
        ModelCatalogSource::Custom(Some(connection))
        | ModelCatalogSource::LiteLlm(connection, _) => {
            patch_connection(&section, connection, provider)?;
        }
        ModelCatalogSource::ChatGpt(id) => {
            set_or_insert_config_string(&section, "account", id.to_string(), &["retries"]);
        }
        ModelCatalogSource::Custom(None) | ModelCatalogSource::Api(..) => {}
    }
    let body = config_object_field(
        &section,
        "body",
        &format!("llm_request_settings.{name}.body"),
    )?;
    set_or_insert_config_string(
        &body,
        "model",
        model,
        &[
            "stream",
            "tool_choice",
            "parallel_tool_calls",
            "include_reasoning",
            "max_tokens",
        ],
    );
    if let Some(flag) = section.get("image_input") {
        flag.set_value(image_input.into());
    } else {
        section.append("image_input", image_input.into());
    }
    set_or_insert_config_string(settings, "provider", name.into(), &["openrouter"]);
    Ok(())
}

fn patch_connection(
    section: &CstObject,
    connection: ProviderConnection,
    provider: Provider,
) -> io::Result<()> {
    let saved_url = section
        .get("base_url")
        .and_then(|p| p.value()?.as_string_lit()?.decoded_value().ok());
    let saved_url = if provider == Provider::LiteLlm {
        saved_url.and_then(|url| crate::agent::config::litellm_base_url(&url))
    } else {
        saved_url
    };
    if saved_url.as_deref() != Some(&connection.base_url) {
        // Credentials and opaque body fields belong to the old URL. Preserve
        // timeouts, retry limits and unrelated comments when changing hosts.
        let fresh = provider.defaults();
        set_or_insert_config_string(section, "base_url", connection.base_url, &[]);
        for (name, value) in [
            ("body", serde_json::json!(fresh.body)),
            ("header", serde_json::json!(fresh.header)),
        ] {
            if let Some(field) = section.get(name) {
                field.set_value(config_input(value));
            }
        }
    }
    let auth = (!connection.api_key.is_empty() || provider == Provider::LiteLlm)
        .then(|| bearer(&connection.api_key));
    patch_authorization(section, auth)
}

fn bearer(key: &str) -> String {
    if key.is_empty() {
        String::new()
    } else {
        format!("Bearer {key}")
    }
}

fn patch_authorization(section: &CstObject, authorization: Option<String>) -> io::Result<()> {
    let header = section
        .object_value_or_create("header")
        .ok_or_else(|| invalid_config("section.header must be an object"))?;
    let existing = header.properties().into_iter().find(|field| {
        field.name().is_some_and(|name| {
            name.decoded_value()
                .is_ok_and(|key| key.eq_ignore_ascii_case("Authorization"))
        })
    });
    match (existing, authorization) {
        (Some(field), None) => field.remove(),
        (Some(field), Some(value)) => field.set_value(value.into()),
        (None, Some(value)) => {
            set_or_insert_config_string(&header, "Authorization", value, &["Content-Type"])
        }
        (None, None) => {}
    }
    Ok(())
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

fn provider_section(settings: &CstObject, provider: Provider) -> io::Result<CstObject> {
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
    use crate::agent::config::model_catalog::CatalogStatus;
    use crate::application::temporary_test_path;

    fn router_model(id: &str) -> ConfigPatch {
        ConfigPatch::Model {
            source: ModelCatalogSource::Api(None, CatalogStatus::Fresh),
            model: id.into(),
            image_input: true,
        }
    }
    use serde_json::Value;
    use std::fs;

    #[test]
    fn selecting_an_omitted_provider_adds_only_its_template() {
        let connection = ProviderConnection {
            base_url: "https://gateway.test/v1".into(),
            api_key: "fixture".into(),
        };
        for source in [
            ModelCatalogSource::Api(None, CatalogStatus::Fresh),
            ModelCatalogSource::Api(Some(KeyProvider::Zai), CatalogStatus::Fresh),
            ModelCatalogSource::Api(Some(KeyProvider::MiniMax), CatalogStatus::Fresh),
            ModelCatalogSource::Api(Some(KeyProvider::Fireworks), CatalogStatus::Fresh),
            ModelCatalogSource::Custom(Some(connection.clone())),
            ModelCatalogSource::LiteLlm(connection.clone(), CatalogStatus::Fresh),
            ModelCatalogSource::ChatGpt(uuid::Uuid::new_v4()),
        ] {
            let provider = source.provider();
            let old = if provider == Provider::OpenRouter {
                "zai"
            } else {
                "openrouter"
            };
            let mut root: Value =
                serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
            let original = root["llm_request_settings"][old].take();
            root["llm_request_settings"] = serde_json::json!({"provider":old, (old):original});
            let patched = patch_config_jsonc_text(
                &root.to_string(),
                ConfigPatch::Model {
                    source,
                    model: "new-model".into(),
                    image_input: true,
                },
            )
            .unwrap();
            let config = AgentConfig::from_jsonc(&patched).unwrap();
            let settings = config.llm_request_settings;
            assert_eq!(settings.provider, provider);
            assert_eq!(settings.active_model(), Some("new-model"));
            assert!(settings.active().image_input);
            let saved: Value = serde_json::from_str(&patched).unwrap();
            let sections = &saved["llm_request_settings"];
            assert_eq!(sections[old], original);
            assert_eq!(sections.as_object().unwrap().len(), 3);
        }
    }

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

        let config = patch_config_jsonc_file(&path, router_model("example/new-model")).unwrap();
        let patched = fs::read_to_string(&path).unwrap();

        assert_eq!(init.path, path);
        assert!(patched.contains("// keep me"));
        assert!(patched.contains(r#""model": "example/new-model""#));
        assert_eq!(
            config
                .llm_request_settings
                .active()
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
    fn litellm_model_edits_keep_options_only_on_the_same_gateway() {
        let mut config = AgentConfig::default_empty();
        let gateway = config.llm_request_settings.litellm.as_mut().unwrap();
        gateway.base_url = "https://gateway.test/v1/chat/completions/".into();
        gateway.header.insert("X-Private".into(), "private".into());
        gateway.body.insert("tenant".into(), "private".into());
        gateway.body["stream_options"]["include_usage"] = serde_json::Value::Null;
        let patch = |text: &str, url: &str| {
            patch_config_jsonc_text(
                text,
                ConfigPatch::Model {
                    source: ModelCatalogSource::LiteLlm(
                        ProviderConnection {
                            base_url: url.into(),
                            api_key: "new".into(),
                        },
                        CatalogStatus::Fresh,
                    ),
                    model: "corp/beta".into(),
                    image_input: true,
                },
            )
            .unwrap()
        };
        let same = patch(&config.to_jsonc(), "https://gateway.test/v1");
        let saved = AgentConfig::from_jsonc(&same)
            .unwrap()
            .llm_request_settings
            .litellm
            .unwrap();
        assert_eq!(saved.header["X-Private"], "private");
        assert_eq!(saved.api_key(), "new");
        assert_eq!(saved.body["tenant"], "private");
        assert!(saved.body["stream_options"]["include_usage"].is_null());
        let moved = patch(&same, "https://new.test/v1");
        assert!(!moved.contains("private"));
        let saved = AgentConfig::from_jsonc(&moved)
            .unwrap()
            .llm_request_settings
            .litellm
            .unwrap();
        assert_eq!(saved.body["stream_options"]["include_usage"], true);
        assert_eq!(saved.model(), Some("corp/beta"));
        assert!(saved.image_input);
    }

    #[test]
    fn custom_model_and_key_edits_preserve_options_only_for_the_same_url() {
        let mut config = AgentConfig::default_empty();
        let custom = config.llm_request_settings.custom.as_mut().unwrap();
        custom.base_url = "http://local.test/chat".into();
        custom
            .header
            .insert("authorization".into(), "Bearer old".into());
        custom.header.insert("X-Private".into(), "private".into());
        custom.body.insert("tenant".into(), "private".into());
        let original = config
            .to_jsonc()
            .replace(r#""tenant":"#, r#"/* keep */ "tenant":"#);
        let patch = |text: &str, url: &str, key: &str| {
            patch_config_jsonc_text(
                text,
                ConfigPatch::Model {
                    source: ModelCatalogSource::Custom(Some(ProviderConnection {
                        base_url: url.into(),
                        api_key: key.into(),
                    })),
                    model: "served-model".into(),
                    image_input: true,
                },
            )
            .unwrap()
        };
        let rotated = patch(&original, "http://local.test/chat", "new");
        let parsed = AgentConfig::from_jsonc(&rotated)
            .unwrap()
            .llm_request_settings;
        assert!(rotated.contains("/* keep */"));
        assert!(parsed.active().image_input);
        assert_eq!(parsed.active().header.len(), 2);
        assert_eq!(parsed.active().header["Authorization"], "Bearer new");
        assert_eq!(parsed.active().header["X-Private"], "private");
        assert_eq!(parsed.active().body["tenant"], "private");
        assert_eq!(parsed.openrouter, config.llm_request_settings.openrouter);
        let moved = patch(&rotated, "http://other.test/chat", "");
        assert!(!moved.contains("private"));
        let parsed = AgentConfig::from_jsonc(&moved)
            .unwrap()
            .llm_request_settings;
        assert!(parsed.active().header.is_empty());
        assert_eq!(parsed.active().model(), Some("served-model"));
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
            router_model("example/stream-model"),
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
                    .active()
                    .stream_idle_timeout_seconds,
                Some(17)
            );
            assert_eq!(config.llm_request_settings.active().body["stream"], true);
            assert_eq!(
                config.llm_request_settings.active().body["stream_options"]["include_usage"],
                true
            );
            assert_eq!(
                config.llm_request_settings.active().body["model"],
                "example/stream-model"
            );
        }
        fs::remove_file(path).unwrap();
    }
}
