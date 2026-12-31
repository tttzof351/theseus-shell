//! Configuration and model-selection interactions.
use super::{
    Application, Interaction,
    config_edit::{ConfigPatch, patch_config_jsonc_file},
    editor::{ApiKeyKind, UnifiedEditor},
    picker::{PickerItem, PickerOutcome, PickerState},
};
use crate::agent::{
    chatgpt::{self, Action},
    config::{
        KeyProvider, LlmRequestSettings, Provider, has_authorization, model_catalog,
        model_catalog::{CatalogRequest, CatalogStatus, ModelCatalogSource},
    },
    worker::Operation,
};
use crate::logging::AppLogger;
use serde_json::Value;
use std::io;
use uuid::Uuid;

pub(super) const WEB_SEARCH_HELP: &str = "WebSearch sends search queries and page URLs to Tavily.\n\
    Get a key at https://app.tavily.com/ and paste it below.\n\
    Esc or Ctrl+C cancels.";

#[derive(Clone, Copy)]
pub(super) enum ConfigAction {
    Model,
    Providers,
    Accounts,
    WebSearch,
    Manage(ApiKeyKind),
    Edit(ApiKeyKind),
    ConfirmRemoval(ApiKeyKind),
    Remove(ApiKeyKind),
    Use(ApiKeyKind),
    DisableSearch,
    Account(Uuid),
    Login(Option<Uuid>),
    Browser(Option<Uuid>),
    Remote(Option<Uuid>),
    Logout(Uuid),
    Cancel,
}

pub(super) enum ConfigCompletion {
    Message(String),
    SelectModel(ApiKeyKind),
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenRouter => "OpenRouter",
        Provider::ChatGpt => "ChatGPT",
        Provider::Zai => "Z.ai",
        Provider::Fireworks => "Fireworks AI",
    }
}

fn active_model(settings: &LlmRequestSettings) -> Option<&str> {
    match settings.provider {
        Provider::OpenRouter => settings
            .openrouter
            .body
            .get("model")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty()),
        Provider::ChatGpt => settings.chatgpt.model.as_deref(),
        Provider::Zai => KeyProvider::Zai.saved_model(settings),
        Provider::Fireworks => KeyProvider::Fireworks.saved_model(settings),
    }
}

impl ApiKeyKind {
    fn title(self) -> &'static str {
        match self {
            Self::OpenRouter => "OpenRouter",
            Self::Provider(KeyProvider::Zai) => "Z.ai GLM Coding Plan",
            Self::Provider(KeyProvider::Fireworks) => "Fireworks AI",
            Self::Tavily => "Tavily",
        }
    }
}

impl Application {
    fn menu(&mut self, title: impl Into<String>, options: &[(ConfigAction, &str, &str)]) {
        let (items, actions) = options
            .iter()
            .enumerate()
            .map(|(i, &(action, label, detail))| {
                (
                    PickerItem {
                        id: i.to_string(),
                        label: format!("{}. {label}", i + 1),
                        detail: detail.into(),
                    },
                    action,
                )
            })
            .unzip();
        self.interaction = Interaction::Config(PickerState::new(title, items, false), actions);
    }

    pub(super) fn open_config(&mut self) {
        let settings = &self.config.llm_request_settings;
        let model = active_model(settings).unwrap_or("Not selected").to_owned();
        let search = if self.config.web_search.api_key().is_some() {
            "Tavily"
        } else {
            "None"
        };
        self.menu(
            "What would you like to configure?",
            &[
                (ConfigAction::Model, "Select model", &model),
                (
                    ConfigAction::Providers,
                    "Model providers",
                    provider_name(settings.provider),
                ),
                (ConfigAction::WebSearch, "Web search providers", search),
            ],
        );
    }

    fn key_configured(&self, kind: ApiKeyKind) -> bool {
        let settings = &self.config.llm_request_settings;
        match kind {
            ApiKeyKind::OpenRouter => has_authorization(&settings.openrouter.header),
            ApiKeyKind::Provider(provider) => !provider.settings(settings).api_key.is_empty(),
            ApiKeyKind::Tavily => !self.config.web_search.tavily_api_key.trim().is_empty(),
        }
    }

