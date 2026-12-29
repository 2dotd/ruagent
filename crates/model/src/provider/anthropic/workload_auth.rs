//! The anthropic-sdk-go workload identity federation exchange
//! (`internal/auth/{workload,cache,middleware,error}.go`, `config/https.go`,
//! `config/oautherr.go`): trades the identity token for a short-lived
//! Anthropic access token at `/v1/oauth/token` and sends it as a bearer.
//!
//! Deviation: Go refreshes in the background while a token is inside the
//! advisory window (2 min to 30 s left); here the refresh runs on the request
//! that notices it, and a failure keeps the still-valid token.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::Context;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::federation::{FederationOptions, IdentityTokenFn};
use crate::httpclient::{HttpError, HttpResult, Middleware, Next};

pub const TOKEN_ENDPOINT: &str = "/v1/oauth/token";
pub const GRANT_TYPE_JWT_BEARER: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
/// Sent on bearer-authenticated API requests.
pub const OAUTH_API_BETA: &str = "oauth-2025-04-20";
/// Sent with [`OAUTH_API_BETA`] on the token exchange.
pub const FEDERATION_BETA: &str = "oidc-federation-2026-04-01";
/// Go `MaxAssertionSize`: honest OIDC tokens are well under 16 KiB.
pub const MAX_ASSERTION_SIZE: usize = 16384;
const MAX_RESPONSE_BYTES: usize = 1 << 20;
const OAUTH_ERROR_BODY_MAX_LEN: usize = 2000;
const ADVISORY_REFRESH: Duration = Duration::from_secs(120);
const MANDATORY_REFRESH: Duration = Duration::from_secs(30);
const ADVISORY_BACKOFF: Duration = Duration::from_secs(5);
const USER_AGENT: &str = "anthropic-sdk-go/1.84.0 (oidc-federation)";

/// Go `config.RequireSecureTokenEndpoint`: the identity token only travels
/// over https, or plain http to a loopback host.
pub fn require_secure_token_endpoint(base: &str) -> Result<(), String> {
    if base.is_empty() {
        return Ok(());
    }
    let url = reqwest::Url::parse(base)
        .map_err(|e| format!("invalid token endpoint base URL {base:?}: {e}"))?;
    let loopback = matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    );
    if url.scheme() == "https" || (url.scheme() == "http" && loopback) {
        return Ok(());
    }
    Err(format!(
        "refusing to send credential over non-https token endpoint {base:?}"
    ))
}

/// Go `RedactOAuthErrorBody`: only the RFC 6749 error fields survive.
fn redact_oauth_error_body(body: &str) -> String {
    let mut out = match serde_json::from_str::<Value>(body) {
        Ok(v) => {
            let obj = v.as_object().cloned().unwrap_or_default();
            let filtered: Map<String, Value> = ["error", "error_description", "error_uri"]
                .iter()
                .filter_map(|k| obj.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                .collect();
            Value::Object(filtered).to_string()
        }
        Err(_) => "[redacted; not a JSON error response]".to_owned(),
    };
    if out.len() > OAUTH_ERROR_BODY_MAX_LEN {
        let mut cut = OAUTH_ERROR_BODY_MAX_LEN;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("...[truncated]");
    }
    out
}

/// Go `OAuthTokenError.Error` for a workload identity exchange.
fn oauth_token_error(status: u16, body: &str, request_id: &str, hint: &str) -> String {
    let mut parts = vec![format!("oauth token request failed (status {status})")];
    if !request_id.is_empty() {
        parts.push(format!("request id {request_id}"));
    }
    let parsed = serde_json::from_str::<Value>(body).ok();
    let field = |k: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let (error, description) = (field("error"), field("error_description"));
    if !error.is_empty() {
        parts.push(if description.is_empty() {
            error
        } else {
            format!("{error}: {description}")
        });
    } else {
        parts.push(redact_oauth_error_body(body));
    }
    let mut msg = parts.join("; ");
    if !hint.is_empty() {
        msg.push_str(". ");
        msg.push_str(hint);
    }
    msg
}

#[derive(Deserialize)]
struct ExchangeResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    token_type: String,
    expires_in: Option<i64>,
}

#[derive(Debug, Clone)]
struct AccessToken {
    token: String,
    expires_at: Option<Instant>,
}

