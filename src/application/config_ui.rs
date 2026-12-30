//! Configuration and model-selection interactions.
use super::{
    Application, Interaction,
    config_edit::{ConfigPatch, patch_config_jsonc_file},
    editor::{ApiKeyKind, UnifiedEditor},
    picker::{PickerItem, PickerOutcome, PickerState},
};
use crate::agent::{
    chatgpt::{self, Action},
    config::{Provider, model_catalog},
    worker::Operation,
};
use crate::logging::AppLogger;
use serde_json::Value;
use std::io;

pub(super) const WEB_SEARCH_HELP: &str = "WebSearch sends search queries and page URLs to Tavily.\n\
    Get a key at https://app.tavily.com/ and paste it below.\n\
    Leave blank to disable WebSearch. Esc or Ctrl+C cancels.";

impl Application {
    pub(super) fn open_config(&mut self) {
        let active = self.config.llm_request_settings.provider;
        let mut items: Vec<_> = [
            (Provider::OpenRouter, "openrouter", "1. OpenRouter accounts"),
            (Provider::ChatGpt, "chatgpt", "2. ChatGPT accounts"),
        ]
        .into_iter()
        .map(|(provider, id, label)| PickerItem {
            id: id.into(),
            label: label.into(),
            detail: if provider == active {
                "Active".into()
            } else {
                String::new()
            },
        })
        .collect();
        items.push(PickerItem {
            id: "web_search".into(),
            label: "3. WebSearch".into(),
            detail: if self.config.web_search.api_key().is_some() {
                "Tavily enabled".into()
            } else {
                "Set Tavily API key".into()
            },
        });
        self.interaction = Interaction::Config(PickerState::new(
            "What would you like to configure?",
            items,
            false,
        ));
    }

    fn openrouter_accounts(&mut self) {
        if !self
            .config
            .llm_request_settings
            .openrouter
            .base_url
            .contains("openrouter.ai")
        {
            self.append_text("Warning: /config updates OpenRouter-like fields, but base_url is not an OpenRouter endpoint.\n");
        }
        let settings = &self.config.llm_request_settings;
        let model = settings
            .openrouter
            .body
            .get("model")
            .and_then(Value::as_str);
        let mut items = vec![
            PickerItem {
                id: "api_key".into(),
                label: "1. Set API key".into(),
                detail: String::new(),
            },
            PickerItem {
                id: "openrouter_model".into(),
                label: "2. Select model".into(),
                detail: model.unwrap_or_default().into(),
            },
        ];
        if settings.provider != Provider::OpenRouter {
            items.push(PickerItem {
                id: "use_openrouter".into(),
                label: "3. Switch back to OpenRouter".into(),
                detail: "Use saved model".into(),
            });
        }
        self.interaction =
            Interaction::Config(PickerState::new("OpenRouter accounts", items, false));
    }

    fn chatgpt_accounts(&mut self) -> io::Result<()> {
        let mut items = vec![PickerItem {
            id: "login".into(),
            label: "1. Continue with ChatGPT".into(),
            detail: "Add account or workspace".into(),
        }];
        let settings = &self.config.llm_request_settings;
        for account in chatgpt::accounts(&self.config_path)? {
            let active = settings.provider == Provider::ChatGpt
                && settings.chatgpt.account == Some(account.id);
            let mut add = |action: &str, label: &str| {
                items.push(PickerItem {
                    id: format!("{}:{}", action, account.id),
                    label: format!("{}. {} {}", items.len() + 1, label, account.label),
                    detail: if active {
                        "Selected".into()
                    } else {
                        String::new()
                    },
                });
            };
            if account.signed_in {
                add("use", "Select model for");
            }
            add("login", "Sign in again as");
            if account.signed_in {
                add("logout", "Sign out of");
            }
        }
        self.interaction = Interaction::Config(PickerState::new(
            format!("ChatGPT accounts · {}", chatgpt::USAGE),
            items,
            false,
        ));
        Ok(())
    }