    fn model_providers(&mut self) {
        let settings = &self.config.llm_request_settings;
        let status = |provider, configured| match (settings.provider == provider, configured) {
            (true, true) => "Active",
            (true, false) => "Selected · Not configured",
            (false, true) => "Configured",
            (false, false) => "Not configured",
        };
        let entry = |provider: KeyProvider| {
            let kind = ApiKeyKind::Provider(provider);
            (
                ConfigAction::Manage(kind),
                provider_name(provider.provider()),
                status(provider.provider(), self.key_configured(kind)),
            )
        };
        let chat = match chatgpt::accounts(&self.config_path) {
            Ok(accounts) => status(
                Provider::ChatGpt,
                accounts.iter().any(|a| {
                    a.signed_in
                        && (settings.provider != Provider::ChatGpt
                            || Some(a.id) == settings.chatgpt.account)
                }),
            ),
            Err(_) => "Accounts unavailable",
        };
        self.menu(
            "Model providers",
            &[
                (
                    ConfigAction::Manage(ApiKeyKind::OpenRouter),
                    "OpenRouter",
                    status(
                        Provider::OpenRouter,
                        self.key_configured(ApiKeyKind::OpenRouter),
                    ),
                ),
                (ConfigAction::Accounts, "ChatGPT", chat),
                entry(KeyProvider::Zai),
                entry(KeyProvider::Fireworks),
            ],
        );
    }

    fn web_providers(&mut self) {
        let active = self.config.web_search.api_key().is_some();
        let detail = if active {
            "Active"
        } else if self.key_configured(ApiKeyKind::Tavily) {
            "Configured"
        } else {
            "Not configured"
        };
        self.menu(
            "Web search providers",
            &[
                (ConfigAction::Manage(ApiKeyKind::Tavily), "Tavily", detail),
                (
                    ConfigAction::DisableSearch,
                    "None",
                    if active {
                        "Disable web search"
                    } else {
                        "Active"
                    },
                ),
            ],
        );
    }

    fn warn_custom_router(&mut self) {
        if !self
            .config
            .llm_request_settings
            .openrouter
            .base_url
            .contains("openrouter.ai")
        {
            self.append_text("Warning: /config updates OpenRouter-like fields, but base_url is not an OpenRouter endpoint.\n");
        }
    }

    fn manage_key(&mut self, kind: ApiKeyKind) {
        if kind == ApiKeyKind::OpenRouter {
            self.warn_custom_router();
        }
        if !self.key_configured(kind) {
            self.edit_key(kind);
            return;
        }
        let options = [
            (ConfigAction::Use(kind), "Use saved API key", ""),
            (ConfigAction::Edit(kind), "Update API key", ""),
            (ConfigAction::ConfirmRemoval(kind), "Remove API key", ""),
        ];
        let active_search =
            kind == ApiKeyKind::Tavily && self.config.web_search.api_key().is_some();
        let options = if active_search {
            &options[1..]
        } else {
            &options[..]
        };
        self.menu(kind.title(), options);
    }

    fn edit_key(&mut self, kind: ApiKeyKind) {
        if kind == ApiKeyKind::Tavily && self.terminal.is_some() {
            self.append_text(&format!("{WEB_SEARCH_HELP}\n"));
        }
        self.interaction = Interaction::Editor(UnifiedEditor::api_key(kind));
    }

    fn chatgpt_accounts(&mut self, quick: bool) -> io::Result<()> {
        let accounts = match chatgpt::accounts(&self.config_path) {
            Ok(accounts) => accounts,
            Err(error) => {
                self.append_text(&format!("Could not load ChatGPT accounts: {error}\n"));
                self.last_command_status = 1;
                self.return_to_command_editor();
                self.finish_pending_command_log();
                return Ok(());
            }
        };
        let settings = &self.config.llm_request_settings;
        let mut options = Vec::new();
        for account in &accounts {
            let active = settings.provider == Provider::ChatGpt
                && settings.chatgpt.account == Some(account.id);
            if account.signed_in {
                if quick && active {
                    return self.chatgpt_action(Action::Models(account.id));
                }
                options.push((
                    ConfigAction::Account(account.id),
                    account.label.as_str(),
                    if active { "Active" } else { "" },
                ));
            } else {
                options.push((
                    ConfigAction::Login(Some(account.id)),
                    account.label.as_str(),
                    "Sign in again",
                ));
            }
        }
        options.push((
            ConfigAction::Login(None),
            "Add account",
            "Continue with ChatGPT",
        ));
        for account in accounts.iter().filter(|a| a.signed_in) {
            options.push((
                ConfigAction::Login(Some(account.id)),
                "Sign in again",
                &account.label,
            ));
            options.push((ConfigAction::Logout(account.id), "Sign out", &account.label));
        }
        self.menu(format!("ChatGPT accounts · {}", chatgpt::USAGE), &options);
        Ok(())
    }

