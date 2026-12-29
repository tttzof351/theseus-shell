//! OAuth records live in the config JSONC, outside the LLM body and headers.
//! Read fresh on demand so Agent clones and Debug never contain tokens.
use crate::agent::config::{ConfigUpdate, jsonc_parse_options};
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, io, path::Path, time::Duration};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
pub(super) struct Credentials {
    pub access_token: String,
    pub refresh_token: String,
    pub id_token: String,
    pub scope: String,
    pub expires_at: u64,
    pub earliest_refresh_at: u64,
}

impl Credentials {
    pub fn enabled(&self) -> bool {
        self.scope
            .split_ascii_whitespace()
            .any(|s| s == "chatgpt.tokens.use.direct")
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Account {
    pub id: Uuid,
    pub client_id: String,
    pub subject: String,
    pub email: Option<String>,
    pub credentials: Option<Credentials>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Store {
    pub host: Uuid,
    pub accounts: Vec<Account>,
}

impl Store {
    pub fn read(path: &Path) -> io::Result<Self> {
        Self::parse(&fs::read_to_string(path)?)
    }
    fn parse(text: &str) -> io::Result<Self> {
        let mut root = jsonc_parser::parse_to_serde_value::<Value>(text, &jsonc_parse_options())
            .map_err(|_| io::Error::other("Invalid config JSONC"))?;
        match root.get_mut("chatgpt_auth") {
            Some(auth) => serde_json::from_value(auth.take())
                .map_err(|_| io::Error::other("Invalid chatgpt_auth in config.jsonc")),
            None => Ok(Self {
                host: Uuid::new_v4(),
                accounts: vec![],
            }),
        }
    }
    pub fn account(&mut self, id: Uuid) -> io::Result<&mut Account> {
        self.accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(super::sign_in_required)
    }
}

pub(super) struct Locked {
    update: ConfigUpdate,
    pub store: Store,
}

impl Locked {
    pub async fn open(path: &Path) -> io::Result<Self> {
        let update = tokio::time::timeout(Duration::from_secs(35), async {
            loop {
                match ConfigUpdate::start(path) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        tokio::time::sleep(Duration::from_millis(40)).await
                    }
                    result => return result,
                }
            }
        })
        .await
        .map_err(|_| io::Error::other("ChatGPT account is busy"))??;
        let store = Store::parse(&update.read()?)?;
        Ok(Self { update, store })
    }

    pub fn save(&self) -> io::Result<()> {
        let root = CstRootNode::parse(&self.update.read_settings()?, &jsonc_parse_options())
            .map_err(|_| io::Error::other("Invalid config JSONC"))?;
        let object = root
            .object_value()
            .ok_or_else(|| io::Error::other("Expected configuration object"))?;
        let value = input(serde_json::to_value(&self.store)?);
        if let Some(prop) = object.get("chatgpt_auth") {
            prop.set_value(value);
        } else {
            object.append("chatgpt_auth", value);
        }
        self.update.commit(&root.to_string())?;
        Ok(())
    }
}

fn input(value: Value) -> CstInputValue {
    match value {
        Value::Object(fields) => {
            CstInputValue::Object(fields.into_iter().map(|(k, v)| (k, input(v))).collect())
        }
        Value::Array(items) => CstInputValue::Array(items.into_iter().map(input).collect()),
        Value::Null => CstInputValue::Null,
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => s.into(),
        Value::Bool(b) => b.into(),
    }
}
