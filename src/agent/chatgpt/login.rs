//! Public-client OAuth authorization code flow with PKCE and an OIDC nonce.
use super::{store::Account, *};
use aws_lc_rs::{digest, rand};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use reqwest::Url;
use serde::Deserialize;
use std::process::Stdio;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};

const DYNAMIC: &str = "dynamic_agent_client";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

fn random() -> io::Result<String> {
    let mut bytes = [0; 32];
    rand::fill(&mut bytes).map_err(|_| io::Error::other("OAuth random source unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

struct Pending {
    state: String,
    nonce: String,
    verifier: String,
    redirect: String,
    client_id: Option<String>,
}

impl Pending {
    fn url(&self, host: Uuid, existing: Option<&Account>, local_browser: bool) -> Url {
        let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize").unwrap();
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, self.verifier.as_bytes()));
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_deref().unwrap_or(DYNAMIC)),
            ("ext_agent_host_id", &format!("urn:uuid:{host}")),
            ("response_type", "code"),
            ("redirect_uri", &self.redirect),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &self.state),
            ("nonce", &self.nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        if let Some(account) = existing {
            if let Some(c) = &account.credentials {
                // Only a local browser redirect may carry the saved ID token.
                if local_browser {
                    url.query_pairs_mut()
                        .append_pair("id_token_hint", &c.id_token);
                }
                if !c.enabled() {
                    url.query_pairs_mut().append_pair("prompt", "consent");
                }
            }
        } else {
            url.query_pairs_mut()
                .append_pair("agent_name_hint", "Theseus Shell");
        }
        url
    }

    async fn pasted_callback(&self, remote: &mut RemoteLogin) -> io::Result<(String, String)> {
        while let Some(text) = remote.redirects.recv().await {
            let text = text.trim();
            // Check the exact loopback destination before URL normalization.
            if text.len() <= 16384
                && !text.chars().any(char::is_control)
                && text
                    .strip_prefix(&self.redirect)
                    .is_some_and(|query| query.starts_with('?'))
                && let Ok(url) = Url::parse(text)
                && url.fragment().is_none()
            {
                match self.callback(&url) {
                    Ok(result) => return Ok(result),
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(e),
                    Err(_) => {}
                }
            }
            remote.update(LoginUpdate::Retry)?;
        }
        Err(io::ErrorKind::Interrupted.into())
    }

    fn callback(&self, url: &Url) -> io::Result<(String, String)> {
        let invalid = || io::Error::other("Invalid ChatGPT sign-in callback");
        let mut params = std::collections::HashMap::new();
        for (k, v) in url.query_pairs() {
            if params.insert(k, v).is_some() {
                return Err(invalid());
            }
        }
        let get = |key: &str| params.get(key).map(|v| v.as_ref());
        if get("state") != Some(self.state.as_str()) || get("iss").is_some_and(|iss| iss != ISSUER)
        {
            return Err(invalid());
        }
        if get("error").is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ChatGPT sign-in declined or cancelled",
            ));
        }
        let client = get("client_id")
            .or(self.client_id.as_deref())
            .ok_or_else(invalid)?;
        if client.is_empty()
            || client == DYNAMIC
            || self
                .client_id
                .as_deref()
                .is_some_and(|saved| saved != client)
        {
            return Err(invalid());
        }
        let code = get("code").filter(|v| !v.is_empty()).ok_or_else(invalid)?;
        Ok((code.into(), client.into()))
    }
}

#[derive(Deserialize)]
struct Identity {
    sub: String,
    nonce: String,
    email: Option<String>,
    azp: Option<String>,
}

fn verify(token: &str, keys: JwkSet, client_id: &str, nonce: &str) -> io::Result<Identity> {
    let invalid = || io::Error::other("ChatGPT identity verification failed");
    let header = decode_header(token).map_err(|_| invalid())?;
    let key = keys
        .find(&header.kid.ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[client_id]);
    validation.leeway = 0;
    validation.validate_nbf = true;
    let key = DecodingKey::from_jwk(key).map_err(|_| invalid())?;
    let identity = decode::<Identity>(token, &key, &validation)
        .map_err(|_| invalid())?
        .claims;
    if identity.nonce != nonce
        || identity.sub.is_empty()
        || identity.azp.as_deref().is_some_and(|v| v != client_id)
    {
        return Err(invalid());
    }
    Ok(identity)
}

