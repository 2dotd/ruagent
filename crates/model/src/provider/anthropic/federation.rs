//! Port of `pkg/model/provider/anthropic/federation`: the Anthropic Workload
//! Identity Federation pieces (identity-token sources and the request option)
//! built from a typed [`FederationAuthConfig`]. Deliberately
//! Anthropic-specific, like Go.
//!
//! Deviations:
//! - Go returns anthropic-sdk-go `option.RequestOption`s; the SDK performs
//!   the token exchange. There is no Rust SDK, so [`request_options`] returns
//!   a [`RequestOption::FederationTokenProvider`] carrying the same inputs;
//!   the exchange itself is not ported yet (the client still reports
//!   federation as unsupported after building the options).
//! - Token functions take no context: cancellation is dropping the future;
//!   the 30 s timeouts are applied as in Go.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use ruagent_config::latest::{FederationAuthConfig, IdentityTokenSourceConfig};

use crate::config::environment::{self, Provider};

/// Caps the body read from a `url` source: identity JWTs are well under
/// 16 KiB, and a hostile endpoint must not exhaust memory.
pub(crate) const MAX_TOKEN_RESPONSE_BYTES: usize = 1 << 20;
/// Bounds a single `url` source request.
const TOKEN_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds a single `command` source run.
const TOKEN_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Go `option.IdentityTokenFunc`.
pub type IdentityTokenFn =
    Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// Go `option.FederationOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FederationOptions {
    pub federation_rule_id: String,
    pub organization_id: String,
    pub service_account_id: String,
}

/// Go `option.RequestOption` (the federation subset).
#[derive(Clone)]
pub enum RequestOption {
    /// Go `option.WithFederationTokenProvider`.
    FederationTokenProvider {
        provider: IdentityTokenFn,
        options: FederationOptions,
    },
}

impl std::fmt::Debug for RequestOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FederationTokenProvider { options, .. } => f
                .debug_struct("FederationTokenProvider")
                .field("options", options)
                .finish_non_exhaustive(),
        }
    }
}

/// Go `RequestOptions`: the option authenticating the client through OIDC
/// Workload Identity Federation (it replaces the API key). Refresh failures
/// name the source kind and federation rule so they are actionable in the
/// runtime's error events.
pub fn request_options(
    cfg: Option<&FederationAuthConfig>,
    env: Arc<dyn Provider>,
) -> Result<Vec<RequestOption>, String> {
    let cfg = cfg.ok_or("federation: nil config")?;
    let (src, kind) = token_source(cfg.identity_token.as_ref(), env)?;
    let rule = cfg.federation_rule_id.clone();
    let provider: IdentityTokenFn = Arc::new(move || {
        let fut = src();
        let rule = rule.clone();
        Box::pin(async move {
            fut.await.map_err(|e| {
                format!(
                    "anthropic workload identity federation: failed to refresh identity token from {kind} source (federation_rule={rule}): {e}"
                )
            })
        })
    });
    Ok(vec![RequestOption::FederationTokenProvider {
        provider,
        options: FederationOptions {
            federation_rule_id: cfg.federation_rule_id.clone(),
            organization_id: cfg.organization_id.clone(),
            service_account_id: cfg.service_account_id.clone(),
        },
    }])
}

/// Go `tokenSource`: the token function plus a short kind name for errors.
/// Validation already ensures exactly one source; re-checked defensively.
pub(crate) fn token_source(
    s: Option<&IdentityTokenSourceConfig>,
    env: Arc<dyn Provider>,
) -> Result<(IdentityTokenFn, &'static str), String> {
    let s = s.ok_or("federation: identity_token is required")?;
    if !s.file.is_empty() {
        return Ok((file_source(s.file.clone()), "file"));
    }
    if !s.env.is_empty() {
        return Ok((env_source(s.env.clone(), env), "env"));
    }
    if !s.command.is_empty() {
        return Ok((command_source(s.command.clone()), "command"));
    }
    if !s.url.is_empty() {
        return Ok((
            url_source(
                s.url.clone(),
                s.headers.clone(),
                s.response_field.clone(),
                env,
            ),
            "url",
        ));
    }
    Err("federation: identity_token has no source configured".into())
}

/// Go `fileSource`: re-read on every call (rotating on-disk credentials).
pub(crate) fn file_source(path: String) -> IdentityTokenFn {
    Arc::new(move || {
        let path = path.clone();
        Box::pin(async move {
            let data = tokio::fs::read_to_string(&path)
                .await
                .map_err(|e| format!("read token file {path:?}: {e}"))?;
            let token = data.trim();
            if token.is_empty() {
                return Err(format!("token file {path:?} is empty"));
            }
            Ok(token.to_string())
        })
    })
}

/// Go `envSource`: resolved through the runtime env provider so the secret
/// chain (run secrets, credential helpers, Docker Desktop) applies.
pub(crate) fn env_source(name: String, env: Arc<dyn Provider>) -> IdentityTokenFn {
    Arc::new(move || {
        let (name, env) = (name.clone(), env.clone());
        Box::pin(async move {
            let v = env.get(&name).await.unwrap_or_default();
            let v = v.trim();
            if v.is_empty() {
                return Err(format!("environment variable {name:?} is not set or empty"));
            }
            Ok(v.to_string())
        })
    })
}