    fn choose_login(&mut self, account: Option<Uuid>) -> io::Result<()> {
        if self.terminal.is_none() {
            return self.chatgpt_action(Action::Login(account, None));
        }
        self.menu(
            "Continue with ChatGPT",
            &[
                (
                    ConfigAction::Browser(account),
                    "Sign in with browser",
                    "This machine",
                ),
                (
                    ConfigAction::Remote(account),
                    "Sign in on another device",
                    "QR code or link",
                ),
            ],
        );
        Ok(())
    }

    pub(super) fn use_saved_key(&mut self, kind: ApiKeyKind) -> io::Result<()> {
        match kind {
            ApiKeyKind::OpenRouter => self.load_catalog(CatalogRequest::OpenRouter)?,
            ApiKeyKind::Provider(provider) => {
                let key = &provider.settings(&self.config.llm_request_settings).api_key;
                self.load_catalog(CatalogRequest::Key(provider, key.clone()))?;
            }
            ApiKeyKind::Tavily => self.save_config_patch(ConfigPatch::WebSearchDisabled(false))?,
        }
        Ok(())
    }

    fn select_active_model(&mut self) -> io::Result<()> {
        let kind = match self.config.llm_request_settings.provider {
            Provider::ChatGpt => return self.chatgpt_accounts(true),
            Provider::OpenRouter => {
                self.warn_custom_router();
                ApiKeyKind::OpenRouter
            }
            Provider::Zai => ApiKeyKind::Provider(KeyProvider::Zai),
            Provider::Fireworks => ApiKeyKind::Provider(KeyProvider::Fireworks),
        };
        if self.key_configured(kind) {
            self.use_saved_key(kind)
        } else {
            self.edit_key(kind);
            Ok(())
        }
    }

    fn load_catalog(&mut self, request: CatalogRequest) -> io::Result<()> {
        self.start_catalog(true, |reply| Operation::ModelCatalog { request, reply })
    }

    fn chatgpt_action(&mut self, action: Action) -> io::Result<()> {
        self.start_catalog(!matches!(action, Action::Logout(_)), |reply| {
            Operation::ChatGpt { action, reply }
        })
    }

    fn start_catalog(
        &mut self,
        expect_models: bool,
        operation: impl FnOnce(std::sync::mpsc::Sender<model_catalog::ModelCatalog>) -> Operation,
    ) -> io::Result<()> {
        let (reply, models) = std::sync::mpsc::channel();
        let operation = operation(reply);
        self.start_operation(operation, "/config".into())?;
        self.pending_models = expect_models.then_some(models);
        if !matches!(self.interaction, Interaction::Editor(_)) {
            self.return_to_command_editor();
        }
        Ok(())
    }