/// Go `NewOIDCFederationCredentials`: one token exchange against `base`.
async fn exchange(
    http: &reqwest::Client,
    identity: &IdentityTokenFn,
    opts: &FederationOptions,
    base: &str,
) -> Result<AccessToken, String> {
    let base = base.trim_end_matches('/');
    require_secure_token_endpoint(base)?;
    let jwt = identity()
        .await
        .map_err(|e| format!("failed to get identity token: {e}"))?;
    if jwt.len() > MAX_ASSERTION_SIZE {
        return Err(format!(
            "identity token exceeds {MAX_ASSERTION_SIZE}-byte limit (got {} bytes)",
            jwt.len()
        ));
    }
    let mut body = json!({
        "grant_type": GRANT_TYPE_JWT_BEARER,
        "assertion": jwt,
        "federation_rule_id": opts.federation_rule_id,
        "organization_id": opts.organization_id,
    });
    if !opts.service_account_id.is_empty() {
        body["service_account_id"] = json!(opts.service_account_id);
    }
    let resp = http
        .post(format!("{base}{TOKEN_ENDPOINT}"))
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::USER_AGENT, USER_AGENT)
        .header(
            "anthropic-beta",
            format!("{OAUTH_API_BETA},{FEDERATION_BETA}"),
        )
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| format!("token exchange request failed: {e}"))?;
    let status = resp.status().as_u16();
    let request_id = resp
        .headers()
        .get("request-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read token exchange response: {e}"))?;
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_RESPONSE_BYTES)]).into_owned();
    if status != 200 {
        // Only a 401 points at a configuration problem worth a hint.
        let hint = if status == 401 {
            "Ensure your federation rule matches your identity token. If your federation rule is scoped to multiple workspaces, set the ANTHROPIC_WORKSPACE_ID environment variable, the 'workspace_id' config key, or the WorkspaceID field on option.FederationOptions. View your authentication events in the Workload identity page of Claude Console for more details."
        } else {
            ""
        };
        return Err(oauth_token_error(status, &text, &request_id, hint));
    }
    let parsed: ExchangeResponse = serde_json::from_str(&text)
        .map_err(|e| format!("failed to parse token exchange response: {e}"))?;
    if parsed.access_token.is_empty() {
        return Err("token exchange response missing access_token".into());
    }
    if !parsed.token_type.is_empty() && !parsed.token_type.eq_ignore_ascii_case("bearer") {
        return Err(format!(
            "token exchange response: unsupported token_type {:?} (want Bearer)",
            parsed.token_type
        ));
    }
    Ok(AccessToken {
        token: parsed.access_token,
        expires_at: parsed
            .expires_in
            .map(|s| Instant::now() + Duration::from_secs(s.max(0) as u64)),
    })
}

#[derive(Default)]
struct CacheState {
    cached: Option<(AccessToken, String)>,
    last_advisory_error: Option<Instant>,
}

/// Go `TokenCache`: one token per client, refreshed near expiry; concurrent
/// callers share one exchange.
pub struct TokenCache {
    identity: IdentityTokenFn,
    opts: FederationOptions,
    http: reqwest::Client,
    state: Mutex<CacheState>,
    fetch: tokio::sync::Mutex<()>,
}

enum Cached {
    Fresh(String),
    Advisory(String),
    Missing,
}

