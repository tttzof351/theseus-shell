//! Configuration and model-selection interactions.
use super::{
    Application, Interaction,
    config_edit::{ConfigPatch, patch_config_jsonc_file},
    editor::{ApiKeyKind, EditorMode, UnifiedEditor},
    picker::{PickerItem, PickerOutcome, PickerState},
};
use crate::agent::{
    chatgpt::{self, Action},
    config::{
        KeyProvider, Provider, has_authorization, litellm_base_url, model_catalog,
        model_catalog::{CatalogRequest, CatalogStatus, ModelCatalogSource, ProviderConnection},
    },
    worker::Operation,
};
use crate::logging::AppLogger;
use std::io;
use uuid::Uuid;

pub(super) const CUSTOM_URL_PROMPT: &str = "Custom Chat Completions URL (include the full path): ";
pub(super) const LITELLM_URL_PROMPT: &str = "LiteLLM base URL (e.g. https://gateway.example/v1): ";
const LITELLM: ApiKeyKind = ApiKeyKind::Provider(KeyProvider::LiteLlm);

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
    EditLiteLlmUrl,
    EditCustomUrl,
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

pub(super) fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::OpenRouter => "OpenRouter",
        Provider::Custom => "Custom",
        Provider::ChatGpt => "ChatGPT",
        Provider::MiniMax => "MiniMax M Plan",
        Provider::Zai => "Z.ai",
        Provider::Fireworks => "Fireworks AI",
        Provider::LiteLlm => "LiteLLM",
    }
}

impl ApiKeyKind {
    fn title(self) -> &'static str {
        match self {
            Self::OpenRouter => "OpenRouter",
            Self::Custom => "Custom",
            Self::Provider(KeyProvider::Zai) => "Z.ai GLM Coding Plan",
            Self::Tavily => "Tavily",
            Self::Provider(provider) => provider_name(provider.provider()),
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
        let model = settings.active_model().unwrap_or("Not selected").to_owned();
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
            ApiKeyKind::Custom => settings
                .custom
                .as_ref()
                .is_some_and(|s| !s.base_url.is_empty()),
            ApiKeyKind::OpenRouter => settings
                .openrouter
                .as_ref()
                .is_some_and(|s| has_authorization(&s.header)),
            ApiKeyKind::Provider(provider) => settings
                .get(provider.provider())
                .is_some_and(|s| !s.api_key().is_empty()),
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
                            || Some(a.id) == settings.active().account)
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
                entry(KeyProvider::LiteLlm),
                entry(KeyProvider::MiniMax),
                (
                    ConfigAction::Manage(ApiKeyKind::Custom),
                    "Custom",
                    status(Provider::Custom, self.key_configured(ApiKeyKind::Custom)),
                ),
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

    fn manage_key(&mut self, kind: ApiKeyKind) {
        if kind == ApiKeyKind::Custom {
            if self.key_configured(kind) {
                self.menu(
                    "Custom · Chat Completions",
                    &[
                        (ConfigAction::Use(kind), "Use saved endpoint", ""),
                        (
                            ConfigAction::Edit(kind),
                            "Update Bearer token",
                            "Enter an empty token to remove it",
                        ),
                        (
                            ConfigAction::EditCustomUrl,
                            "Change endpoint",
                            "Resets headers and body for a new URL",
                        ),
                    ],
                );
            } else {
                self.interaction = Interaction::Editor(UnifiedEditor::custom_url());
            }
            return;
        }
        if !self.key_configured(kind) {
            self.edit_key(kind);
            return;
        }
        let mut options = Vec::new();
        if kind != ApiKeyKind::Tavily || self.config.web_search.api_key().is_none() {
            options.push((ConfigAction::Use(kind), "Use saved API key", ""));
        }
        options.push((ConfigAction::Edit(kind), "Update API key", ""));
        let title = if kind == LITELLM
            && let Some(gateway) = &self.config.llm_request_settings.litellm
        {
            options.push((
                ConfigAction::EditLiteLlmUrl,
                "Change base URL and API key",
                "Resets headers and body for a new URL",
            ));
            format!("LiteLLM · {}", gateway.base_url)
        } else {
            kind.title().to_owned()
        };
        options.push((ConfigAction::ConfirmRemoval(kind), "Remove API key", ""));
        self.menu(title, &options);
    }

