//! Port of docker-agent `pkg/chatgpt/token.go`: transparent access-token
//! refresh against the OAuth issuer, plus expiry derivation.

use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use ruagent_core::Context;
use serde::{Deserialize, Serialize};

use super::error::Error;
use super::seams;
use super::store::{load_with_raw, save_if_unchanged, Credentials, CLIENT_ID};

/// Go `tokenResponse`: the OAuth token endpoint response shape, shared by
/// the authorization-code exchange and the refresh grant.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub(crate) struct TokenResponse {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub id_token: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub token_type: String,
    #[serde(default)]
    pub scope: String,
}

/// Port of Go `refreshTimeout` (30s): the token endpoint budget applied to
/// both the refresh grant and the authorization-code exchange.
const TOKEN_ENDPOINT_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `AccessToken`: returns a valid access token for the ChatGPT Codex
/// backend, transparently refreshing (and persisting) it when it is expired
/// or close to expiry. Returns `ErrNotLoggedIn` when no login is stored.
pub async fn access_token(ctx: &Context) -> Result<String, Error> {
    let _guard = super::store::lock_store().await;

    let (creds, before_raw) = load_with_raw().await?;
    if !creds.expired() {
        return Ok(creds.access_token);
    }
    if creds.refresh_token.is_empty() {
        return Err(Error::wrapped(
            "the stored ChatGPT access token expired and no refresh token is available",
            Error::NotLoggedIn,
        ));
    }

    let refreshed = refresh_credentials(ctx, &creds).await?;
    seams::on_before_persist_refresh();
    // A failed persist (e.g. a read-only config dir inside a sandbox) must
    // not fail the request: the refreshed token is valid for this process.
    // Persist only if the file on disk still matches what we loaded, so a
    // cross-process sign-out or replacement login is never clobbered.
    // Detach from caller cancellation so a rotated refresh token already
    // issued by the server is still persisted within the bounded lock
    // timeout.
    let persist_ctx = ctx.without_cancel();
    if let Err(e) = save_if_unchanged(&persist_ctx, &before_raw, &refreshed).await {
        tracing::warn!(error = %e, "Failed to persist refreshed ChatGPT credentials");
    }
    Ok(refreshed.access_token)
}

/// Go `refreshCredentials`: exchanges the refresh token for fresh tokens.
/// The request body is JSON, matching what Codex CLI sends to the same
/// endpoint.
pub(crate) async fn refresh_credentials(
    ctx: &Context,
    creds: &Credentials,
) -> Result<Credentials, Error> {
    let body = serde_json::to_vec(&serde_json::json!({
        "client_id": CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": creds.refresh_token,
        "scope": "openid profile email",
    }))
    .map_err(|e| {
        Error::wrapped("failed to encode refresh request", Error::Message(e.to_string()))
    })?;

    let resp = post_token_request(
        ctx,
        "application/json",
        body,
        "failed to refresh the ChatGPT access token",
    )
    .await?;

    let status = resp.status();
    let body = resp
        .bytes()
        .await
        .map_err(|e| Error::wrapped("failed to decode refresh response", Error::Message(e.to_string())))?;
    if status != reqwest::StatusCode::OK {
        let detail = String::from_utf8_lossy(&body[..body.len().min(2048)])
            .trim()
            .to_string();
        if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Message(format!(
                "the ChatGPT session is no longer valid (HTTP {}: {detail}); sign in again with `ruagent setup`",
                status.as_u16()
            )));
        }
        return Err(Error::Message(format!(
            "failed to refresh the ChatGPT access token: HTTP {}: {detail}",
            status.as_u16()
        )));
    }

    let token: TokenResponse = serde_json::from_slice(&body).map_err(|e| {
        Error::wrapped("failed to decode refresh response", Error::Message(e.to_string()))
    })?;
    if token.access_token.is_empty() {
        return Err(Error::Message(
            "refresh response contained no access token".into(),
        ));
    }

    let mut refreshed = creds.clone();
    let expires_at = expiry_from_token(&token);
    refreshed.access_token = token.access_token;
    if !token.refresh_token.is_empty() {
        refreshed.refresh_token = token.refresh_token;
    }
    if !token.id_token.is_empty() {
        refreshed.id_token = token.id_token;
    }
    refreshed.expires_at = expires_at;
    refreshed.last_refresh = Some(Utc::now());
    apply_claims(&mut refreshed);
    Ok(refreshed)
}

