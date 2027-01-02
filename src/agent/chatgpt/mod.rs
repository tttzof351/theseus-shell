//! OpenAI Sign in with ChatGPT for local, open-source clients.
//! https://developers.openai.com/siwc/token-sharing-open-source
mod login;
mod store;
mod tokens;

use super::config::default_config_path;
use super::config::model_catalog::{ModelCatalog, ModelCatalogSource, ModelOption};
use crate::common::{
    cancellation::CancellationEvent,
    events::{BlockKind, EventSink},
};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use store::{Locked, Store};
use uuid::Uuid;

const RESOURCE: &str = "https://api.openai.com/v1";
const ISSUER: &str = "https://auth.openai.com";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub(crate) const USAGE: &str = "https://chatgpt.com/settings/usage";

fn sign_in_required() -> io::Error {
    io::Error::other("Sign in with ChatGPT via /config")
}

fn client(timeout: Duration) -> io::Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout)
        .build()
        .map_err(io::Error::other)
}

#[derive(Clone, Debug)]
pub(super) struct Session {
    account: Option<Uuid>,
    path: Option<PathBuf>,
    #[cfg(test)]
    fixture: Option<String>,
}

impl Session {
    pub fn new(account: Option<Uuid>, path: Option<PathBuf>) -> Self {
        Self {
            account,
            path,
            #[cfg(test)]
            fixture: None,
        }
    }

    fn config_path(&self) -> io::Result<PathBuf> {
        self.path.clone().map_or_else(default_config_path, Ok)
    }

    fn endpoint(&self, base: &str, path: &str) -> String {
        #[cfg(test)]
        if let Some(url) = &self.fixture {
            return format!("{url}{path}");
        }
        format!("{base}{path}")
    }

    pub async fn request(
        &self,
        timeout: Duration,
        inference: Option<&str>,
    ) -> io::Result<RequestBuilder> {
        // Also enforce the OAuth destination for programmatically built configs.
        if let Some(url) = inference
            && url != super::config::models::CHATGPT_RESPONSES_URL
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid ChatGPT Responses URL",
            ));
        }
        let client = client(timeout)?;
        let token = self.access_token(&client).await?;
        let request = match inference {
            Some(url) => {
                #[cfg(test)]
                let url = self
                    .fixture
                    .as_ref()
                    .map(|base| format!("{base}/responses"))
                    .unwrap_or_else(|| url.to_owned());
                client.post(url)
            }
            None => client
                .get(self.endpoint(RESOURCE, "/models"))
                .timeout(Duration::from_secs(20)),
        };
        Ok(request.bearer_auth(token))
    }
}

pub(crate) struct AccountLabel {
    pub id: Uuid,
    pub label: String,
    pub signed_in: bool,
}

pub(crate) fn accounts(path: &Path) -> io::Result<Vec<AccountLabel>> {
    Ok(Store::read(path)?
        .accounts
        .into_iter()
        .map(|a| {
            let label = format!(
                "{} ({:.8})",
                a.email.as_deref().unwrap_or("ChatGPT"),
                a.id.to_string()
            );
            AccountLabel {
                id: a.id,
                label,
                signed_in: a.credentials.is_some(),
            }
        })
        .collect())
}

// The login link and callback bypass agent events, history and persistent output.
pub(crate) enum LoginUpdate {
    Link(String),
    Retry,
    Exchanging,
}

pub(crate) struct RemoteLogin {
    pub updates: std::sync::mpsc::Sender<LoginUpdate>,
    pub redirects: tokio::sync::mpsc::Receiver<String>,
}

pub(crate) enum Action {
    Login(Option<Uuid>, Option<RemoteLogin>),
    Models(Uuid),
    Logout(Uuid),
}

pub(super) fn run(
    path: &Path,
    action: Action,
    output: &EventSink,
    cancel: &CancellationEvent,
) -> io::Result<Option<ModelCatalog>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                result = configure(path, action, output) => result,
            }
        })
}