impl RemoteLogin {
    fn update(&self, update: LoginUpdate) -> io::Result<()> {
        self.updates
            .send(update)
            .map_err(|_| io::ErrorKind::Interrupted.into())
    }
}

// A one-time local link keeps the ID token hint out of shell output, logs
// and process arguments. Only the system browser receives the redirect.
async fn browser(
    listener: TcpListener,
    pending: &Pending,
    authorize: Url,
    output: &EventSink,
) -> io::Result<(String, String)> {
    let origin = format!("http://{}", listener.local_addr()?);
    let start = format!("/login/{}", random()?);
    let link = format!("{origin}{start}");
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    output.message(
        BlockKind::Diagnostic,
        &format!("Continue with ChatGPT in your browser. If it does not open, visit {link} on this machine. Ctrl+C cancels.")
    )?;
    if let Ok(mut child) = tokio::process::Command::new(opener)
        .arg(&link)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
    listen(listener, pending, Some((&start, &authorize))).await
}

async fn listen(
    listener: TcpListener,
    pending: &Pending,
    local: Option<(&str, &Url)>,
) -> io::Result<(String, String)> {
    let origin = format!("http://{}", listener.local_addr()?);
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut line = String::new();
        let read = timeout(Duration::from_secs(2), async {
            let mut reader = BufReader::new((&mut socket).take(16384));
            reader.read_line(&mut line).await?;
            let mut header = String::new();
            loop {
                header.clear();
                if reader.read_line(&mut header).await? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                if header == "\r\n" || header == "\n" {
                    return Ok::<(), io::Error>(());
                }
            }
        })
        .await;
        if !matches!(read, Ok(Ok(()))) {
            continue;
        }
        let Some(path) = line
            .strip_prefix("GET ")
            .and_then(|s| s.split_once(' '))
            .map(|p| p.0)
        else {
            continue;
        };
        let mut result = None;
        let reply = if let Some((start, authorize)) = local
            && path == start
        {
            format!("302 Found\r\nLocation: {authorize}\r\n\r\n")
        } else if path.starts_with("/auth/callback?")
            && let Ok(url) = Url::parse(&format!("{origin}{path}"))
        {
            let callback = pending.callback(&url);
            if callback.is_ok()
                || url
                    .query_pairs()
                    .any(|(k, v)| k == "state" && v == pending.state)
            {
                result = Some(callback);
            }
            "200 OK\r\nContent-Type: text/plain\r\n\r\nReturn to Theseus Shell to check sign-in."
                .to_owned()
        } else {
            "404 Not Found\r\n\r\n".to_owned()
        };
        let (status, rest) = reply.split_once("\r\n").unwrap();
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n{rest}"
        );
        let _ = timeout(
            Duration::from_secs(2),
            socket.write_all(response.as_bytes()),
        )
        .await;
        if let Some(result) = result {
            return result;
        }
    }
}

