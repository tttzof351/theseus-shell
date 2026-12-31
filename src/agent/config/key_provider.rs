//! Settings for streaming Chat Completions providers with a fixed API endpoint.
use super::{Provider, RequestSettings, models};
use serde_json::{Map, json};
use std::{collections::BTreeMap, fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyProvider {
    Zai,
    Fireworks,
}

impl KeyProvider {
    pub(crate) fn provider(self) -> Provider {
        match self {
            Self::Zai => Provider::Zai,
            Self::Fireworks => Provider::Fireworks,
        }
    }

    pub(crate) fn section(self) -> &'static str {
        match self {
            Self::Zai => "zai",
            Self::Fireworks => "fireworks",
        }
    }

    pub(crate) fn endpoint(self) -> &'static str {
        match self {
            Self::Zai => "https://api.z.ai/api/coding/paas/v4/chat/completions",
            Self::Fireworks => "https://api.fireworks.ai/inference/v1/chat/completions",
        }
    }

    pub(crate) fn models_url(self) -> &'static str {
        match self {
            Self::Zai => "https://api.z.ai/api/coding/paas/v4/models",
            Self::Fireworks => "https://api.fireworks.ai/inference/v1/models",
        }
    }

    pub(crate) fn settings(self, settings: &super::LlmRequestSettings) -> &ApiKeySettings {
        match self {
            Self::Zai => &settings.zai,
            Self::Fireworks => &settings.fireworks,
        }
    }

    pub(crate) fn defaults(self) -> ApiKeySettings {
        ApiKeySettings {
            base_url: self.endpoint().into(),
            api_key: String::new(),
            model: String::new(),
            models_url: self.models_url().into(),
            retries: models::DEFAULT_LLM_REQUEST_RETRIES,
            connect_timeout_seconds: models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS,
            stream_idle_timeout_seconds: models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS,
        }
    }

    pub(crate) fn fire_pass(self, api_key: &str) -> bool {
        self == Self::Fireworks && api_key.starts_with("fpk_")
    }

    pub(crate) fn accepts_model(self, api_key: &str, id: &str) -> bool {
        !id.trim().is_empty()
            && (!self.fire_pass(api_key)
                || id
                    .strip_prefix("accounts/fireworks/routers/")
                    .is_some_and(|route| !route.is_empty()))
    }

    pub(crate) fn saved_model(self, settings: &super::LlmRequestSettings) -> Option<&str> {
        let config = self.settings(settings);
        self.accepts_model(&config.api_key, &config.model)
            .then_some(&config.model)
    }

    pub(crate) fn request(self, config: ApiKeySettings) -> RequestSettings {
        let mut body = Map::from_iter([
            ("model".into(), json!(config.model)),
            ("stream".into(), json!(true)),
        ]);
        if self == Self::Zai {
            body.insert(
                "thinking".into(),
                json!({"type":"enabled","clear_thinking":false}),
            );
        }
        RequestSettings {
            base_url: self.endpoint().into(),
            header: if config.api_key.is_empty() {
                BTreeMap::new()
            } else {
                BTreeMap::from([("Authorization".into(), format!("Bearer {}", config.api_key))])
            },
            body,
            retries: config.retries,
            connect_timeout_seconds: config.connect_timeout_seconds,
            request_timeout_seconds: 0,
            stream_idle_timeout_seconds: Some(config.stream_idle_timeout_seconds),
        }
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApiKeySettings {
    pub base_url: String,
    pub models_url: String,
    pub api_key: String,
    pub model: String,
    pub retries: usize,
    pub connect_timeout_seconds: usize,
    pub stream_idle_timeout_seconds: usize,
}

impl fmt::Debug for ApiKeySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeySettings")
            .field("model", &self.model)
            .field("configured", &!self.api_key.is_empty())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, AgentConfig};
    use serde_json::Value;

    #[test]
    fn zai_defaults_and_validation_keep_requests_on_the_plan() {
        let mut root: serde_json::Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        assert_eq!(settings["zai"]["base_url"], KeyProvider::Zai.endpoint());
        assert_eq!(settings["zai"]["model"], "");
        assert_eq!(settings["zai"]["models_url"], KeyProvider::Zai.models_url());
        assert_eq!(settings["zai"]["api_key"], "");
        settings["provider"] = json!("zai");
        for invalid in [
            json!({}),
            json!({"api_key":"test", "model":false}),
            json!({"api_key":"test", "models_url":"https://other.test/models"}),
            json!({"api_key":"test", "base_url":"https://api.z.ai/api/paas/v4/chat/completions"}),
            json!({"api_key":"test", "stream_idle_timeout_seconds":0}),
            json!({"api_key":"test", "model":" "}),
            json!({"api_key":"secret\r\nX-Key: injected"}),
            json!({"api_key":["secret"]}),
        ] {
            root["llm_request_settings"]["zai"] = invalid;
            let error = AgentConfig::from_jsonc(&root.to_string()).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        root["llm_request_settings"]["zai"] =
            json!({"api_key":"secret","stream_idle_timeout_seconds":81});
        let cfg = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(!format!("{cfg:?}").contains("secret"));
        let agent = Agent::new(cfg);
        assert!(!format!("{agent:?}").contains("secret"));
        assert_eq!(agent.base_url, KeyProvider::Zai.endpoint());
        assert_eq!(agent.stream_idle_timeout.as_secs(), 81);
        assert_eq!(agent.body["stream"], true);
        assert_eq!(agent.header["Authorization"], "Bearer secret");
    }

    #[test]
    fn fireworks_defaults_validation_and_custom_deployments() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        assert_eq!(settings["provider"], "openrouter");
        assert_eq!(
            settings["fireworks"],
            json!({
                "base_url": "https://api.fireworks.ai/inference/v1/chat/completions",
                "models_url":"https://api.fireworks.ai/inference/v1/models",
                "model":"",
                "api_key":"", "retries":3, "connect_timeout_seconds":30, "stream_idle_timeout_seconds":60
            })
        );
        settings["provider"] = json!("fireworks");
        settings.as_object_mut().unwrap().remove("fireworks");
        assert!(AgentConfig::from_jsonc(&root.to_string()).is_err());
        for invalid in [
            json!({}),
            json!({"api_key":"secret", "model":false}),
            json!({"api_key":"secret", "base_url":"https://api.fireworks.ai@other.test/inference/v1/chat/completions"}),
            json!({"api_key":"secret", "stream_idle_timeout_seconds":0}),
            json!({"api_key":"secret", "model":" "}),
            json!({"api_key":"secret\r\nX-Key: injected"}),
            json!({"api_key":["secret"]}),
        ] {
            root["llm_request_settings"]["fireworks"] = invalid;
            let error = AgentConfig::from_jsonc(&root.to_string()).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        let custom = "accounts/acme/deployments/code";
        root["llm_request_settings"]["fireworks"] = json!({"api_key":"fw_secret", "model":custom, "retries":2, "connect_timeout_seconds":9, "stream_idle_timeout_seconds":85});
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(!format!("{config:?}").contains("fw_secret"));
        let agent = Agent::new(config);
        assert_eq!(agent.header["Authorization"], "Bearer fw_secret");
        assert_eq!(agent.llm_request_retries, 2);
        assert_eq!(agent.llm_connect_timeout.as_secs(), 9);
        assert_eq!(agent.stream_idle_timeout.as_secs(), 85);
        assert_eq!(agent.body["model"], custom);
        assert!(agent.status_text().contains("Fireworks AI"));
        assert!(!agent.status_text().contains("fw_secret"));
        root["llm_request_settings"]["fireworks"] = json!({"api_key":"fpk_secret"});
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert_eq!(config.llm_request_settings.fireworks.model, "");
        assert_eq!(
            config.llm_request_settings.fireworks.models_url,
            KeyProvider::Fireworks.models_url()
        );
    }
}
