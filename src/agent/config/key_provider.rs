//! Settings for streaming Chat Completions providers using API keys.
use super::{Provider, RequestSettings, models};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyProvider {
    Zai,
    Fireworks,
    LiteLlm,
    MiniMax,
}

impl KeyProvider {
    pub(crate) fn provider(self) -> Provider {
        match self {
            Self::Zai => Provider::Zai,
            Self::Fireworks => Provider::Fireworks,
            Self::LiteLlm => Provider::LiteLlm,
            Self::MiniMax => Provider::MiniMax,
        }
    }

    pub(crate) fn section(self) -> &'static str {
        self.provider().section()
    }

    pub(crate) fn endpoint(self) -> &'static str {
        match self {
            Self::Zai => "https://api.z.ai/api/coding/paas/v4/chat/completions",
            Self::MiniMax => "https://api.minimax.io/v1/chat/completions",
            Self::LiteLlm => "",
            Self::Fireworks => "https://api.fireworks.ai/inference/v1/chat/completions",
        }
    }

    pub(crate) fn models_url(self) -> &'static str {
        match self {
            Self::Zai => "https://api.z.ai/api/coding/paas/v4/models",
            Self::MiniMax => "https://api.minimax.io/v1/models",
            Self::LiteLlm => "",
            Self::Fireworks => "https://api.fireworks.ai/inference/v1/models",
        }
    }

    pub(crate) fn defaults(self) -> RequestSettings {
        let mut template = RequestSettings::with_bearer(self.endpoint());
        template.models_url = self.models_url().into();
        let body = &mut template.body;
        match self {
            Self::Zai => {
                body.insert(
                    "thinking".into(),
                    json!({"type":"enabled","clear_thinking":false}),
                );
                body.insert("tool_stream".into(), json!(true));
            }
            Self::LiteLlm => {
                body.insert(
                    "stream_options".into(),
                    json!({"include_usage": models::DEFAULT_LITELLM_INCLUDE_USAGE}),
                );
            }
            Self::MiniMax => {
                body.insert("stream_options".into(), json!({"include_usage": true}));
            }
            Self::Fireworks => {}
        }
        template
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
}

// Custom accepts query parameters (e.g. an API version) and uses the URL as given.
pub(crate) fn provider_url(input: &str) -> Option<reqwest::Url> {
    if input
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let (scheme, rest) = input.split_once("://")?;
    if !matches!(scheme, "http" | "https")
        || rest.starts_with('/')
        || rest.split(['/', '?']).next()?.contains('@')
    {
        return None;
    }
    let url = reqwest::Url::parse(input).ok()?;
    (url.has_host() && url.fragment().is_none()).then_some(url)
}

