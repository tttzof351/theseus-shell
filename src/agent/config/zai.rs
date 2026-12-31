//! Z.ai GLM Coding Plan uses a dedicated Chat Completions endpoint.
use super::{RequestSettings, models};
use serde_json::json;
use std::{collections::BTreeMap, fmt, io};

pub(crate) const CODING_URL: &str = "https://api.z.ai/api/coding/paas/v4/chat/completions";
pub(crate) const MODELS: &[&str] = &["glm-5.4", "glm-5.3", "glm-5.3-flash"];

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ZaiSettings {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub retries: usize,
    pub connect_timeout_seconds: usize,
    pub stream_idle_timeout_seconds: usize,
}

impl Default for ZaiSettings {
    fn default() -> Self {
        Self {
            base_url: CODING_URL.into(),
            api_key: String::new(),
            model: MODELS[0].into(),
            retries: models::DEFAULT_LLM_REQUEST_RETRIES,
            connect_timeout_seconds: models::DEFAULT_LLM_CONNECT_TIMEOUT_SECONDS,
            stream_idle_timeout_seconds: models::DEFAULT_STREAM_IDLE_TIMEOUT_SECONDS,
        }
    }
}

impl fmt::Debug for ZaiSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZaiSettings")
            .field("model", &self.model)
            .field("configured", &!self.api_key.is_empty())
            .finish_non_exhaustive()
    }
}

impl ZaiSettings {
    pub(super) fn validate(&self) -> io::Result<()> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
        if self.base_url != CODING_URL {
            return Err(invalid(
                "llm_request_settings.zai.base_url must use the Z.ai Coding Plan endpoint",
            ));
        }
        if self.stream_idle_timeout_seconds == 0 {
            return Err(invalid(
                "llm_request_settings.zai.stream_idle_timeout_seconds must be positive",
            ));
        }
        if self.model.trim().is_empty() {
            return Err(invalid("llm_request_settings.zai.model must not be empty"));
        }
        if !self.api_key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("Invalid Z.ai API key"));
        }
        Ok(())
    }

    pub(crate) fn into_request(self) -> RequestSettings {
        RequestSettings {
            base_url: CODING_URL.into(),
            header: if self.api_key.is_empty() {
                BTreeMap::new()
            } else {
                BTreeMap::from([("Authorization".into(), format!("Bearer {}", self.api_key))])
            },
            body: serde_json::Map::from_iter([
                ("model".into(), json!(self.model)),
                ("stream".into(), json!(true)),
                (
                    "thinking".into(),
                    json!({"type":"enabled","clear_thinking":false}),
                ),
            ]),
            retries: self.retries,
            connect_timeout_seconds: self.connect_timeout_seconds,
            request_timeout_seconds: 0,
            stream_idle_timeout_seconds: Some(self.stream_idle_timeout_seconds),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, AgentConfig};

    #[test]
    fn zai_defaults_and_validation_keep_requests_on_the_plan() {
        let mut root: serde_json::Value =
            serde_json::from_str(&AgentConfig::default_empty().to_jsonc()).unwrap();
        let settings = &mut root["llm_request_settings"];
        assert_eq!(settings["zai"]["base_url"], CODING_URL);
        assert_eq!(settings["zai"]["model"], "glm-5.4");
        assert_eq!(settings["zai"]["api_key"], "");
        settings["provider"] = json!("zai");
        for invalid in [
            json!({}),
            json!({"api_key":"test", "model":false}),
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
        assert_eq!(agent.base_url, CODING_URL);
        assert_eq!(agent.stream_idle_timeout.as_secs(), 81);
        assert_eq!(agent.body["stream"], true);
        assert_eq!(agent.header["Authorization"], "Bearer secret");
    }
}