impl TokenCache {
    pub fn new(identity: IdentityTokenFn, opts: FederationOptions) -> Self {
        // Token requests never follow redirects: a 307/308 would replay the
        // credential to a host the endpoint check never saw.
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            identity,
            opts,
            http,
            state: Mutex::default(),
            fetch: tokio::sync::Mutex::new(()),
        }
    }

    fn check(&self, base: &str) -> Cached {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some((token, cached_base)) = &st.cached else {
            return Cached::Missing;
        };
        if cached_base != base {
            st.cached = None;
            return Cached::Missing;
        }
        let Some(expires_at) = token.expires_at else {
            return Cached::Fresh(token.token.clone());
        };
        let remaining = expires_at.saturating_duration_since(Instant::now());
        if remaining > ADVISORY_REFRESH {
            return Cached::Fresh(token.token.clone());
        }
        if remaining > MANDATORY_REFRESH {
            let backoff = st
                .last_advisory_error
                .is_some_and(|t| t.elapsed() < ADVISORY_BACKOFF);
            return if backoff {
                Cached::Fresh(token.token.clone())
            } else {
                Cached::Advisory(token.token.clone())
            };
        }
        Cached::Missing
    }

    /// Go `Token`.
    pub async fn token(&self, base: &str) -> Result<String, String> {
        match self.check(base) {
            Cached::Fresh(t) => Ok(t),
            Cached::Advisory(old) => Ok(self.refresh(base, true).await.unwrap_or(old)),
            Cached::Missing => self.refresh(base, false).await,
        }
    }

    async fn refresh(&self, base: &str, advisory: bool) -> Result<String, String> {
        let _single = self.fetch.lock().await;
        // Another caller may have refreshed while this one waited.
        if !advisory {
            if let Cached::Fresh(t) | Cached::Advisory(t) = self.check(base) {
                return Ok(t);
            }
        }
        let result = exchange(&self.http, &self.identity, &self.opts, base).await;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(token) => {
                let t = token.token.clone();
                st.cached = Some((token, base.to_owned()));
                st.last_advisory_error = None;
                Ok(t)
            }
            Err(e) => {
                if advisory {
                    st.last_advisory_error = Some(Instant::now());
                }
                Err(e)
            }
        }
    }

    /// Go `Invalidate`: whether a token was dropped.
    pub fn invalidate(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cached
            .take()
            .is_some()
    }
}

fn origin(url: &reqwest::Url) -> String {
    match url.port() {
        Some(p) => format!("{}://{}:{p}", url.scheme(), url.host_str().unwrap_or("")),
        None => format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")),
    }
}

/// Go `applyBearerAuth`.
fn apply_bearer(req: &mut reqwest::Request, token: &str) -> Result<(), HttpError> {
    let invalid = |e: http::header::InvalidHeaderValue| HttpError::Other(e.to_string());
    let headers = req.headers_mut();
    headers.insert(
        http::header::AUTHORIZATION,
        format!("Bearer {token}").parse().map_err(invalid)?,
    );
    let existing = headers
        .get("anthropic-beta")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let beta = if existing.is_empty() {
        OAUTH_API_BETA.to_owned()
    } else if existing.contains(OAUTH_API_BETA) {
        existing
    } else {
        format!("{existing},{OAUTH_API_BETA}")
    };
    headers.insert("anthropic-beta", beta.parse().map_err(invalid)?);
    Ok(())
}

/// Go `auth.NewMiddleware`: bearer auth for same-origin requests that carry
/// no credential, with one refresh-and-retry on a 401.
pub struct FederationAuth {
    cache: Arc<TokenCache>,
    base: reqwest::Url,
}

impl FederationAuth {
    pub fn new(cache: Arc<TokenCache>, base: &str) -> Result<Self, String> {
        let base =
            reqwest::Url::parse(base).map_err(|e| format!("invalid base URL {base:?}: {e}"))?;
        Ok(Self { cache, base })
    }
}

#[async_trait]
impl Middleware for FederationAuth {
    async fn handle(&self, ctx: &Context, mut req: reqwest::Request, next: Next<'_>) -> HttpResult {
        let has = |k: &str| {
            req.headers()
                .get(k)
                .is_some_and(|v| !v.as_bytes().is_empty())
        };
        if has("x-api-key") || has("authorization") {
            return next.run(ctx, req).await;
        }
        let same_origin = req.url().scheme().eq_ignore_ascii_case(self.base.scheme())
            && origin(req.url()).eq_ignore_ascii_case(&origin(&self.base));
        if !same_origin {
            return next.run(ctx, req).await;
        }
        let base = origin(&self.base);
        let token = self
            .cache
            .token(&base)
            .await
            .map_err(|e| HttpError::Other(format!("failed to get credentials token: {e}")))?;
        apply_bearer(&mut req, &token)?;
        let retry = req.try_clone();
        let resp = next.run(ctx, req).await?;
        if resp.status().as_u16() != 401 || !self.cache.invalidate() {
            return Ok(resp);
        }
        let Some(mut retry) = retry else {
            tracing::warn!(
                "401 response; request body cannot be replayed, skipping credential refresh retry"
            );
            return Ok(resp);
        };
        match self.cache.token(&base).await {
            Ok(token) => {
                apply_bearer(&mut retry, &token)?;
                next.run(ctx, retry).await
            }
            Err(error) => {
                tracing::warn!(%error, "401 response; credential refresh also failed, returning original 401");
                Ok(resp)
            }
        }
    }
}

#[cfg(test)]
mod tests;