    fn edit_key(&mut self, kind: ApiKeyKind) {
        if kind == LITELLM && !self.key_configured(kind) {
            self.interaction = Interaction::Editor(UnifiedEditor::litellm_url());
            return;
        }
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
                && settings.active().account == Some(account.id);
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
            ApiKeyKind::Custom => self.select_custom_model(None),
            ApiKeyKind::OpenRouter => self.load_catalog(CatalogRequest::OpenRouter)?,
            ApiKeyKind::Provider(provider) => {
                let Some(settings) = self.config.llm_request_settings.get(provider.provider())
                else {
                    self.edit_key(kind);
                    return Ok(());
                };
                let api_key = settings.api_key().to_owned();
                let request = if provider == KeyProvider::LiteLlm {
                    CatalogRequest::LiteLlm(ProviderConnection {
                        base_url: settings.base_url.clone(),
                        api_key,
                    })
                } else {
                    CatalogRequest::Key(provider, api_key)
                };
                self.load_catalog(request)?;
            }
            ApiKeyKind::Tavily => self.save_config_patch(ConfigPatch::WebSearchDisabled(false))?,
        }
        Ok(())
    }

    fn select_active_model(&mut self) -> io::Result<()> {
        let kind = match self.config.llm_request_settings.provider {
            Provider::ChatGpt => return self.chatgpt_accounts(true),
            Provider::OpenRouter => ApiKeyKind::OpenRouter,
            Provider::Custom => ApiKeyKind::Custom,
            Provider::MiniMax => ApiKeyKind::Provider(KeyProvider::MiniMax),
            Provider::Zai => ApiKeyKind::Provider(KeyProvider::Zai),
            Provider::Fireworks => ApiKeyKind::Provider(KeyProvider::Fireworks),
            Provider::LiteLlm => LITELLM,
        };
        if self.key_configured(kind) {
            self.use_saved_key(kind)
        } else {
            self.edit_key(kind);
            Ok(())
        }
    }

    fn load_catalog(&mut self, request: CatalogRequest) -> io::Result<()> {
        let dir = self.workspace.persist_dir();
        self.start_catalog(true, |reply| Operation::ModelCatalog {
            dir,
            request,
            reply,
        })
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
        self.start_operation(operation)?;
        self.pending_models = expect_models.then_some(models);
        // Only a command draft may survive the picker, never a credential field.
        if !matches!(&self.interaction, Interaction::Editor(editor) if editor.mode == EditorMode::Command)
        {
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
            EditCustomUrl => self.interaction = Interaction::Editor(UnifiedEditor::custom_url()),
            EditLiteLlmUrl => self.interaction = Interaction::Editor(UnifiedEditor::litellm_url()),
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

    pub(super) fn submit_custom_url(&mut self, text: &str) -> io::Result<()> {
        let url = text.trim();
        if url.is_empty() {
            self.cancel_config();
        } else if crate::agent::config::provider_url(url).is_none() {
            self.append_text(
                "Invalid Custom URL. Enter an HTTP(S) URL without credentials or a fragment.\n",
            );
            self.interaction = Interaction::Editor(UnifiedEditor::custom_url());
        } else {
            self.pending_provider_url = Some(url.into());
            self.interaction = Interaction::Editor(UnifiedEditor::api_key(ApiKeyKind::Custom));
        }
        Ok(())
    }

    fn select_custom_model(&mut self, connection: Option<ProviderConnection>) {
        // A Chat Completions URL does not imply a model catalog.
        let settings = &self.config.llm_request_settings;
        let saved = settings.custom.as_ref().filter(|s| {
            connection
                .as_ref()
                .is_none_or(|pending| pending.base_url == s.base_url)
        });
        let current = saved.and_then(|s| s.model());
        let marker = if settings.provider == Provider::Custom {
            " (current)"
        } else {
            " (saved)"
        };
        self.interaction = Interaction::Models(
            PickerState::manual_model("Select model (Custom)", current, marker),
            ModelCatalogSource::Custom(connection),
            saved
                .filter(|s| s.image_input)
                .and_then(|s| s.model())
                .map(str::to_owned)
                .into_iter()
                .collect(),
        );
    }

    pub(super) fn submit_litellm_url(&mut self, text: &str) -> io::Result<()> {
        if text.trim().is_empty() {
            self.cancel_config();
            return Ok(());
        }
        let Some(url) = litellm_base_url(text.trim()) else {
            self.append_text("Invalid LiteLLM base URL. Enter an HTTP(S) URL without credentials, query or fragment.\n");
            self.interaction = Interaction::Editor(UnifiedEditor::litellm_url());
            return Ok(());
        };
        self.pending_provider_url = Some(url);
        self.interaction = Interaction::Editor(UnifiedEditor::api_key(LITELLM));
        Ok(())
    }

    fn take_provider_url(&mut self, provider: Provider) -> Option<String> {
        self.pending_provider_url.take().or_else(|| {
            self.config
                .llm_request_settings
                .get(provider)
                .filter(|s| !s.base_url.is_empty())
                .map(|s| s.base_url.clone())
        })
    }

    pub(super) fn submit_api_key(&mut self, kind: ApiKeyKind, text: &str) -> io::Result<()> {
        let key = text.trim();
        let key = if kind == ApiKeyKind::Tavily {
            key
        } else {
            key.strip_prefix("Bearer ").unwrap_or(key).trim()
        };
        if kind == ApiKeyKind::Custom {
            if key == "Bearer" || !key.bytes().all(|b| b.is_ascii_graphic()) {
                self.append_text(
                    "Invalid Bearer token. Enter a token without spaces or press Enter for none.\n",
                );
                self.interaction = Interaction::Editor(UnifiedEditor::api_key(kind));
                return Ok(());
            }
            return self.save_key(kind, key);
        }
        if key.is_empty() || key == "Bearer" {
            self.cancel_config();
            return Ok(());
        }
        if kind == LITELLM {
            if !key.bytes().all(|b| b.is_ascii_graphic()) {
                self.append_text(
                    "Invalid LiteLLM API key. Paste the complete key without spaces.\n",
                );
                self.interaction = Interaction::Editor(UnifiedEditor::api_key(kind));
                return Ok(());
            }
            let Some(base_url) = self.take_provider_url(Provider::LiteLlm) else {
                self.manage_key(kind);
                return Ok(());
            };
            return self.load_catalog(CatalogRequest::LiteLlm(ProviderConnection {
                base_url,
                api_key: key.into(),
            }));
        }
        self.save_key(kind, key)
    }

    fn save_key(&mut self, kind: ApiKeyKind, key: &str) -> io::Result<()> {
        let patch = match kind {
            ApiKeyKind::Custom => {
                let Some(base_url) = self.take_provider_url(Provider::Custom) else {
                    self.manage_key(kind);
                    return Ok(());
                };
                self.select_custom_model(Some(ProviderConnection {
                    base_url,
                    api_key: key.into(),
                }));
                return Ok(());
            }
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
        if let ModelCatalogSource::Custom(connection) = catalog.source {
            return self.select_custom_model(connection);
        }
        let provider = catalog.source.provider();
        let saved = settings
            .get(provider)
            .filter(|saved| match &catalog.source {
                ModelCatalogSource::LiteLlm(connection, _) => saved.base_url == connection.base_url,
                ModelCatalogSource::ChatGpt(id) => saved.account == Some(*id),
                _ => true,
            });
        let current = saved.and_then(|_| settings.saved_model(provider));
        let marker = if settings.provider == provider {
            " (current)"
        } else {
            " (saved)"
        };
        let mut models = catalog.models;
        if let ModelCatalogSource::Api(Some(key), _) = catalog.source
            && saved.is_some_and(|s| key.fire_pass(s.api_key()))
        {
            title.push_str(" · Fire Pass · accounts/fireworks/routers/…");
        }
        // A custom deployment may be absent from the provider's catalog.
        // Keep it selectable without adding unlisted models to ChatGPT accounts.
        if provider != Provider::ChatGpt
            && let Some(id) = current
            && !models.iter().any(|m| m.id == id)
        {
            models.push(model_catalog::ModelOption {
                id: id.to_owned(),
                name: Some("Not in catalog".into()),
                context_length: None,
                supports_images: false,
            });
        }
        // The user's saved choice takes precedence over a catalog hint.
        let image_models = models
            .iter()
            .filter(|model| {
                if current == Some(model.id.as_str()) {
                    saved.is_some_and(|s| s.image_input)
                } else {
                    model.supports_images
                }
            })
            .map(|model| model.id.clone())
            .collect();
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
            image_models,
        );
    }

    pub(super) fn finish_model_picker(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(model) => {
                let Interaction::Models(_, source, image_models) = &self.interaction else {
                    return Ok(false);
                };
                if let ModelCatalogSource::Api(Some(provider), _) = source {
                    let key = self
                        .config
                        .llm_request_settings
                        .get(provider.provider())
                        .map_or("", |s| s.api_key());
                    if !provider.accepts_model(key, &model) {
                        self.append_text("Fire Pass requires an accounts/fireworks/routers/ ID.\n");
                        self.return_to_command_editor();
                        self.last_command_status = 1;
                        self.finish_pending_command_log();
                        return Ok(true);
                    }
                }
                let default = if image_models.contains(&model) {
                    "yes"
                } else {
                    "no"
                };
                let picker = PickerState::new(
                    format!("Does this model support images? · {model}"),
                    vec![
                        PickerItem {
                            id: "yes".into(),
                            label: "1. Yes".into(),
                            detail: "Enable image input".into(),
                        },
                        PickerItem {
                            id: "no".into(),
                            label: "2. No".into(),
                            detail: "Text only".into(),
                        },
                    ],
                    false,
                )
                .with_selected_id(Some(default));
                self.interaction = Interaction::ImageInput(picker, source.clone(), model);
            }
            PickerOutcome::Cancel => self.cancel_config(),
            PickerOutcome::Changed => (),
            PickerOutcome::Unchanged => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn finish_image_input(&mut self, outcome: PickerOutcome) -> io::Result<bool> {
        match outcome {
            PickerOutcome::Submit(answer) => {
                let Interaction::ImageInput(_, source, model) = &self.interaction else {
                    return Ok(false);
                };
                self.save_config_patch(ConfigPatch::Model {
                    source: source.clone(),
                    model: model.clone(),
                    image_input: answer == "yes",
                })?;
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
        let selecting_litellm = matches!(
            &patch,
            ConfigPatch::Model {
                source: ModelCatalogSource::LiteLlm(..),
                ..
            }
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
            || old.active_model() != next.active_model()
            || old.active().image_input != next.active().image_input
            || (next.provider == Provider::Custom && old.active() != next.active())
            || (next.provider == Provider::LiteLlm
                && old.active().base_url != next.active().base_url)
            || (next.provider == Provider::ChatGpt
                && old.active().account != next.active().account);
        let refresh_litellm_key =
            !changed && selecting_litellm && old.active().api_key() != next.active().api_key();
        if self.config.history_settings != config.history_settings {
            self.history
                .set_limits(config.history_settings, self.working_dir.as_deref());
        }
        self.config = config;
        let settings = &self.config.llm_request_settings;
        if let Some((kind, provider, authorization)) = key {
            let configured = self.key_configured(kind);
            self.start_operation(Operation::UpdateAuthorization {
                provider,
                authorization: if configured {
                    authorization
                } else {
                    String::new()
                },
            })?;
            self.pending_config_confirmation = Some(if configured {
                ConfigCompletion::SelectModel(kind)
            } else {
                ConfigCompletion::Message(format!("{} API key removed.\n", kind.title()))
            });
            return Ok(());
        }
        if web_only {
            self.start_operation(Operation::WebSearch(self.config.web_search.clone()))?;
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
            settings.active_model().unwrap_or_default()
        );
        if changed {
            self.logger =
                AppLogger::start_in(&self.workspace.logs_dir(), self.config.logging_settings)?;
            self.apply_configuration(confirmation)?;
        } else if refresh_litellm_key {
            self.start_operation(Operation::UpdateAuthorization {
                provider: Provider::LiteLlm,
                authorization: format!("Bearer {}", settings.active().api_key()),
            })?;
            self.pending_config_confirmation = Some(ConfigCompletion::Message(confirmation));
        } else {
            self.append_text(&confirmation);
            self.finish_pending_command_log();
        }
        Ok(())
    }

    pub(super) fn apply_configuration(&mut self, confirmation: String) -> io::Result<()> {
        self.start_operation(crate::agent::worker::Operation::Configure {
            config: Box::new(self.workspace.runtime(self.config.clone())),
            logger: self.logger.clone(),
        })?;
        self.pending_config_confirmation = Some(ConfigCompletion::Message(confirmation));
        Ok(())
    }
}

fn model_catalog_source_label(source: &ModelCatalogSource) -> String {
    let (name, status) = match source {
        ModelCatalogSource::Custom(_) => return "(Custom)".into(),
        ModelCatalogSource::ChatGpt(_) => return "(ChatGPT plan)".into(),
        ModelCatalogSource::LiteLlm(_, status) => ("LiteLLM", status),
        ModelCatalogSource::Api(key, status) => (
            key.map_or("OpenRouter", |p| ApiKeyKind::Provider(p).title()),
            status,
        ),
    };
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