    fn choose_login(&mut self, account: Option<uuid::Uuid>) -> io::Result<()> {
        if self.terminal.is_none() {
            return self.load_models(Some(Action::Login(account, None)));
        }
        let suffix = account.map(|id| format!(":{id}")).unwrap_or_default();
        self.interaction = Interaction::Config(PickerState::new(
            "Continue with ChatGPT",
            vec![
                PickerItem {
                    id: format!("browser{suffix}"),
                    label: "1. Sign in with browser".into(),
                    detail: "This machine".into(),
                },
                PickerItem {
                    id: format!("remote{suffix}"),
                    label: "2. Sign in on another device".into(),
                    detail: "QR code or link".into(),
                },
            ],
            false,
        ));
        Ok(())
    }

    fn load_models(&mut self, chatgpt: Option<Action>) -> io::Result<()> {
        let (reply, models) = std::sync::mpsc::channel();
        let expect_models = !matches!(chatgpt, Some(Action::Logout(_)));
        let operation = match chatgpt {
            Some(action) => Operation::ChatGpt { action, reply },
            None => Operation::ModelCatalog { reply },
        };
        self.start_operation(operation, "/config".into())?;
        self.pending_models = expect_models.then_some(models);
        self.return_to_command_editor();
        Ok(())
    }