pub(super) async fn authorize(
    existing: Option<Uuid>,
    remote: Option<RemoteLogin>,
    output: &EventSink,
) -> io::Result<Uuid> {
    let path = default_config_path()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (pending, url, host) = {
        let mut locked = Locked::open(&path).await?;
        let host = locked.store.host;
        if locked.store.accounts.is_empty() {
            locked.save()?;
        }
        let account = existing.map(|id| locked.store.account(id)).transpose()?;
        let pending = Pending {
            state: random()?,
            nonce: random()?,
            verifier: random()?,
            redirect: format!("http://{}/auth/callback", listener.local_addr()?),
            client_id: account.as_ref().map(|a| a.client_id.clone()),
        };
        let url = pending.url(host, account.as_deref(), remote.is_none());
        (pending, url, host)
    };
    let (code, client_id) = timeout(Duration::from_secs(300), async {
        if let Some(mut remote) = remote {
            remote.update(LoginUpdate::Link(url.into()))?;
            let result = tokio::select! {
                pasted = pending.pasted_callback(&mut remote) => pasted,
                callback = listen(listener, &pending, None) => callback,
            }?;
            remote.update(LoginUpdate::Exchanging)?;
            Ok(result)
        } else {
            browser(listener, &pending, url, output).await
        }
    })
    .await
    .map_err(|_| io::Error::other("ChatGPT sign-in timed out"))??;
    let client = client(Duration::from_secs(10))?;
    let grant = tokens::exchange(
        client.post(TOKEN).form(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &code),
            ("code_verifier", &pending.verifier),
            ("redirect_uri", &pending.redirect),
            ("resource", RESOURCE),
        ]),
        None,
    )
    .await?;
    let keys = client
        .get("https://auth.openai.com/.well-known/jwks.json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(Response::error_for_status)
        .map_err(io::Error::other)?;
    let identity = verify(
        &grant.id_token,
        serde_json::from_value(json_body(keys).await?)?,
        &client_id,
        &pending.nonce,
    )?;
    let mut locked = Locked::open(&path).await?;
    if host != locked.store.host {
        return Err(io::Error::other("ChatGPT host changed during sign-in"));
    }
    let enabled = grant.enabled();
    let id = existing.unwrap_or_else(Uuid::new_v4);
    let account = Account {
        id,
        client_id,
        subject: identity.sub,
        email: identity.email,
        credentials: Some(grant),
    };
    if existing.is_some() {
        let old = locked.store.account(id)?;
        if old.subject != account.subject || old.client_id != account.client_id {
            return Err(io::Error::other("ChatGPT account mismatch"));
        }
        *old = account;
    } else {
        if locked
            .store
            .accounts
            .iter()
            .any(|a| a.client_id == account.client_id)
        {
            return Err(io::Error::other(
                "Select the existing ChatGPT account to sign in again",
            ));
        }
        locked.store.accounts.push(account);
    }
    locked.save()?;
    if !enabled {
        return Err(io::Error::other(
            "ChatGPT plan access was not granted. Sign in again via /config to enable it.",
        ));
    }
    drop(locked);
    output.message(
        BlockKind::Diagnostic,
        &format!("Choose a model to use your ChatGPT plan. Manage usage at {USAGE}"),
    )?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chatgpt_registration_binds_issued_client_state_and_pkce() {
        let mut pending = Pending {
            state: random().unwrap(),
            nonce: random().unwrap(),
            verifier: random().unwrap(),
            redirect: "http://127.0.0.1:1455/auth/callback".into(),
            client_id: None,
        };
        let host = Uuid::new_v4();
        let url = pending.url(host, None, true);
        let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(fields["client_id"], DYNAMIC);
        assert_eq!(fields["ext_agent_host_id"], format!("urn:uuid:{host}"));
        assert_eq!(fields["code_challenge_method"], "S256");
        assert_eq!(
            fields["code_challenge"],
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, pending.verifier.as_bytes()))
        );
        assert!(!url.as_str().contains(&pending.verifier));
        let callback = |query: &str| {
            Url::parse(&format!("http://127.0.0.1:1455/auth/callback?{query}")).unwrap()
        };
        let code = format!("state={}&code=code", pending.state);
        for query in [
            code.clone(),
            format!("{code}&client_id={DYNAMIC}"),
            format!("{code}&client_id=x&error=access_denied"),
            "state=wrong&code=x&client_id=y".into(),
            format!("{code}&client_id=x&client_id=y"),
        ] {
            assert!(pending.callback(&callback(&query)).is_err());
        }
        assert_eq!(
            pending
                .callback(&callback(&format!("{code}&client_id=issued")))
                .unwrap()
                .1,
            "issued"
        );
        pending.client_id = Some("issued".into());
        assert_eq!(pending.callback(&callback(&code)).unwrap().1, "issued");
        assert!(
            pending
                .callback(&callback(&format!("{code}&client_id=other")))
                .is_err()
        );
    }

    #[tokio::test]
    async fn chatgpt_remote_login_rejects_unrelated_redirects_and_accepts_retry() {
        let pending = Pending {
            state: "valid".into(),
            nonce: random().unwrap(),
            verifier: random().unwrap(),
            redirect: "http://127.0.0.1:1455/auth/callback".into(),
            client_id: None,
        };
        let (updates, events) = std::sync::mpsc::channel();
        let (submit, redirects) = tokio::sync::mpsc::channel(16);
        let mut remote = RemoteLogin { updates, redirects };
        let url = format!(
            "{}?state=valid&code=one-time&client_id=issued",
            pending.redirect
        );
        let invalid = [
            "not a URL".into(),
            url.replace("127.0.0.1", "example.org"),
            url.replace("1455", "1456"),
            url.replace("callback", "other"),
            url.replace("valid", "unrelated"),
            format!("{url}&code=duplicate"),
            format!("{url}#fragment"),
            format!("{url}&iss=https://example.org"),
        ];
        let count = invalid.len();
        for bad in invalid {
            submit.try_send(bad).unwrap();
        }
        submit.try_send(url).unwrap();
        submit
            .try_send(format!(
                "{}?state=valid&error=access_denied",
                pending.redirect
            ))
            .unwrap();
        drop(submit);
        assert_eq!(
            pending.pasted_callback(&mut remote).await.unwrap(),
            ("one-time".into(), "issued".into())
        );
        assert_eq!(
            events
                .try_iter()
                .filter(|e| matches!(e, LoginUpdate::Retry))
                .count(),
            count
        );
        assert_eq!(
            pending
                .pasted_callback(&mut remote)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn chatgpt_remote_login_omits_stored_tokens_on_reauthorization() {
        let account: Account = serde_json::from_value(json!({
            "id": Uuid::new_v4(), "client_id": "issued", "subject": "user",
            "credentials": { "access_token": "SECRET_access", "refresh_token": "SECRET_refresh",
                "id_token": "SECRET_id", "expires_at": 1, "scope": "openid", "earliest_refresh_at": 0 }
        })).unwrap();
        let pending = Pending {
            state: random().unwrap(),
            nonce: random().unwrap(),
            verifier: random().unwrap(),
            redirect: "http://127.0.0.1:1455/auth/callback".into(),
            client_id: Some(account.client_id.clone()),
        };
        let host = Uuid::new_v4();
        let url = pending.url(host, Some(&account), false);
        assert!(!url.as_str().contains("SECRET_"));
        assert!(!url.as_str().contains("id_token_hint"));
        assert!(!url.as_str().contains(&pending.verifier));
        assert!(url.as_str().contains("client_id=issued"));
        assert!(url.as_str().contains("prompt=consent"));
        assert!(
            pending
                .url(host, Some(&account), true)
                .as_str()
                .contains("id_token_hint=SECRET_id")
        );
    }

    #[test]
    fn chatgpt_verifies_signature_nonce_audience_issuer_and_expiry() {
        use aws_lc_rs::{
            rsa::{KeyPair, KeySize},
            signature::{KeyPair as _, RSA_PKCS1_SHA256},
        };
        let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let keys = || {
            serde_json::from_value(json!({"keys":[{
            "kid":"test","kty":"RSA","alg":"RS256","use":"sig",
            "n":URL_SAFE_NO_PAD.encode(key.public_key().modulus().big_endian_without_leading_zero()),
            "e":URL_SAFE_NO_PAD.encode(key.public_key().exponent().big_endian_without_leading_zero())
        }]})).unwrap()
        };
        let sign = |iss: &str, exp: u64| {
            let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","kid":"test"}"#);
            let claims = URL_SAFE_NO_PAD.encode(
                json!({"iss":iss,"exp":exp,"aud":"issued","nonce":"test","sub":"user"}).to_string(),
            );
            let message = format!("{header}.{claims}");
            let mut sig = vec![0; key.public_modulus_len()];
            key.sign(
                &RSA_PKCS1_SHA256,
                &rand::SystemRandom::new(),
                message.as_bytes(),
                &mut sig,
            )
            .unwrap();
            format!("{message}.{}", URL_SAFE_NO_PAD.encode(sig))
        };
        let exp = jsonwebtoken::get_current_timestamp() + 3600;
        let token = sign(ISSUER, exp);
        assert_eq!(
            verify(&token, keys(), "issued", "test").unwrap().sub,
            "user"
        );
        assert!(verify(&token, keys(), "other", "test").is_err());
        assert!(verify(&token, keys(), "issued", "other").is_err());
        for t in [sign(ISSUER, 1), sign("other", exp), format!("{token}xxx")] {
            assert!(verify(&t, keys(), "issued", "test").is_err());
        }
    }
}
