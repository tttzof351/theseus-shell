use super::{store::Credentials, *};
use serde::Deserialize;

fn now() -> u64 {
    jsonwebtoken::get_current_timestamp()
}

#[derive(Deserialize)]
struct Grant {
    access_token: String,
    refresh_token: String,
    token_type: String,
    expires_in: u64,
    scope: Option<String>,
    id_token: Option<String>,
    earliest_refresh_at: Option<Value>,
}

pub(super) async fn exchange(
    request: RequestBuilder,
    previous: Option<&Credentials>,
) -> io::Result<Credentials> {
    let response = request
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(io::Error::other)?;
    let status = response.status();
    let body = json_body(response).await?;
    if !status.is_success() {
        let code = body["error"]["code"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("");
        if status.is_client_error()
            && matches!(
                code,
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ChatGPT authorization expired. Sign in again via /config",
            ));
        }
        return Err(io::Error::other(format!(
            "ChatGPT token exchange failed ({status})"
        )));
    }
    let invalid = || io::Error::other("Invalid ChatGPT token response");
    let grant: Grant = serde_json::from_value(body).map_err(|_| invalid())?;
    if !grant.token_type.eq_ignore_ascii_case("bearer")
        || grant.expires_in == 0
        || grant.refresh_token.is_empty()
        || grant.access_token.is_empty()
    {
        return Err(invalid());
    }
    let earliest_refresh_at = grant
        .earliest_refresh_at
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or_default();
    Ok(Credentials {
        access_token: grant.access_token,
        refresh_token: grant.refresh_token,
        id_token: grant
            .id_token
            .or_else(|| previous.map(|p| p.id_token.clone()))
            .ok_or_else(invalid)?,
        scope: grant
            .scope
            .or_else(|| previous.map(|p| p.scope.clone()))
            .unwrap_or_default(),
        expires_at: now().saturating_add(grant.expires_in),
        earliest_refresh_at,
    })
}

fn current(store: &mut Store, id: Uuid) -> io::Result<&Credentials> {
    let credentials = store
        .account(id)?
        .credentials
        .as_ref()
        .ok_or_else(sign_in_required)?;
    if !credentials.enabled() {
        return Err(io::Error::other(
            "Enable ChatGPT plan usage by signing in again via /config",
        ));
    }
    Ok(credentials)
}

fn fresh(c: &Credentials) -> bool {
    let time = now();
    time < c.expires_at && (time + 60 < c.expires_at || time < c.earliest_refresh_at)
}

impl Session {
    pub(super) async fn access_token(&self, client: &Client) -> io::Result<String> {
        let id = self.account.ok_or_else(sign_in_required)?;
        let path = self.config_path()?;
        let mut snapshot = Store::read(&path)?;
        let c = current(&mut snapshot, id)?;
        if fresh(c) {
            return Ok(c.access_token.clone());
        }

        // A concurrent refresh may have rotated the token while we waited.
        let mut locked = Locked::open(&path).await?;
        let client_id = locked.store.account(id)?.client_id.clone();
        let c = current(&mut locked.store, id)?;
        if !fresh(c) {
            let request = client
                .post(self.endpoint(ISSUER, "/api/accounts/oauth/token"))
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", &client_id),
                    ("refresh_token", &c.refresh_token),
                    ("resource", RESOURCE),
                ]);
            match exchange(request, Some(c)).await {
                Ok(new) => locked.store.account(id)?.credentials = Some(new),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    locked.store.account(id)?.credentials = None;
                    locked.save()?;
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
            locked.save()?;
        }
        Ok(current(&mut locked.store, id)?.access_token.clone())
    }
}

pub(super) async fn logout(id: Uuid, output: &EventSink) -> io::Result<()> {
    let mut locked = Locked::open(&default_config_path()?).await?;
    let account = locked.store.account(id)?;
    let Some(c) = account.credentials.take() else {
        return Ok(());
    };
    let client = client(Duration::from_secs(5))?;
    let mut revoked = false;
    for attempt in 0..2 {
        if attempt != 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if let Ok(response) = client
            .post("https://auth.openai.com/api/accounts/oauth/revoke")
            .form(&[
                ("token", c.refresh_token.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", &account.client_id),
            ])
            .timeout(Duration::from_secs(7))
            .send()
            .await
            && !response.status().is_server_error()
        {
            revoked = response.status() == StatusCode::OK;
            break;
        }
    }
    locked.save()?;
    drop(locked);
    let message = if revoked {
        "Signed out of ChatGPT."
    } else {
        "Signed out locally. Remote revocation was not confirmed. Disconnect Theseus in ChatGPT settings."
    };
    output.message(BlockKind::Diagnostic, message)
}