    pub(super) fn finish_config_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(id) if id == "openrouter" => {
                self.openrouter_accounts();
                Ok(true)
            }
            PickerOutcome::Submit(id) if id == "openrouter_model" => {
                self.load_models(None)?;
                Ok(true)
            }
            PickerOutcome::Submit(id) if id == "chatgpt" => {
                if let Err(error) = self.chatgpt_accounts() {
                    self.append_text(&format!("Could not load ChatGPT accounts: {error}\n"));
                    self.last_command_status = 1;
                    self.return_to_command_editor();
                    self.finish_pending_command_log();
                }
                Ok(true)
            }
            PickerOutcome::Submit(id) if id == "use_openrouter" => {
                self.save_config_patch(ConfigPatch::OpenRouter, true)?;
                self.return_to_command_editor();
                Ok(true)
            }
            PickerOutcome::Submit(id) if id == "web_search" => {
                if self.terminal.is_some() {
                    self.append_text(&format!("{WEB_SEARCH_HELP}\n"));
                }
                self.interaction = Interaction::Editor(UnifiedEditor::api_key(ApiKeyKind::Tavily));
                Ok(true)
            }
            PickerOutcome::Submit(id) if id == "api_key" => {
                self.interaction =
                    Interaction::Editor(UnifiedEditor::api_key(ApiKeyKind::OpenRouter));
                Ok(true)
            }
            PickerOutcome::Submit(id) => {
                let (action, account) = match id.split_once(':') {
                    Some((action, id)) => (action, Some(id.parse().map_err(io::Error::other)?)),
                    None => (id.as_str(), None),
                };
                match (action, account) {
                    ("use", Some(id)) => self.load_models(Some(Action::Models(id)))?,
                    ("logout", Some(id)) => self.load_models(Some(Action::Logout(id)))?,
                    ("login", _) => self.choose_login(account)?,
                    ("browser", _) => self.load_models(Some(Action::Login(account, None)))?,
                    ("remote", _) => {
                        let (prompt, channel) = super::chatgpt_login::LoginPrompt::new();
                        self.load_models(Some(Action::Login(account, Some(channel))))?;
                        self.interaction = Interaction::ChatGptLogin(Box::new(prompt));
                    }
                    _ => return Ok(false),
                }
                Ok(true)
            }
            PickerOutcome::Cancel => {
                self.append_text("Config cancelled.\n");
                self.return_to_command_editor();
                self.finish_pending_command_log();
                Ok(true)
            }
            PickerOutcome::Changed => Ok(true),
            _ => Ok(false),
        }
    }

    pub(super) fn show_model_catalog(&mut self, catalog: model_catalog::ModelCatalog) {
        let title = format!(
            "Select model {}",
            model_catalog_source_label(&catalog.source)
        );
        let settings = &self.config.llm_request_settings;
        let (account, current) = match catalog.source {
            model_catalog::ModelCatalogSource::ChatGpt(id) => (
                Some(id),
                settings
                    .chatgpt
                    .model
                    .as_deref()
                    .filter(|_| settings.chatgpt.account == Some(id)),
            ),
            _ => (
                None,
                settings
                    .openrouter
                    .body
                    .get("model")
                    .and_then(Value::as_str),
            ),
        };
        let marker = match (settings.provider, account) {
            (Provider::OpenRouter, None) | (Provider::ChatGpt, Some(_)) => " (current)",
            _ => " (saved)",
        };
        let items = catalog
            .models
            .into_iter()
            .map(|model| {
                let is_current = current == Some(model.id.as_str());
                let context = model
                    .context_length
                    .map(format_context_length)
                    .unwrap_or_else(|| "n/a".to_string());
                PickerItem {
                    label: format!("{}{}", model.id, if is_current { marker } else { "" }),
                    id: model.id,
                    detail: model.name.map_or_else(
                        || format!("ctx: {context}"),
                        |name| format!("ctx: {context}  {name}"),
                    ),
                }
            })
            .collect();
        self.interaction = Interaction::Models(
            PickerState::new(title, items, true).with_selected_id(current),
            account,
        );
    }

    pub(super) fn finish_model_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(model) => {
                let settings = &self.config.llm_request_settings;
                let (patch, model_changed) =
                    if let Interaction::Models(_, Some(id)) = &self.interaction {
                        let changed = settings.provider != Provider::ChatGpt
                            || settings.chatgpt.account != Some(*id)
                            || settings.chatgpt.model.as_ref() != Some(&model);
                        (ConfigPatch::ChatGpt(*id, model), changed)
                    } else {
                        let changed = settings.provider != Provider::OpenRouter
                            || settings
                                .openrouter
                                .body
                                .get("model")
                                .and_then(Value::as_str)
                                != Some(model.as_str());
                        (ConfigPatch::OpenRouterModel(model), changed)
                    };
                self.save_config_patch(patch, model_changed)?;
                self.return_to_command_editor();
                Ok(true)
            }
            PickerOutcome::Cancel => {
                self.append_text("Config cancelled.\n");
                self.return_to_command_editor();
                self.finish_pending_command_log();
                Ok(true)
            }
            PickerOutcome::Changed => Ok(true),
            _ => Ok(false),
        }
    }

    pub(super) fn save_config_patch(
        &mut self,
        patch: ConfigPatch,
        model_changed: bool,
    ) -> io::Result<()> {
        if !self.config_path.exists() {
            self.config.save_at(&self.config_path)?;
        }
        let web_only = matches!(patch, ConfigPatch::TavilyKey(_));
        self.config = match patch_config_jsonc_file(&self.config_path, patch) {
            Ok(config) => config,
            Err(error) => {
                self.append_text(&format!("Could not save configuration: {error}\n"));
                self.last_command_status = 1;
                self.finish_pending_command_log();
                return Ok(());
            }
        };
        if model_changed {
            self.logger = AppLogger::start_session()?;
        }
        if web_only {
            self.start_operation(
                Operation::WebSearch(self.config.web_search.clone()),
                "/config".into(),
            )?;
            let status = if self.config.web_search.api_key().is_some() {
                "enabled"
            } else {
                "disabled"
            };
            self.pending_config_confirmation = Some(format!("Config saved. WebSearch {status}.\n"));
            return Ok(());
        }
        self.apply_configuration(
            format!("Config saved to {}\n", self.config_path.display()),
            "/config",
        )?;
        Ok(())
    }

    pub(super) fn apply_configuration(
        &mut self,
        confirmation: String,
        command: &str,
    ) -> io::Result<()> {
        self.start_operation(
            crate::agent::worker::Operation::Configure {
                config: Box::new(self.config.clone()),
                logger: self.logger.clone(),
            },
            command.into(),
        )?;
        self.pending_config_confirmation = Some(confirmation);
        Ok(())
    }
}
fn model_catalog_source_label(source: &model_catalog::ModelCatalogSource) -> &'static str {
    match source {
        model_catalog::ModelCatalogSource::ChatGpt(_) => "(ChatGPT plan)",
        model_catalog::ModelCatalogSource::Fresh => "(OpenRouter)",
        model_catalog::ModelCatalogSource::Cache => "(OpenRouter, cache)",
        model_catalog::ModelCatalogSource::StaleCache => "(OpenRouter, stale cache)",
        model_catalog::ModelCatalogSource::Fallback => "(OpenRouter, fallback)",
    }
}

fn format_context_length(context_length: u64) -> String {
    if context_length >= 1_000_000 {
        format!("{}m", context_length / 1_000_000)
    } else if context_length >= 1_000 {
        format!("{}k", context_length / 1_000)
    } else {
        context_length.to_string()
    }
}
