use std::{
    env, fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::common::cancellation::CancellationEvent;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use super::KeyProvider;
use aws_lc_rs::digest;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";
const CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ModelOption {
    pub id: String,
    pub name: Option<String>,
    pub context_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModelCatalogSource {
    ChatGpt(uuid::Uuid),
    Api(Option<KeyProvider>, CatalogStatus),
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
    supports_chat: Option<bool>,
    supports_tools: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedModels {
    fetched_at_unix: u64,
    models: Vec<ModelOption>,
}

// The public OpenRouter catalog never needs credentials. Private catalogs
// use the key being configured, which may differ from the active provider.
pub(crate) enum CatalogRequest {
    OpenRouter,
    Key(KeyProvider, String),
}

impl CatalogRequest {
    fn provider(&self) -> Option<KeyProvider> {
        match self {
            Self::OpenRouter => None,
            Self::Key(provider, _) => Some(*provider),
        }
    }

    fn cache_name(&self) -> String {
        match self {
            Self::OpenRouter => "openrouter_models.json".into(),
            Self::Key(provider, key) => {
                let hash = digest::digest(&digest::SHA256, key.as_bytes());
                format!(
                    "{}_models_{}.json",
                    provider.section(),
                    URL_SAFE_NO_PAD.encode(hash)
                )
            }
        }
    }

    pub(crate) fn load(&self, cancellation: &CancellationEvent) -> io::Result<ModelCatalog> {
        let url = self
            .provider()
            .map_or(OPENROUTER_MODELS_URL, KeyProvider::models_url);
        let path = env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".theseus/persist")
                .join(self.cache_name())
        });
        self.load_at(path.as_deref(), url, cancellation)
    }

    fn load_at(
        &self,
        path: Option<&Path>,
        url: &str,
        cancellation: &CancellationEvent,
    ) -> io::Result<ModelCatalog> {
        use CatalogStatus::*;
        if cancellation.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let catalog = |models, status| ModelCatalog {
            models,
            source: ModelCatalogSource::Api(self.provider(), status),
        };
        let cache = path
            .and_then(|p| read_cache(p).ok())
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
                if let Some(path) = path {
                    let _ = write_cache(path, &models);
                }
                Ok(catalog(models, Fresh))
            }
            Err(AccessDenied(code)) => {
                // Some Fire Pass keys only authorize inference. Allow a manual
                // router ID, but never offer a cached model after a denial.
                if matches!(self, Self::Key(p, key) if p.fire_pass(key)) {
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
        let mut request = client.get(url);
        if let Self::Key(_, key) = self {
            request = request.bearer_auth(key);
        }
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
            .map(|entry| entry.model)
            .filter(|model| !model.id.trim().is_empty() && !model.id.chars().any(char::is_control))
            .filter(|model| match self {
                Self::OpenRouter => true,
                Self::Key(provider, key) => provider.accepts_model(key, &model.id),
            })
            .collect::<Vec<_>>();
        models.sort_by(|left, right| left.id.cmp(&right.id));
        models.dedup_by(|left, right| left.id == right.id);
        Ok(models)
    }
}

fn read_cache(path: &Path) -> io::Result<CachedModels> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn write_cache(path: &Path, models: &[ModelOption]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let cache = CachedModels {
        fetched_at_unix: current_unix_timestamp(),
        models: models.to_vec(),
    };
    let text =
        serde_json::to_string_pretty(&cache).map_err(|err| io::Error::other(err.to_string()))?;

    fs::write(path, text)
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
                    CatalogRequest::Key(_, key) => {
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
            {"id":"a"},{"id":"z"},{"id":" "}
        ]}"#,
        )
        .unwrap();
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].id, "a");
        assert_eq!(catalog.models[1].context_length, Some(64000));
        assert_eq!(read_cache(&path).unwrap().models, catalog.models);
        assert!(!fs::read_to_string(&path).unwrap().contains("fw_example"));
        assert!(!request.cache_name().contains("fw_example"));
        for other in [
            CatalogRequest::Key(KeyProvider::Zai, "fw_example".into()),
            CatalogRequest::Key(KeyProvider::Fireworks, "other".into()),
        ] {
            assert_ne!(request.cache_name(), other.cache_name());
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn stale_cache_does_not_mask_auth_errors_and_no_static_fallback_is_used() {
        let path = env::temp_dir().join(format!("theseus-{}", uuid::Uuid::new_v4()));
        fs::write(&path, r#"{"fetched_at_unix":0,"models":[{"id":"stale"}]}"#).unwrap();
        let request = CatalogRequest::Key(KeyProvider::Zai, "example".into());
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
        fs::remove_file(path).unwrap();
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
        let path = env::temp_dir().join(format!(
            "theseus-openrouter-models-cache-fresh-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        let cache = CachedModels {
            fetched_at_unix: current_unix_timestamp(),
            models: vec![ModelOption {
                id: "cached/model".to_string(),
                name: Some("Cached Model".to_string()),
                context_length: Some(128_000),
            }],
        };
        fs::write(&path, serde_json::to_string(&cache).unwrap()).unwrap();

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

        let _ = fs::remove_file(path);
    }
}
