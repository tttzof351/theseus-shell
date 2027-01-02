use std::{
    io,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::common::cancellation::CancellationEvent;
use reqwest::Client;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::env;

use super::{KeyProvider, Provider};
mod cache;

pub(crate) fn migrate_caches(dir: &Path) -> io::Result<()> {
    cache::open(dir).map(drop)
}

const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelOption {
    pub id: String,
    pub name: Option<String>,
    pub context_length: Option<u64>,
    #[serde(default)]
    pub supports_images: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModelCatalogSource {
    ChatGpt(uuid::Uuid),
    Custom(Option<ProviderConnection>),
    LiteLlm(ProviderConnection, CatalogStatus),
    Api(Option<KeyProvider>, CatalogStatus),
}

impl ModelCatalogSource {
    pub(crate) fn provider(&self) -> Provider {
        match self {
            Self::Custom(_) => Provider::Custom,
            Self::LiteLlm(..) => Provider::LiteLlm,
            Self::Api(Some(key), _) => key.provider(),
            Self::ChatGpt(_) => Provider::ChatGpt,
            Self::Api(None, _) => Provider::OpenRouter,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogStatus {
    Fresh,
    Cache,
    StaleCache,
    Unavailable,
    Empty,
    AccessDenied(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelCatalog {
    pub models: Vec<ModelOption>,
    pub source: ModelCatalogSource,
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ApiModel>,
}

#[derive(Deserialize)]
struct ApiModel {
    #[serde(flatten)]
    model: ModelOption,
    #[serde(default)]
    architecture: serde_json::Value,
    #[serde(default)]
    input_modalities: serde_json::Value,
    #[serde(default)]
    supports_vision: serde_json::Value,
    supports_chat: Option<bool>,
    supports_tools: Option<bool>,
}

pub(crate) fn has_image_modality(modalities: &serde_json::Value) -> bool {
    modalities
        .as_array()
        .is_some_and(|items| items.iter().any(|m| m == "image"))
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedModels {
    fetched_at_unix: u64,
    models: Vec<ModelOption>,
}

// Keep the pending URL and credential together through discovery and model
// selection. Only the final selection commits the connection to the config.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProviderConnection {
    pub base_url: String,
    pub api_key: String,
}

impl std::fmt::Debug for ProviderConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConnection").finish_non_exhaustive()
    }
}

// The public OpenRouter catalog never needs credentials. Private catalogs
// use the key being configured, which may differ from the active provider.
pub(crate) enum CatalogRequest {
    OpenRouter,
    Key(KeyProvider, String),
    LiteLlm(ProviderConnection),
}

impl CatalogRequest {
    pub(crate) fn load(
        &self,
        dir: &Path,
        cancellation: &CancellationEvent,
    ) -> io::Result<ModelCatalog> {
        let url = match self {
            Self::OpenRouter => OPENROUTER_MODELS_URL.to_owned(),
            Self::Key(provider, _) => provider.models_url().to_owned(),
            Self::LiteLlm(connection) => format!("{}/models", connection.base_url),
        };
        self.load_at(Some(dir), &url, cancellation)
    }

    fn load_at(
        &self,
        dir: Option<&Path>,
        url: &str,
        cancellation: &CancellationEvent,
    ) -> io::Result<ModelCatalog> {
        use CatalogStatus::*;
        if cancellation.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let catalog = |models, status| ModelCatalog {
            models,
            source: match self {
                Self::OpenRouter => ModelCatalogSource::Api(None, status),
                Self::Key(provider, _) => ModelCatalogSource::Api(Some(*provider), status),
                Self::LiteLlm(connection) => {
                    ModelCatalogSource::LiteLlm(connection.clone(), status)
                }
            },
        };
        let db = dir.and_then(|dir| cache::open(dir).ok());
        let key = self.cache_key();
        let cache = db
            .as_ref()
            .and_then(|db| key.read(db))
            .filter(|cache| !cache.models.is_empty());
        let stale = match cache {
            Some(cache) if cache_is_fresh(cache.fetched_at_unix) => {
                return Ok(catalog(cache.models, Cache));
            }
            other => other,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(io::Error::from(io::ErrorKind::Interrupted)),
                result = self.fetch(url) => Ok(result),
            }
        })?;
        if cancellation.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match result {
            Ok(models) if models.is_empty() => Ok(catalog(Vec::new(), Empty)),
            Ok(models) => {
                if let Some(db) = db {
                    let _ = key.write(&db, current_unix_timestamp(), &models);
                }
                Ok(catalog(models, Fresh))
            }
            Err(AccessDenied(code)) => {
                // Inference-only keys can still use a manual ID. Never offer
                // stale catalog entries after an access denial.
                if matches!(self, Self::Key(p, key) if p.fire_pass(key))
                    || (matches!(self, Self::LiteLlm(_) | Self::Key(KeyProvider::MiniMax, _))
                        && code == 403)
                {
                    return Ok(catalog(Vec::new(), AccessDenied(code)));
                }
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "Model catalog access denied (HTTP {code}). Check your API key in /config."
                    ),
                ))
            }
            Err(_) => match stale {
                Some(cache) => Ok(catalog(cache.models, StaleCache)),
                None => Ok(catalog(Vec::new(), Unavailable)),
            },
        }
    }

    async fn fetch(&self, url: &str) -> Result<Vec<ModelOption>, CatalogStatus> {
        use CatalogStatus::Unavailable;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| Unavailable)?;
        let request = client.get(url);
        let request = match self {
            Self::OpenRouter => request,
            Self::Key(_, key) => request.bearer_auth(key),
            Self::LiteLlm(connection) => request.bearer_auth(&connection.api_key),
        };
        let response = request.send().await.map_err(|_| Unavailable)?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            return Err(CatalogStatus::AccessDenied(status.as_u16()));
        }
        if !status.is_success() {
            return Err(Unavailable);
        }
        let body = response
            .json::<ModelsResponse>()
            .await
            .map_err(|_| Unavailable)?;
        let mut models = body
            .data
            .into_iter()
            .filter(|entry| {
                entry.supports_chat != Some(false) && entry.supports_tools != Some(false)
            })
            .map(|entry| {
                let mut model = entry.model;
                model.supports_images |= entry.supports_vision == true
                    || has_image_modality(&entry.input_modalities)
                    || has_image_modality(&entry.architecture["input_modalities"]);
                model
            })
            .filter(|model| !model.id.trim().is_empty() && !model.id.chars().any(char::is_control))
            .filter(|model| match self {
                Self::OpenRouter | Self::LiteLlm(_) => true,
                // MiniMax lists this pay-as-you-go model alongside subscription models.
                Self::Key(KeyProvider::MiniMax, _) => model.id != "MiniMax-M4-Highspeed",
                Self::Key(provider, key) => provider.accepts_model(key, &model.id),
            })
            .collect::<Vec<_>>();
        models.sort_by(|left, right| left.id.cmp(&right.id));
        models.dedup_by(|left, right| left.id == right.id);
        Ok(models)
    }
}