    pub(super) fn finish_config_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        use ConfigAction::*;
        let action = match outcome {
            PickerOutcome::Submit(id) => {
                let Interaction::Config(_, actions) = &self.interaction else {
                    return Ok(false);
                };
                let Some(action) = id.parse::<usize>().ok().and_then(|i| actions.get(i)) else {
                    return Ok(false);
                };
                *action
            }
            PickerOutcome::Cancel => Cancel,
            PickerOutcome::Changed => return Ok(true),
            PickerOutcome::Unchanged => return Ok(false),
        };
        match action {
            Model => self.select_active_model()?,
            Providers => self.model_providers(),
            Accounts => self.chatgpt_accounts(false)?,
            WebSearch => self.web_providers(),
            Manage(kind) => self.manage_key(kind),
            Edit(kind) => self.edit_key(kind),
            Use(kind) => self.use_saved_key(kind)?,
            ConfirmRemoval(kind) => self.menu(
                format!("Remove {} API key?", kind.title()),
                &[(Cancel, "Cancel", ""), (Remove(kind), "Remove API key", "")],
            ),
            Remove(kind) => self.save_key(kind, "")?,
            DisableSearch if self.config.web_search.api_key().is_some() => {
                self.save_config_patch(ConfigPatch::WebSearchDisabled(true))?
            }
            DisableSearch => {
                self.return_to_command_editor();
                self.finish_pending_command_log();
            }
            Account(id) => self.chatgpt_action(Action::Models(id))?,
            Logout(id) => self.chatgpt_action(Action::Logout(id))?,
            Login(account) => self.choose_login(account)?,
            Browser(account) => self.chatgpt_action(Action::Login(account, None))?,
            Remote(account) => {
                let (prompt, channel) = super::chatgpt_login::LoginPrompt::new();
                self.chatgpt_action(Action::Login(account, Some(channel)))?;
                self.interaction = Interaction::ChatGptLogin(Box::new(prompt));
            }
            Cancel => self.cancel_config(),
        }
        Ok(true)
    }

    fn cancel_config(&mut self) {
        self.append_text("Config cancelled.\n");
        self.return_to_command_editor();
        self.finish_pending_command_log();
    }

    pub(super) fn submit_api_key(&mut self, kind: ApiKeyKind, text: &str) -> io::Result<()> {
        let key = text.trim();
        let key = if kind == ApiKeyKind::Tavily {
            key
        } else {
            key.strip_prefix("Bearer ").unwrap_or(key).trim()
        };
        if key.is_empty() || key == "Bearer" {
            self.cancel_config();
            return Ok(());
        }
        self.save_key(kind, key)
    }

    fn save_key(&mut self, kind: ApiKeyKind, key: &str) -> io::Result<()> {
        let patch = match kind {
            ApiKeyKind::Tavily => ConfigPatch::TavilyKey(key.into()),
            ApiKeyKind::Provider(provider) => ConfigPatch::ProviderKey(provider, key.into()),
            ApiKeyKind::OpenRouter => ConfigPatch::SetAuthorization(if key.is_empty() {
                String::new()
            } else {
                format!("Bearer {key}")
            }),
        };
        self.save_config_patch(patch)
    }

    pub(super) fn show_model_catalog(&mut self, catalog: model_catalog::ModelCatalog) {
        let mut title = format!(
            "Select model {}",
            model_catalog_source_label(&catalog.source)
        );
        let settings = &self.config.llm_request_settings;
        let (provider, current) = match catalog.source {
            ModelCatalogSource::Api(Some(key), _) => (key.provider(), key.saved_model(settings)),
            ModelCatalogSource::ChatGpt(id) => (
                Provider::ChatGpt,
                settings
                    .chatgpt
                    .model
                    .as_deref()
                    .filter(|_| settings.chatgpt.account == Some(id)),
            ),
            _ => (
                Provider::OpenRouter,
                settings
                    .openrouter
                    .body
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty()),
            ),
        };
        let marker = if settings.provider == provider {
            " (current)"
        } else {
            " (saved)"
        };
        let mut models = catalog.models;
        if let ModelCatalogSource::Api(Some(key), _) = catalog.source
            && key.fire_pass(&key.settings(settings).api_key)
        {
            title.push_str(" · Fire Pass · accounts/fireworks/routers/…");
        }
        // A custom deployment may be absent from the provider's catalog.
        // Keep it selectable without adding unlisted models to ChatGPT accounts.
        if provider != Provider::ChatGpt
            && let Some(id) = current.filter(|id| !id.trim().is_empty())
            && !models.iter().any(|m| m.id == id)
        {
            models.push(model_catalog::ModelOption {
                id: id.to_owned(),
                name: Some("Not in catalog".into()),
                context_length: None,
            });
        }
        let items = models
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
        if let Interaction::Editor(editor) = &self.interaction {
            self.saved_picker_draft = Some(editor.clone());
        }
        self.interaction = Interaction::Models(
            PickerState::new(title, items, true)
                .with_selected_id(current)
                .with_custom_id(provider != Provider::ChatGpt),
            catalog.source,
        );
    }

    pub(super) fn finish_model_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(model) => {
                let Interaction::Models(_, source) = &self.interaction else {
                    return Ok(false);
                };
                let patch = match source {
                    ModelCatalogSource::Api(Some(provider), _) => {
                        let key = &provider.settings(&self.config.llm_request_settings).api_key;
                        if !provider.accepts_model(key, &model) {
                            self.append_text(
                                "Fire Pass requires an accounts/fireworks/routers/ ID.\n",
                            );
                            self.return_to_command_editor();
                            self.last_command_status = 1;
                            self.finish_pending_command_log();
                            return Ok(true);
                        }
                        ConfigPatch::ProviderModel(*provider, model)
                    }
                    ModelCatalogSource::ChatGpt(id) => ConfigPatch::ChatGpt(*id, model),
                    _ => ConfigPatch::OpenRouterModel(model),
                };
                self.save_config_patch(patch)?;
            }
            PickerOutcome::Cancel => self.cancel_config(),
            PickerOutcome::Changed => (),
            PickerOutcome::Unchanged => return Ok(false),
        }
        Ok(true)
    }

    fn save_config_patch(&mut self, patch: ConfigPatch) -> io::Result<()> {
        self.return_to_command_editor();
        if !self.config_path.exists() {
            self.config.save_at(&self.config_path)?;
        }
        let key = match &patch {
            ConfigPatch::ProviderKey(provider, key) => Some((
                ApiKeyKind::Provider(*provider),
                provider.provider(),
                format!("Bearer {key}"),
            )),
            ConfigPatch::SetAuthorization(value) => {
                Some((ApiKeyKind::OpenRouter, Provider::OpenRouter, value.clone()))
            }
            _ => None,
        };
        let web_only = matches!(
            patch,
            ConfigPatch::TavilyKey(_) | ConfigPatch::WebSearchDisabled(_)
        );
        let config = match patch_config_jsonc_file(&self.config_path, patch) {
            Ok(config) => config,
            Err(error) => {
                self.append_text(&format!("Could not save configuration: {error}\n"));
                self.last_command_status = 1;
                self.finish_pending_command_log();
                return Ok(());
            }
        };
        let old = &self.config.llm_request_settings;
        let next = &config.llm_request_settings;
        let changed = old.provider != next.provider
            || active_model(old) != active_model(next)
            || (next.provider == Provider::ChatGpt && old.chatgpt.account != next.chatgpt.account);
        self.config = config;
        let settings = &self.config.llm_request_settings;
        if let Some((kind, provider, authorization)) = key {
            let configured = self.key_configured(kind);
            self.start_operation(
                Operation::UpdateAuthorization {
                    provider,
                    authorization: if configured {
                        authorization
                    } else {
                        String::new()
                    },
                },
                "/config".into(),
            )?;
            self.pending_config_confirmation = Some(if configured {
                ConfigCompletion::SelectModel(kind)
            } else {
                ConfigCompletion::Message(format!("{} API key removed.\n", kind.title()))
            });
            return Ok(());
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
            self.pending_config_confirmation = Some(ConfigCompletion::Message(format!(
                "Config saved. WebSearch {status}.\n"
            )));
            return Ok(());
        }
        let confirmation = format!(
            "Config saved. {} activated · {}\n",
            provider_name(settings.provider),
            active_model(settings).unwrap_or_default()
        );
        if changed {
            self.logger = AppLogger::start_session()?;
            self.apply_configuration(confirmation, "/config")?;
        } else {
            self.append_text(&confirmation);
            self.finish_pending_command_log();
        }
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
        self.pending_config_confirmation = Some(ConfigCompletion::Message(confirmation));
        Ok(())
    }
}

fn model_catalog_source_label(source: &ModelCatalogSource) -> String {
    let ModelCatalogSource::Api(key, status) = source else {
        return "(ChatGPT plan)".into();
    };
    let name = key.map_or("OpenRouter", |p| ApiKeyKind::Provider(p).title());
    match status {
        CatalogStatus::Fresh => format!("({name})"),
        CatalogStatus::Cache => format!("({name}, cache)"),
        CatalogStatus::StaleCache => format!("({name}, stale cache)"),
        CatalogStatus::Unavailable => format!("({name}, catalog unavailable)"),
        CatalogStatus::Empty => format!("({name}, empty catalog)"),
        CatalogStatus::AccessDenied(code) => format!("({name}, catalog denied · HTTP {code})"),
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