// Store one API root for LiteLLM. Never let a separate catalog URL receive the key.
pub(crate) fn litellm_base_url(input: &str) -> Option<String> {
    let url = provider_url(input)?;
    if url.query().is_some() {
        return None;
    }
    let root = url.as_str().trim_end_matches('/');
    Some(
        root.strip_suffix("/chat/completions")
            .unwrap_or(root)
            .trim_end_matches('/')
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, AgentConfig};
    use serde_json::Value;

    #[test]
    fn litellm_uses_one_api_root_and_keeps_existing_configs_valid() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        assert_eq!(
            settings["litellm"],
            json!({
                "base_url":"", "header":{"Authorization":"","Content-Type":"application/json"}, "image_input":false,
                "request_timeout_seconds":180, "body":{"model":"","stream":true,"stream_options":{"include_usage":true}},
                "retries":3, "connect_timeout_seconds":30, "stream_idle_timeout_seconds":60
            })
        );
        settings.as_object_mut().unwrap().remove("litellm");
        let old = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert_eq!(old.llm_request_settings.provider, Provider::OpenRouter);
        root["llm_request_settings"]["provider"] = json!("litellm");
        assert!(AgentConfig::from_jsonc(&root.to_string()).is_err());
        for invalid in [
            json!({"api_key":"secret"}),
            json!({"base_url":"", "api_key":"secret"}),
            json!({"base_url":"https://gateway", "api_key":"secret", "models_url":"https://other.test"}),
            json!({"base_url":"https://gateway", "api_key":"secret\nheader"}),
        ] {
            root["llm_request_settings"]["litellm"] = invalid;
            let error = AgentConfig::from_jsonc(&root.to_string()).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        root["llm_request_settings"]["litellm"] = json!({
            "base_url":"https://gateway.test/proxy/v1/chat/completions/",
            "api_key":"secret", "model":"team/model", "stream_idle_timeout_seconds":81
        });
        let config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert_eq!(
            config.llm_request_settings.active().base_url,
            "https://gateway.test/proxy/v1"
        );
        assert!(!format!("{config:?}").contains("secret"));
        let agent = Agent::new(config);
        assert_eq!(
            agent.base_url,
            "https://gateway.test/proxy/v1/chat/completions"
        );
        assert_eq!(agent.header["Authorization"], "Bearer secret");
        assert_eq!(agent.stream_idle_timeout.as_secs(), 81);
        assert_eq!(agent.body["model"], "team/model");
        assert!(agent.status_text().contains("LiteLLM"));
        assert!(!agent.status_text().contains("secret"));
    }

    #[test]
    fn provider_urls_reject_invalid_hosts_and_embedded_credentials() {
        assert!(provider_url("https://gateway/path?api-version=1").is_some());
        assert_eq!(
            litellm_base_url("http://localhost:4000/").as_deref(),
            Some("http://localhost:4000")
        );
        for bad in [
            "",
            "proxy/v1",
            "ftp://gateway",
            "https:///gateway",
            "https://user:password@host",
            "https://gateway/?key=secret",
            "https://gateway#frag",
            "https://bad host",
            "http://host\n/path",
            r"https://host\path",
        ] {
            assert_eq!(litellm_base_url(bad), None, "{bad}");
            if !bad.contains('?') {
                assert!(provider_url(bad).is_none(), "{bad}");
            }
        }
    }

    #[test]
    fn minimax_pins_the_international_endpoints_and_keeps_the_key_private() {
        let mut root: Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        settings["provider"] = json!("minimax");
        let plan = &mut settings["minimax"];
        assert_eq!(
            plan["base_url"],
            "https://api.minimax.io/v1/chat/completions"
        );
        assert_eq!(plan["models_url"], "https://api.minimax.io/v1/models");
        assert_eq!(
            plan["body"],
            json!({"model":"","stream":true,"stream_options":{"include_usage":true}})
        );
        plan["header"]["Authorization"] = "Bearer sk-cp-fixture".into();
        plan["body"]["model"] = "MiniMax-M4".into();
        for field in ["base_url", "models_url"] {
            let mut invalid = root.clone();
            invalid["llm_request_settings"]["minimax"][field] = "https://other.test/v1".into();
            let error = AgentConfig::from_jsonc(&invalid.to_string())
                .unwrap_err()
                .to_string();
            assert!(error.contains(field) && !error.contains("sk-cp-fixture"));
        }
        let mut config = AgentConfig::from_jsonc(&root.to_string()).unwrap();
        assert!(!format!("{config:?}").contains("sk-cp-fixture"));
        config
            .llm_request_settings
            .minimax
            .as_mut()
            .unwrap()
            .base_url = "https://other.test".into();
        let agent = Agent::new(config);
        assert_eq!(agent.base_url, KeyProvider::MiniMax.endpoint());
        assert_eq!(agent.header["Authorization"], "Bearer sk-cp-fixture");
        assert!(agent.status_text().contains("MiniMax M Plan"));
        assert!(!agent.status_text().contains("sk-cp-fixture"));
    }

    #[test]
    fn zai_defaults_and_validation_keep_requests_on_the_plan() {
        let mut root: serde_json::Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        assert_eq!(settings["zai"]["base_url"], KeyProvider::Zai.endpoint());
        assert_eq!(settings["zai"]["body"]["model"], "");
        assert_eq!(settings["zai"]["models_url"], KeyProvider::Zai.models_url());
        assert_eq!(settings["zai"]["header"]["Authorization"], "");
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
                "body":{"model":"","stream":true}, "image_input":false,
                "header":{"Authorization":"","Content-Type":"application/json"},"request_timeout_seconds":180, "retries":3, "connect_timeout_seconds":30, "stream_idle_timeout_seconds":60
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
        assert_eq!(config.llm_request_settings.active().model(), None);
        assert_eq!(
            config.llm_request_settings.active().models_url,
            KeyProvider::Fireworks.models_url()
        );
    }
}