/// Go `commandSource`: runs argv on every call and returns trimmed stdout.
/// The child inherits the process env on purpose (gcloud / az rely on
/// ambient credentials); stderr is logged on success, folded into errors.
pub(crate) fn command_source(argv: Vec<String>) -> IdentityTokenFn {
    Arc::new(move || {
        let argv = argv.clone();
        Box::pin(async move {
            let Some(program) = argv.first() else {
                return Err("identity_token.command is empty".into());
            };
            let mut cmd = tokio::process::Command::new(program);
            cmd.args(&argv[1..]).kill_on_drop(true);
            let out = match tokio::time::timeout(TOKEN_COMMAND_TIMEOUT, cmd.output()).await {
                Ok(Ok(out)) => out,
                Ok(Err(e)) => return Err(format!("command {program:?} failed: {e}")),
                Err(_) => return Err(format!("command {program:?} failed: signal: killed")),
            };
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !out.status.success() {
                let status = match out.status.code() {
                    Some(c) => format!("exit status {c}"),
                    None => "signal: killed".to_string(),
                };
                if stderr.is_empty() {
                    return Err(format!("command {program:?} failed: {status}"));
                }
                return Err(format!("command {program:?} failed: {status}: {stderr}"));
            }
            if !stderr.is_empty() {
                tracing::warn!(command = %program, stderr = %stderr, "identity_token.command produced stderr");
            }
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if token.is_empty() {
                return Err(format!("command {program:?} produced no token on stdout"));
            }
            Ok(token)
        })
    })
}

/// Go `urlSource`: GETs a JWT from an HTTP(S) endpoint. URL and header
/// values support `${VAR}` expansion. Redirects are not followed (a custom
/// secret header would be re-sent to the new host), the body is capped at
/// [`MAX_TOKEN_RESPONSE_BYTES`], and errors quote the unexpanded URL so
/// expanded secrets never reach logs.
pub(crate) fn url_source(
    raw_url: String,
    headers: BTreeMap<String, String>,
    response_field: String,
    env: Arc<dyn Provider>,
) -> IdentityTokenFn {
    Arc::new(move || {
        let (raw_url, headers, field, env) = (
            raw_url.clone(),
            headers.clone(),
            response_field.clone(),
            env.clone(),
        );
        Box::pin(async move { fetch_token(&raw_url, &headers, &field, env.as_ref()).await })
    })
}

async fn fetch_token(
    raw_url: &str,
    headers: &BTreeMap<String, String>,
    response_field: &str,
    env: &dyn Provider,
) -> Result<String, String> {
    let expanded_url = environment::expand(raw_url, env)
        .await
        .map_err(|e| format!("expand identity_token.url: {e}"))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TOKEN_FETCH_TIMEOUT)
        .build()
        .map_err(|e| format!("build request for {raw_url:?}: {e}"))?;
    let url = reqwest::Url::parse(&expanded_url)
        .map_err(|e| format!("build request for {raw_url:?}: {e}"))?;
    let mut req = client.get(url);
    for (k, v) in headers {
        let expanded = environment::expand(v, env)
            .await
            .map_err(|e| format!("expand identity_token.headers[{k:?}]: {e}"))?;
        req = req.header(k.as_str(), expanded);
    }
    // Strip the URL from reqwest errors: it is the expanded form.
    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("fetch {raw_url:?}: {}", e.without_url()))?;

    // Read one byte beyond the cap to detect (and reject) an overflowing body
    // instead of passing a truncated one to the JSON parser.
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("read response from {raw_url:?}: {}", e.without_url()))?
    {
        let room = MAX_TOKEN_RESPONSE_BYTES + 1 - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() > MAX_TOKEN_RESPONSE_BYTES {
            return Err(format!(
                "fetch {raw_url:?}: response exceeded {MAX_TOKEN_RESPONSE_BYTES} bytes; check identity_token.url endpoint"
            ));
        }
    }
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!(
            "fetch {raw_url:?}: status {status}: {}",
            truncate_for_error(&body)
        ));
    }
    extract_token(&body, response_field, raw_url)
}

/// Go `truncateForError`: trimmed, at most 256 chars plus an ellipsis, never
/// split mid-codepoint.
pub(crate) fn truncate_for_error(body: &[u8]) -> String {
    const MAX_RUNES: usize = 256;
    let s = String::from_utf8_lossy(body);
    let s = s.trim();
    if s.chars().count() <= MAX_RUNES {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_RUNES).collect();
    out.push('…');
    out
}

/// Go `extractToken`: the trimmed body, or a named top-level JSON field.
pub(crate) fn extract_token(
    body: &[u8],
    response_field: &str,
    source_url: &str,
) -> Result<String, String> {
    if response_field.is_empty() {
        let token = String::from_utf8_lossy(body).trim().to_string();
        if token.is_empty() {
            return Err(format!("fetch {source_url:?}: empty response body"));
        }
        return Ok(token);
    }
    let parsed: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(body)
        .map_err(|e| format!("parse JSON response from {source_url:?}: {e}"))?;
    let raw = parsed.get(response_field).ok_or_else(|| {
        format!("fetch {source_url:?}: response is missing field {response_field:?}")
    })?;
    let token = raw
        .as_str()
        .ok_or_else(|| format!("fetch {source_url:?}: field {response_field:?} is not a string"))?
        .trim();
    if token.is_empty() {
        return Err(format!(
            "fetch {source_url:?}: field {response_field:?} is empty"
        ));
    }
    Ok(token.to_string())
}

#[cfg(test)]
#[path = "federation/tests.rs"]
mod tests;