async fn configure(
    path: &Path,
    action: Action,
    output: &EventSink,
) -> io::Result<Option<ModelCatalog>> {
    let id = match action {
        Action::Login(existing, remote) => login::authorize(path, existing, remote, output).await?,
        Action::Models(id) => id,
        Action::Logout(id) => {
            tokens::logout(path, id, output).await?;
            return Ok(None);
        }
    };
    output.activity("Loading models", "ChatGPT plan")?;
    let response = Session::new(Some(id), Some(path.to_owned()))
        .request(Duration::from_secs(15), None)
        .await?
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    let body = json_body(response).await?;
    if !status.is_success() {
        return Err(io::Error::other(api_error(status, &body)));
    }
    catalog(id, &body).map(Some)
}

async fn json_body(mut response: Response) -> io::Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other("ChatGPT response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::other(format!("Invalid ChatGPT response ({})", response.status())))
}

fn catalog(id: Uuid, body: &Value) -> io::Result<ModelCatalog> {
    let models: Vec<_> = body["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["visibility"] == "list")
        .filter_map(|m| {
            Some(ModelOption {
                id: m["slug"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())?
                    .to_owned(),
                name: m["display_name"].as_str().map(str::to_owned),
                context_length: m["context_window"].as_u64(),
                supports_images: super::config::model_catalog::has_image_modality(
                    &m["input_modalities"],
                ),
            })
        })
        .collect();
    if models.is_empty() {
        return Err(io::Error::other(
            "No models available for this ChatGPT account",
        ));
    }
    Ok(ModelCatalog {
        models,
        source: ModelCatalogSource::ChatGpt(id),
    })
}

pub(super) fn api_error(status: StatusCode, body: &Value) -> String {
    let error = &body["error"];
    let code = error["code"].as_str().unwrap_or("request failed");
    let message = if status == StatusCode::TOO_MANY_REQUESTS
        || code == "subscription_sharing_usage_limit_exceeded"
    {
        format!("Check plan and app limits at {USAGE}")
    } else if status == StatusCode::UNAUTHORIZED {
        "Check plan permission or sign in again via /config".into()
    } else {
        error["message"]
            .as_str()
            .or_else(|| body["detail"].as_str())
            .unwrap_or("Check your account and model in /config")
            .to_owned()
    };
    format!("ChatGPT HTTP {status} ({code}): {message}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{Agent, AgentConfig, config::Provider, test_http::receive};
    use serde_json::json;
    use std::{fs, io::Write, net::TcpListener, os::unix::fs::PermissionsExt, thread};

    fn fixture(url: String, expires_at: u64) -> (Agent, PathBuf) {
        let path = std::env::temp_dir()
            .join(format!("theseus-chatgpt-{}", Uuid::new_v4()))
            .join("config.jsonc");
        let mut config = AgentConfig::default_empty();
        crate::agent::test_http::install_skill(&mut config, path.parent().unwrap());
        let id = Uuid::new_v4();
        let settings = &mut config.llm_request_settings;
        settings.provider = Provider::ChatGpt;
        let chatgpt = settings.chatgpt.as_mut().unwrap();
        chatgpt.account = Some(id);
        chatgpt.body.insert("model".into(), "fixture".into());
        let openrouter = settings.openrouter.as_mut().unwrap();
        openrouter.body.insert("stream".into(), json!(false));
        openrouter
            .header
            .insert("Authorization".into(), "Bearer router-secret".into());
        settings.custom.as_mut().unwrap().base_url = "http://127.0.0.1:1/never".into();
        config.save_at(&path).unwrap();
        let mut root: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        root["chatgpt_auth"] = json!({"host":Uuid::new_v4(),"accounts":[{
            "id":id,"subject":"fixture-user","client_id":"issued",
            "credentials":{"access_token":"fixture-access","refresh_token":"fixture-refresh","id_token":"fixture-id",
                "expires_at":expires_at,"earliest_refresh_at":0,"scope":"chatgpt.tokens.use.direct"}
        }]});
        fs::write(&path, format!("// keep this\n{root}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let init = AgentConfig::load_existing(&path).unwrap();
        let mut agent = Agent::new_with_config_path(init.config, Some(init.path));
        agent.chatgpt.as_mut().unwrap().fixture = Some(url);
        (agent, path)
    }

    #[tokio::test]
    async fn chatgpt_refresh_rotates_once_preserves_config_and_releases_lock() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let (agent, path) = fixture(format!("http://{}", server.local_addr().unwrap()), 0);
        let worker = thread::spawn(move || {
            let (mut stream, headers, body) = receive(&server);
            assert!(headers.starts_with("post /api/accounts/oauth/token "));
            assert!(body.contains("client_id=issued"));
            assert!(body.contains("refresh_token=fixture-refresh"));
            assert!(!body.contains("scope="));
            write!(stream,"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",json!({
                "token_type":"Bearer","expires_in":3600,"access_token":"rotated-access","refresh_token":"rotated-refresh"
            })).unwrap();
        });
        let session = agent.chatgpt.unwrap();
        let client = client(Duration::from_secs(1)).unwrap();
        let (first, second) =
            tokio::join!(session.access_token(&client), session.access_token(&client));
        assert_eq!(first.unwrap(), "rotated-access");
        assert_eq!(second.unwrap(), "rotated-access");
        worker.join().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for field in [
            "// keep this",
            "rotated-refresh",
            "router-secret",
            "fixture-id",
        ] {
            assert!(text.contains(field));
        }
        assert!(!text.contains("fixture-refresh"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let snapshot = AgentConfig::load_or_create_at(&path).unwrap().config;
        snapshot.save_at(&path).unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("rotated-refresh")
        );
        let guard = Locked::open(&path).await.unwrap();
        assert!(Store::read(&path).is_ok());
        drop(guard);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn chatgpt_refresh_keeps_temporary_failures_and_clears_revoked_tokens() {
        for (status, code, keep) in [(503, "server_error", true), (400, "invalid_grant", false)] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let (agent, path) = fixture(format!("http://{}", server.local_addr().unwrap()), 0);
            let worker = thread::spawn(move || {
                let (mut stream, _, _) = receive(&server);
                let body = json!({"error":code,"error_description":"private-details"});
                write!(
                    stream,
                    "HTTP/1.1 {status} Error\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            });
            let session = agent.chatgpt.unwrap();
            let client = client(Duration::from_secs(1)).unwrap();
            let err = session.access_token(&client).await.unwrap_err();
            assert!(!err.to_string().contains("private-details"));
            worker.join().unwrap();
            let record = Store::read(&path).unwrap().accounts.pop().unwrap();
            assert_eq!(record.credentials.is_some(), keep);
            assert_eq!(record.client_id, "issued");
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[tokio::test]
    async fn oauth_inference_does_not_follow_redirects() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = other.local_addr().unwrap();
        let (agent, path) = fixture(format!("http://{}", server.local_addr().unwrap()), u64::MAX);
        let worker = thread::spawn(move || {
            let (mut stream, headers, _) = receive(&server);
            assert!(headers.contains("authorization: bearer fixture-access"));
            write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/responses\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let response = agent
            .chatgpt
            .unwrap()
            .request(Duration::from_secs(1), Some(&agent.base_url))
            .await
            .unwrap()
            .timeout(Duration::from_secs(3))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        worker.join().unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        other.set_nonblocking(true).unwrap();
        assert_eq!(
            other.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn programmatic_endpoint_override_is_rejected_before_token_lookup() {
        let session = Session::new(None, None);
        let error = session
            .request(
                Duration::from_secs(1),
                Some("https://other.test/v1/responses"),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn chatgpt_without_permission_never_falls_back_to_openrouter() {
        let (agent, path) = fixture("http://127.0.0.1:1".into(), u64::MAX);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("chatgpt.tokens.use.direct", "openid")).unwrap();
        let session = agent.chatgpt.as_ref().unwrap();
        assert!(
            session
                .request(Duration::from_secs(1), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("Enable ChatGPT")
        );
        assert!(!agent.header.contains_key("Authorization"));
        assert!(agent.status_text().contains("ChatGPT plan"));
        assert!(!agent.status_text().contains("router-secret"));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn chatgpt_accepts_sse_without_content_type_but_rejects_explicit_html() {
        for header in ["", "Content-Type: text/html\r\n"] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let (mut agent, path) =
                fixture(format!("http://{}", server.local_addr().unwrap()), u64::MAX);
            let worker = thread::spawn(move || {
                let (mut stream, _, _) = receive(&server);
                let delta = json!({"type":"response.output_text.delta","delta":"OK"});
                let done = json!({"type":"response.completed","response":{"status":"completed"}});
                // A client rejecting HTML can close as soon as it sees the
                // headers. Don't stream formatting fragments after that point.
                let response = format!(
                    "HTTP/1.1 200 OK\r\n{header}Connection: close\r\n\r\n\
                    event: response.output_text.delta\ndata: {delta}\n\n\
                    event: response.completed\ndata: {done}\n\n"
                );
                stream.write_all(response.as_bytes()).unwrap();
            });
            let answer = agent.run("test");
            worker.join().unwrap();
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
            if header.is_empty() {
                assert_eq!(answer.unwrap(), "OK\n");
            } else {
                assert!(answer.unwrap_err().to_string().contains("Content-Type"));
            }
        }
    }

    #[test]
    fn chatgpt_interrupt_closes_previous_socket_and_discards_responses_items() {
        use crate::{
            agent::AgentRunContext,
            common::{
                cancellation::CancellationEvent,
                events::{EventSink, OutputEvent},
            },
        };
        use std::{io::Read, time::Duration};

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let (mut agent, path) =
            fixture(format!("http://{}", server.local_addr().unwrap()), u64::MAX);
        let cancellation = CancellationEvent::new();
        let (sink, events) = EventSink::channel(cancellation.clone());
        let id = sink.operation();
        let context = AgentRunContext {
            output: Some(sink),
            cancellation,
            ..Default::default()
        };
        let inbox = context.inbox.clone();
        inbox.open(id);
        let worker = thread::spawn(move || agent.run_with_context("start", context));
        let headers =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        let (mut first, _, _) = receive(&server);
        write!(first, "{headers}").unwrap();
        for event in [
            json!({"type":"response.output_item.done","item":{"type":"reasoning","encrypted_content":"PRIVATE"}}),
            json!({"type":"response.output_item.done","item":{"type":"function_call","call_id":"discard","name":"bash","arguments":"{}"}}),
            json!({"type":"response.output_text.delta","delta":"Привет"}),
        ] {
            write!(first, "data: {event}\n\n").unwrap();
        }
        while !matches!(events.recv_timeout(Duration::from_secs(5)).unwrap().event,
            OutputEvent::TextAppended { ref text, .. } if text == "Привет")
        {}
        // Accept the next request independently, without draining the first.
        // The probe must see a live socket before the interruption.
        first.set_nonblocking(true).unwrap();
        assert_eq!(
            first.read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(inbox.submit(id, "next"));
        let (tx, rx) = std::sync::mpsc::channel();
        let accept = thread::spawn(move || tx.send(receive(&server)).unwrap());
        let (mut second, _, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        accept.join().unwrap();
        assert_eq!(first.read(&mut [0]).unwrap(), 0);
        let request: Value = serde_json::from_str(&body).unwrap();
        let input = request["input"].as_array().unwrap();
        assert!(input.ends_with(&[
            json!({"role":"assistant","content":"Привет"}),
            json!({"role":"user","content":"next"}),
        ]));
        assert!(!body.contains("PRIVATE") && !body.contains("discard"));
        let event = json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}
        ]}});
        write!(second, "{headers}data: {event}\n\n").unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), "ok\n");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn chatgpt_real_http_runs_tool_then_streams_answer_and_compacts() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let (mut agent, path) =
            fixture(format!("http://{}", server.local_addr().unwrap()), u64::MAX);
        agent
            .header
            .insert("X-Project".into(), "fixture-project".into());
        agent
            .body
            .insert("reasoning".into(), json!({"effort":"low"}));
        agent.body.insert("tools".into(), json!(["stale"]));
        agent.body.insert("input".into(), json!(["stale"]));
        let file = path.with_file_name("read-me");
        fs::write(&file, "fixture result").unwrap();
        let worker = thread::spawn(move || {
            for step in 0..3 {
                let (mut stream, headers, body) = receive(&server);
                assert!(headers.starts_with("post /responses "));
                assert!(headers.contains("x-project: fixture-project"));
                assert_eq!(headers.matches("authorization:").count(), 1);
                assert_eq!(headers.matches("content-type: application/json").count(), 1);
                assert!(!body.contains("stale"));
                assert!(headers.contains("authorization: bearer fixture-access"));
                assert!(!headers.contains("router-secret"));
                assert!(!body.contains("fixture-access"));
                let request: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(request["model"], "fixture");
                assert_eq!(request["stream"], true);
                assert_eq!(request["store"], false);
                assert_eq!(request["reasoning"]["effort"], "low");
                assert!(request.get("max_tokens").is_none());
                assert!(request.get("messages").is_none());
                assert_eq!(request["input"][0]["role"], "developer");
                assert_eq!(
                    body.matches("REVIEW_FIXTURE").count(),
                    usize::from(step < 2)
                );
                assert!(!body.contains("PRIVATE_BODY"));
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
                let item = match step {
                    0 => {
                        assert_eq!(request["tools"][0]["type"], "namespace");
                        json!({"type":"function_call","namespace":"theseus","name":"read_file","arguments":json!({"path":file}).to_string(),"call_id":"call_1"})
                    }
                    _ => {
                        if step == 1 {
                            let output = request["input"].as_array().unwrap().last().unwrap();
                            assert_eq!(output["call_id"], "call_1");
                            assert!(
                                output["output"]
                                    .as_str()
                                    .unwrap()
                                    .contains("fixture result")
                            );
                        } else {
                            assert!(request.get("tools").is_none());
                        }
                        write!(
                            stream,
                            "data: {}\n\n",
                            json!({"type":"response.output_text.delta","delta":"ok"})
                        )
                        .unwrap();
                        json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]})
                    }
                };
                write!(stream,"data: {}\n\n",json!({"type":"response.completed","response":{"status":"completed","output":[item],"usage":{"input_tokens":42}}})).unwrap();
            }
        });
        assert_eq!(agent.run("test").unwrap(), "ok\n");
        assert_eq!(agent.latest_context_tokens(), Some(42));
        assert!(matches!(
            agent.compact_context().unwrap(),
            crate::agent::CompactOutcome::Compacted(_)
        ));
        worker.join().unwrap();
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn chatgpt_catalog_preserves_visible_account_order_and_limit_guidance() {
        let result = catalog(
            Uuid::new_v4(),
            &json!({"models":[
                {"slug":"z","display_name":"Z","visibility":"list","input_modalities":["text","image"]},
                {"slug":"hidden","visibility":"hide"},
                {"slug":"a","visibility":"list"}
            ]}),
        )
        .unwrap();
        assert_eq!(result.models[0].id, "z");
        assert!(result.models[0].supports_images);
        assert!(!result.models[1].supports_images);
        assert_eq!(result.models[1].id, "a");
        assert_eq!(result.models.len(), 2);
        assert!(api_error(StatusCode::TOO_MANY_REQUESTS, &Value::Null).contains(USAGE));
    }
}