/// Shared POST to `{authBaseURL}/oauth/token` with the 30s budget and the
/// Go error-wrap messages. Used by the refresh grant and the
/// authorization-code exchange.
pub(crate) async fn post_token_request(
    ctx: &Context,
    content_type: &str,
    body: Vec<u8>,
    error_message: &str,
) -> Result<reqwest::Response, Error> {
    let url = format!("{}/oauth/token", seams::auth_base_url());
    let client = super::super::httpclient::HttpClient::new();
    let req = client
        .inner()
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .body(body)
        .build()
        .map_err(|e| {
            Error::wrapped(
                "failed to create token request",
                Error::Message(e.to_string()),
            )
        })?;

    // Go: context.WithTimeout(ctx, 30s) around the request. Dropping the
    // send future on timeout aborts the in-flight exchange, matching the
    // Go transport cancelling on the deadline.
    let sleep = tokio::time::sleep(TOKEN_ENDPOINT_TIMEOUT);
    tokio::pin!(sleep);
    let result = tokio::select! {
        biased;
        _ = ctx.cancelled() => return Err(Error::Cancelled),
        _ = &mut sleep => {
            return Err(Error::Message(format!(
                "{error_message}: timed out after 30s"
            )));
        }
        r = client.send(ctx, req, super::super::httpclient::RetryPolicy::default()) => r,
    };
    match result {
        Ok(resp) => Ok(resp),
        Err(super::super::httpclient::HttpError::Cancelled) => Err(Error::Cancelled),
        Err(e) => Err(Error::wrapped(error_message, Error::Message(e.to_string()))),
    }
}

/// Go `expiryFromToken`: derives the access token expiry, preferring the
/// token endpoint's `expires_in` and falling back to the JWT `exp` claim.
pub(crate) fn expiry_from_token(token: &TokenResponse) -> Option<chrono::DateTime<Utc>> {
    if token.expires_in > 0 {
        return Some(Utc::now() + ChronoDuration::seconds(token.expires_in));
    }
    let claims = super::claims::parse_claims(&token.access_token);
    claims.expires_at
}

/// Go `applyClaims`: updates the identity fields (account id, email, plan)
/// from the current tokens. The access token is parsed first so the
/// id_token, which carries the richer profile, wins when both declare a
/// claim; existing values are kept when neither token carries the claim.
pub(crate) fn apply_claims(creds: &mut Credentials) {
    for token in [&creds.access_token, &creds.id_token] {
        let claims = super::claims::parse_claims(token);
        if !claims.account_id.is_empty() {
            creds.account_id = claims.account_id;
        }
        if !claims.email.is_empty() {
            creds.email = claims.email;
        }
        if !claims.plan.is_empty() {
            creds.plan = claims.plan;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_from_token_prefers_expires_in() {
        // Go TestExpiryFromToken.
        let from_expires_in = expiry_from_token(&TokenResponse {
            access_token: "x".into(),
            expires_in: 60,
            ..Default::default()
        })
        .expect("expires_in expiry");
        let delta = (from_expires_in.timestamp() - (Utc::now() + ChronoDuration::minutes(1)).timestamp()).abs();
        assert!(delta <= 5, "within 5s of now+60s: {delta}");

        let exp = Utc::now() + ChronoDuration::minutes(30);
        let jwt_token = super::super::claims::make_jwt(&serde_json::json!({ "exp": exp.timestamp() }));
        let from_claim = expiry_from_token(&TokenResponse {
            access_token: jwt_token,
            ..Default::default()
        })
        .expect("exp claim expiry");
        let delta = (from_claim.timestamp() - exp.timestamp()).abs();
        assert!(delta <= 5, "within 5s of exp: {delta}");

        assert!(
            expiry_from_token(&TokenResponse {
                access_token: "opaque".into(),
                ..Default::default()
            })
            .is_none(),
            "opaque token yields zero expiry"
        );
    }

    #[test]
    fn apply_claims_id_token_wins_and_keeps_existing() {
        use super::super::claims::{chatgpt_claims, make_jwt};
        let mut creds = Credentials {
            access_token: make_jwt(&chatgpt_claims("acc_access", "plus")),
            id_token: make_jwt(&{
                let mut c = chatgpt_claims("acc_id", "pro");
                c["email"] = serde_json::json!("id@example.com");
                c
            }),
            ..Default::default()
        };
        apply_claims(&mut creds);
        // id_token parsed last wins for shared claims.
        assert_eq!(creds.account_id, "acc_id");
        assert_eq!(creds.plan, "pro");
        assert_eq!(creds.email, "id@example.com");

        // Tokens without claims keep existing values.
        creds.account_id = "kept".into();
        let mut bare = creds.clone();
        bare.access_token = "opaque".into();
        bare.id_token = String::new();
        apply_claims(&mut bare);
        assert_eq!(bare.account_id, "kept");
    }

    #[tokio::test]
    async fn access_token_valid_token_is_returned_without_refresh() {
        // Go TestAccessToken_ValidTokenIsReturnedWithoutRefresh.
        use super::super::test_support::TempCreds;

        let creds_dir = TempCreds::new().await;
        creds_dir
            .write(&Credentials {
                access_token: "still-valid".into(),
                expires_at: Some(Utc::now() + ChronoDuration::hours(1)),
                ..Default::default()
            })
            .await;

        let token = access_token(&Context::background())
            .await
            .expect("valid token");
        assert_eq!(token, "still-valid");
    }

    #[tokio::test]
    async fn access_token_not_logged_in() {
        // Go TestAccessToken_NotLoggedIn.
        use super::super::error::is_not_logged_in;
        use super::super::test_support::TempCreds;

        let _creds_dir = TempCreds::new().await;

        let err = access_token(&Context::background())
            .await
            .expect_err("no login stored");
        assert!(is_not_logged_in(&err), "{err}");
    }
}