fn cache_is_fresh(fetched_at_unix: u64) -> bool {
    current_unix_timestamp().saturating_sub(fetched_at_unix) <= CACHE_TTL.as_secs()
}

fn current_unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
    };

    fn accept_catalog_request(listener: &TcpListener) -> (TcpStream, String) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "catalog request never arrived"
                    );
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("{error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        let mut bytes = [0; 1024];
        while !request.windows(4).any(|s| s == b"\r\n\r\n") {
            let count = stream.read(&mut bytes).unwrap();
            assert!(count > 0);
            request.extend_from_slice(&bytes[..count]);
        }
        (stream, String::from_utf8(request).unwrap())
    }

    fn serve(
        request: &CatalogRequest,
        path: Option<&Path>,
        status: u16,
        body: &str,
    ) -> io::Result<ModelCatalog> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/models", listener.local_addr()?);
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let (mut stream, headers) = accept_catalog_request(&listener);
                let headers = headers.to_lowercase();
                assert!(headers.starts_with("get /models "));
                match request {
                    CatalogRequest::Key(_, key)
                    | CatalogRequest::LiteLlm(ProviderConnection { api_key: key, .. }) => {
                        assert!(headers.contains(&format!("authorization: bearer {key}\r\n")));
                    }
                    CatalogRequest::OpenRouter => assert!(!headers.contains("authorization:")),
                }
                write!(stream, "HTTP/1.1 {status} Fixture\r\nLocation: /other\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let result = request.load_at(path, &url, &CancellationEvent::new());
            server.join().unwrap();
            result
        })
    }

    #[test]
    fn live_catalog_uses_the_selected_key_and_filters_only_explicitly_incompatible_models() {
        let request = CatalogRequest::Key(KeyProvider::Fireworks, "fw_example".into());
        let path = env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
        let catalog = serve(
            &request,
            Some(&path),
            200,
            r#"{"object":"list","data":[
            {"id":"z","supports_chat":true,"supports_tools":true,"context_length":64000},
            {"id":"embeddings","supports_tools":false},
            {"id":"completion","supports_chat":false},
            {"id":"a","architecture":{"input_modalities":["text","image"]}},{"id":"z"},{"id":" "}
        ]}"#,
        )
        .unwrap();
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].id, "a");
        assert!(catalog.models[0].supports_images);
        assert!(!catalog.models[1].supports_images);
        assert_eq!(catalog.models[1].context_length, Some(64000));
        let db = cache::open(&path).unwrap();
        assert_eq!(
            request.cache_key().read(&db).unwrap().models,
            catalog.models
        );
        let bytes = fs::read(path.join("persist.sqlite3")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("fw_example"));
        for other in [
            CatalogRequest::Key(KeyProvider::Zai, "fw_example".into()),
            CatalogRequest::Key(KeyProvider::Fireworks, "other".into()),
        ] {
            assert_ne!(request.cache_key(), other.cache_key());
            assert!(other.cache_key().read(&db).is_none());
        }
        drop(db);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn stale_cache_does_not_mask_auth_errors_and_no_static_fallback_is_used() {
        let path = env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
        let request = CatalogRequest::Key(KeyProvider::Zai, "example".into());
        request
            .cache_key()
            .write(
                &cache::open(&path).unwrap(),
                0,
                &[ModelOption {
                    id: "stale".into(),
                    name: None,
                    context_length: None,
                    supports_images: false,
                }],
            )
            .unwrap();
        let catalog = serve(&request, Some(&path), 503, "offline").unwrap();
        assert_eq!(catalog.models[0].id, "stale");
        assert_eq!(
            catalog.source,
            ModelCatalogSource::Api(Some(KeyProvider::Zai), CatalogStatus::StaleCache)
        );
        for code in [401, 403] {
            let error = serve(&request, Some(&path), code, "example").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(!error.to_string().contains("example"));
        }
        fs::remove_dir_all(path).unwrap();
        for (status, body) in [
            (200, r#"{"data":[]}"#),
            (200, "invalid"),
            (307, ""),
            (500, ""),
        ] {
            assert!(
                serve(&CatalogRequest::OpenRouter, None, status, body)
                    .unwrap()
                    .models
                    .is_empty()
            );
        }
    }

    #[test]
    fn litellm_distinguishes_invalid_keys_from_restricted_catalogs() {
        let connection = ProviderConnection {
            base_url: "https://proxy.test/v1".into(),
            api_key: "sk-fixture".into(),
        };
        let request = CatalogRequest::LiteLlm(connection.clone());
        let error = serve(&request, None, 401, "invalid sk-fixture").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!error.to_string().contains("sk-fixture"));
        let restricted = serve(&request, None, 403, "").unwrap();
        assert!(restricted.models.is_empty());
        assert!(!format!("{:?}", restricted.source).contains("sk-fixture"));
        assert_eq!(
            restricted.source,
            ModelCatalogSource::LiteLlm(connection, CatalogStatus::AccessDenied(403))
        );
    }

    #[test]
    fn minimax_catalog_uses_plan_key_and_allows_manual_ids_on_restricted_access() {
        let request = CatalogRequest::Key(KeyProvider::MiniMax, "sk-cp-fixture".into());
        let result = serve(
            &request,
            None,
            200,
            r#"{"object":"list","data":[
            {"id":"MiniMax-M4","object":"model","owned_by":"minimax"},
            {"id":"MiniMax-M4-Highspeed","object":"model","owned_by":"minimax"},
            {"id":"MiniMax-M3.1-Flash","object":"model","owned_by":"minimax"}
        ]}"#,
        )
        .unwrap();
        assert_eq!(
            result
                .models
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["MiniMax-M3.1-Flash", "MiniMax-M4"]
        );
        let denied = serve(&request, None, 403, "").unwrap();
        assert_eq!(
            denied.source,
            ModelCatalogSource::Api(Some(KeyProvider::MiniMax), CatalogStatus::AccessDenied(403))
        );
        let error = serve(&request, None, 401, "sk-cp-fixture").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!error.to_string().contains("sk-cp-fixture"));
    }

    #[test]
    fn fire_pass_offers_only_discovered_routers_or_manual_entry() {
        let request = CatalogRequest::Key(KeyProvider::Fireworks, "fpk_fixture".into());
        let body = r#"{"data":[
            {"id":"accounts/fireworks/models/plain"},
            {"id":"accounts/fireworks/routers/new"}
        ]}"#;
        let catalog = serve(&request, None, 200, body).unwrap();
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].id, "accounts/fireworks/routers/new");
        let denied = serve(&request, None, 403, "").unwrap();
        assert!(denied.models.is_empty());
        assert_eq!(
            denied.source,
            ModelCatalogSource::Api(
                Some(KeyProvider::Fireworks),
                CatalogStatus::AccessDenied(403)
            )
        );
    }

    #[test]
    fn model_fetch_cancel_drops_a_stalled_response_instead_of_using_fallback() {
        use std::sync::mpsc;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        let (ready_tx, ready) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = accept_catalog_request(&listener);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 10000\r\n\r\n{\"data\":[").unwrap();
            ready_tx.send(()).unwrap();
            match stream.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                result => panic!("cancel left the catalog response alive: {result:?}"),
            }
        });
        let cancellation = CancellationEvent::new();
        let worker_cancel = cancellation.clone();
        let worker =
            thread::spawn(move || CatalogRequest::OpenRouter.load_at(None, &url, &worker_cancel));
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        cancellation.cancel();
        assert_eq!(
            worker.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        server.join().unwrap();
    }

    #[test]
    fn uses_fresh_cache_without_network() {
        let path = env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        let legacy = path.join("openrouter_models.json");
        let cache = CachedModels {
            fetched_at_unix: current_unix_timestamp(),
            models: vec![ModelOption {
                id: "cached/model".to_string(),
                name: Some("Cached Model".to_string()),
                context_length: Some(128_000),
                supports_images: true,
            }],
        };
        fs::write(&legacy, serde_json::to_string(&cache).unwrap()).unwrap();

        let catalog = CatalogRequest::OpenRouter
            .load_at(
                Some(&path),
                OPENROUTER_MODELS_URL,
                &CancellationEvent::new(),
            )
            .unwrap();

        assert_eq!(
            catalog.source,
            ModelCatalogSource::Api(None, CatalogStatus::Cache)
        );
        assert_eq!(catalog.models[0].id, "cached/model");

        assert!(!legacy.exists());
        fs::remove_dir_all(path).unwrap();
    }
}
