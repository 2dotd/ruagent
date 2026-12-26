//! Hub token exchange — ports `docker-agent/pkg/hubauth/exchange.go`.
//!
//! Trades the personal access token `docker login` leaves in the credential
//! store for a short-lived Docker Hub token. The PAT never leaves this process
//! except in the exchange request: the endpoint is pinned to an HTTPS
//! `docker.com` host, redirects are not followed (a redirect would resend the
//! PAT to another host), and account passwords are never sent.
//!
//! The `Token()` singleflight orchestration that calls [`exchange_with_retry`]
//! lives in `token.rs` (slice 2b).
//!
//! Slice 2a ports the exchange machinery ahead of its only caller, so the
//! not-yet-wired functions carry a module-wide `dead_code` allow (removed when
//! `token.rs` lands in 2b).

#![allow(dead_code)]

use std::time::Duration;

use futures::StreamExt;
use rand::Rng;
use reqwest::header::{CONTENT_TYPE, DATE, RETRY_AFTER, USER_AGENT};
use reqwest::redirect::Policy;
use ruagent_core::Context;
use ruagent_support::version::{APP_NAME, VERSION};

use crate::hubauth::clock::{learn_clock_skew, now};
use crate::hubauth::expiry::{parse_claims, renew_at};
use crate::hubauth::HubError;

/// Docker Hub's token exchange endpoint: the same one `docker login` uses.
const DEFAULT_LOGIN_ENDPOINT: &str = "https://hub.docker.com/v2/users/login";

/// Overrides the exchange endpoint (for staging). Restricted to HTTPS Docker
/// hosts so it cannot be used to harvest the PAT.
const ENV_LOGIN_URL: &str = "DOCKER_AGENT_HUB_LOGIN_URL";

/// Opts out of minting entirely, for users who would rather ruagent didn't use
/// their stored access token.
pub(crate) const ENV_NO_EXCHANGE: &str = "DOCKER_AGENT_NO_TOKEN_EXCHANGE";

/// The claim a token must carry to be worth caching: a response that isn't a
/// Docker-issued Hub token means we're not talking to Docker.
const EXPECTED_AUDIENCE: &str = "https://hub.docker.com";

/// Bounds how often a single mint retries a transient failure.
const MAX_ATTEMPTS: u32 = 3;

/// The longest server-requested delay we sit through; past that we give up and
/// let the caller's cooldown handle it.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(3);

/// The Docker services that issue tokens for Hub.
const TRUSTED_ISSUERS: [&str; 2] = ["https://api.docker.com/", "https://login.docker.com/"];

/// Cap on the exchange response body we decode (Go `io.LimitReader(1<<20)`).
const MAX_BODY: usize = 1 << 20;

/// One exchange attempt's failure plus the server's requested delay, so the
/// retry loop can honour `Retry-After` without stuffing it into [`HubError`].
struct ExchangeError {
    error: HubError,
    retry_after: Duration,
}

// --- Test seams (Go `loginEndpoint`, `lookupCredentials` package vars) ---
//
// Tests must neither read the developer's credential store nor reach the real
// Hub, so both are overridable; every setter returns a restore closure and the
// caller must hold `test_lock` (see `mod.rs`).

/// Go `loginEndpoint` / `lookupCredentials`: settable overrides for tests,
/// which must neither read the developer's credential store nor reach the real
/// Hub. Every setter returns a restore closure (Go's `restore func()`); callers
/// hold `test_lock` so parallel cases serialise like Go's sequential runs.
#[cfg(test)]
pub(crate) mod seams {
    use std::sync::{Arc, RwLock};

    use crate::hubauth::credentials::docker_config_credentials;
    use crate::hubauth::HubError;

    type Lookup = Arc<dyn Fn() -> Result<(String, String), HubError> + Send + Sync>;

    static LOGIN_ENDPOINT: RwLock<Option<String>> = RwLock::new(None);
    static LOOKUP_CREDENTIALS: RwLock<Option<Lookup>> = RwLock::new(None);

    /// Points the exchange at `url` (a local test server, bypassing the
    /// HTTPS/docker.com pin); the returned closure restores the previous value.
    pub(crate) fn set_login_endpoint(url: impl Into<String>) -> Box<dyn Fn() + Send + Sync> {
        let previous = LOGIN_ENDPOINT
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .replace(url.into());
        Box::new(move || {
            *LOGIN_ENDPOINT.write().unwrap_or_else(|e| e.into_inner()) = previous.clone();
        })
    }

    /// Reads the active login endpoint: the test override, else the env-resolved
    /// production endpoint.
    pub(crate) fn login_endpoint() -> String {
        LOGIN_ENDPOINT
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(super::resolve_login_endpoint)
    }

    /// Installs a credential-lookup override; returns a closure restoring the
    /// previous one.
    pub(crate) fn set_lookup_credentials(
        f: impl Fn() -> Result<(String, String), HubError> + Send + Sync + 'static,
    ) -> Box<dyn Fn() + Send + Sync> {
        let previous = LOOKUP_CREDENTIALS
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .replace(Arc::new(f));
        Box::new(move || {
            *LOOKUP_CREDENTIALS.write().unwrap_or_else(|e| e.into_inner()) = previous.clone();
        })
    }

    /// Reads the active credential lookup: the test override, else the Docker
    /// CLI config.
    pub(crate) fn lookup_credentials() -> Result<(String, String), HubError> {
        let lookup = LOOKUP_CREDENTIALS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match lookup {
            Some(f) => f(),
            None => docker_config_credentials(),
        }
    }

    /// Go `resetState`'s captured-and-restore cleanup: return both overrides
    /// to "unset".
    pub(crate) fn clear_overrides() {
        *LOGIN_ENDPOINT.write().unwrap_or_else(|e| e.into_inner()) = None;
        *LOOKUP_CREDENTIALS.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(not(test))]
pub(crate) mod seams {
    use crate::hubauth::credentials::docker_config_credentials;
    use crate::hubauth::HubError;

    /// Production login endpoint: resolved from the environment each call.
    pub(crate) fn login_endpoint() -> String {
        super::resolve_login_endpoint()
    }

    /// Production credential lookup: the Docker CLI config.
    pub(crate) fn lookup_credentials() -> Result<(String, String), HubError> {
        docker_config_credentials()
    }
}

// --- Endpoint resolution ---

/// Resolves the exchange endpoint from the environment. An override is honoured
/// only when it is an HTTPS `docker.com` URL, so a hostile env cannot point the
/// exchange at a host that would harvest the PAT.
fn resolve_login_endpoint() -> String {
    let override_url = std::env::var(ENV_LOGIN_URL).unwrap_or_default();
    if override_url.is_empty() {
        return DEFAULT_LOGIN_ENDPOINT.to_string();
    }
    let valid = url::Url::parse(&override_url).is_ok_and(|u| {
        u.scheme() == "https" && is_docker_host(u.host_str().unwrap_or(""))
    });
    if valid {
        override_url
    } else {
        tracing::warn!(
            target: "hubauth",
            url = %override_url,
            "Ignoring {}: not an HTTPS docker.com URL", ENV_LOGIN_URL
        );
        DEFAULT_LOGIN_ENDPOINT.to_string()
    }
}

/// Whether `host` is Docker Hub itself or a subdomain of it.
fn is_docker_host(host: &str) -> bool {
    let host = host.to_lowercase();
    host == "docker.com" || host.ends_with(".docker.com")
}

/// Reports whether the token exchange targets a Docker Hub staging host.
pub fn staging() -> bool {
    is_staging_endpoint(&seams::login_endpoint())
}

/// Reports whether `endpoint`'s host is a `*-stage` Docker host.
fn is_staging_endpoint(endpoint: &str) -> bool {
    let Ok(u) = url::Url::parse(endpoint) else {
        return false;
    };
    let host = u.host_str().unwrap_or("");
    if !is_docker_host(host) {
        return false;
    }
    // The first label of the (already lowercased) host carries the stage tag.
    let label = host.split('.').next().unwrap_or("");
    label.ends_with("-stage")
}

/// Whether token exchange is opted out via [`ENV_NO_EXCHANGE`]. Unset, `0` and
/// `false` (any case) leave it enabled; anything else disables it.
pub(crate) fn exchange_disabled() -> bool {
    !matches!(
        std::env::var(ENV_NO_EXCHANGE)
            .unwrap_or_default()
            .to_lowercase()
            .as_str(),
        "" | "0" | "false"
    )
}

// --- Retry / exchange ---

/// Trades the PAT for a token, retrying transient failures within the caller's
/// budget. Returns the first error when it isn't retryable, when the attempt
/// budget is exhausted, or when the server asked us to stay away.
pub(crate) async fn exchange_with_retry(
    ctx: &Context,
    username: &str,
    secret: &str,
) -> Result<String, HubError> {
    let mut attempt = 1;
    loop {
        match exchange(ctx, username, secret).await {
            Ok(token) => return Ok(token),
            Err(failure) => {
                if !failure.error.is_transient() || attempt == MAX_ATTEMPTS {
                    return Err(failure.error);
                }
                let delay = retry_delay(attempt, failure.retry_after);
                if delay.is_zero() {
                    return Err(failure.error);
                }
                tracing::debug!(
                    target: "hubauth",
                    in_ms = delay.as_millis() as u64,
                    error = %failure.error,
                    "Retrying the Docker token exchange"
                );
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = ctx.cancelled() => return Err(failure.error),
                }
                attempt += 1;
            }
        }
    }
}

/// How long to wait before the next attempt, or zero to give up (a server
/// asking for more than [`MAX_RETRY_AFTER`] wants us gone).
fn retry_delay(attempt: u32, retry_after: Duration) -> Duration {
    if retry_after > Duration::ZERO {
        if retry_after > MAX_RETRY_AFTER {
            return Duration::ZERO;
        }
        return retry_after;
    }
    // Exponential with jitter, so concurrent processes don't retry in lockstep.
    let base = Duration::from_millis((1u64 << attempt) * 100);
    let half_ms = u64::try_from(base.as_millis() / 2).unwrap_or(0);
    let jitter = Duration::from_millis(rand::thread_rng().gen_range(0..=half_ms.max(1)));
    base + jitter
}

/// Performs one token exchange. Returns the server's requested delay alongside
/// the error when the failure is worth retrying.
async fn exchange(
    ctx: &Context,
    username: &str,
    secret: &str,
) -> Result<String, ExchangeError> {
    let body = serde_json::json!({ "username": username, "password": secret }).to_string();
    let request = client()
        .post(seams::login_endpoint())
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, format!("{APP_NAME}/{VERSION}"))
        .body(body);

    let response = tokio::select! {
        sent = request.send() => sent.map_err(|e| give_up(HubError::transient_cause(e.to_string())))?,
        _ = ctx.cancelled() => return Err(give_up(HubError::transient_cause("context canceled"))),
    };

    let status = response.status().as_u16();
    let retry_after_header = header(response.headers(), RETRY_AFTER);
    let date_header = header(response.headers(), DATE);

    if status != 200 {
        let retry_after = retry_after_from(retry_after_header.as_deref(), date_header.as_deref());
        return Err(ExchangeError {
            error: status_error(status),
            retry_after,
        });
    }

    // Hub's clock is authoritative for the tokens it issues, and only a token
    // response proves we reached Hub: an error page from a TLS-terminating
    // proxy must not shift this process's idea of the time.
    learn_clock_skew(date_header.as_deref());

    let token = decode_token(response).await?;
    validate(&token).map_err(give_up)?;
    Ok(token)
}

/// Decodes the `{ "token": ... }` response body, capped at [`MAX_BODY`].
async fn decode_token(response: reqwest::Response) -> Result<String, ExchangeError> {
    let mut body = Vec::new();
    let mut stream = std::pin::pin!(response.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| decode_error(e.to_string()))?;
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BODY {
            return Err(decode_error("token exchange response too large".to_string()));
        }
    }
    #[derive(serde::Deserialize)]
    struct Parsed {
        token: String,
    }
    let parsed: Parsed =
        serde_json::from_slice(&body).map_err(|e| decode_error(e.to_string()))?;
    Ok(parsed.token)
}

fn decode_error(cause: String) -> ExchangeError {
    ExchangeError {
        error: HubError::other(format!("decoding token exchange response: {cause}")),
        retry_after: Duration::ZERO,
    }
}

fn give_up(error: HubError) -> ExchangeError {
    ExchangeError {
        error,
        retry_after: Duration::ZERO,
    }
}

/// Classifies an unsuccessful exchange.
fn status_error(status: u16) -> HubError {
    match status {
        401 | 403 => HubError::rejected(status),
        429 | 500..=599 => HubError::transient(status),
        _ => HubError::other(format!("exchanging access token: HTTP {status}")),
    }
}

/// Reads the `Retry-After` header, in either of its two forms. The date form is
/// resolved against the response's own `Date` header: that date is expressed in
/// the sender's clock, which this response may be the first thing to tell us
/// about.
fn retry_after_from(retry_after: Option<&str>, date: Option<&str>) -> Duration {
    let Some(value) = retry_after.map(str::trim).filter(|v| !v.is_empty()) else {
        return Duration::ZERO;
    };
    // Seconds form: a negative delay clamps to zero (Go `max(seconds, 0)`).
    if let Ok(secs) = value.parse::<f64>() {
        if secs.is_finite() && secs > 0.0 {
            return Duration::from_secs_f64(secs);
        }
        return Duration::ZERO;
    }
    // Date form: only meaningful next to the clock it was written by.
    if let Ok(when) = httpdate::parse_http_date(value) {
        let when = chrono::DateTime::<chrono::Utc>::from(when);
        let delta = when - sent_at(date);
        return delta.to_std().unwrap_or(Duration::ZERO);
    }
    Duration::ZERO
}

/// When the response was sent, as its sender saw it, falling back to our own
/// corrected clock when it said nothing.
fn sent_at(date: Option<&str>) -> chrono::DateTime<chrono::Utc> {
    date.and_then(|d| httpdate::parse_http_date(d).ok())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or_else(now)
}

/// Rejects an exchange result we shouldn't cache: an empty token, one that
/// isn't a Docker-issued Hub token, or one already due for renewal (accepting
/// it would exchange the PAT again on the very next call).
pub(crate) fn validate(token: &str) -> Result<(), HubError> {
    if token.is_empty() {
        return Err(HubError::other("token exchange returned no token"));
    }
    let Some(claims) = parse_claims(token) else {
        return Err(HubError::other(
            "token exchange returned an unreadable token",
        ));
    };

    let issuer = claims.get("iss").and_then(|v| v.as_str()).unwrap_or("");
    if !TRUSTED_ISSUERS.contains(&issuer) {
        return Err(HubError::other(format!(
            "token exchange returned a token from an unexpected issuer {issuer:?}"
        )));
    }

    // Go's GetAudience accepts a string or an array of strings.
    let audience: Vec<String> = match claims.get("aud") {
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if !audience.iter().any(|a| a == EXPECTED_AUDIENCE) {
        return Err(HubError::other(format!(
            "token exchange returned a token for an unexpected audience {audience:?}"
        )));
    }

    if now() >= renew_at(token) {
        return Err(HubError::other(
            "token exchange returned a token too close to expiry",
        ));
    }
    Ok(())
}

/// Reads a single header value as a string, if present and valid UTF-8.
fn header(map: &reqwest::header::HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    map.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// The no-redirect client for the PAT exchange. A redirect would resend the PAT
/// to another host, so redirects are not followed (Go's `http.ErrUseLastResponse`
/// surfaces the redirect response itself, which [`exchange`] then rejects as a
/// non-200).
fn client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(Policy::none())
                .build()
                .expect("reqwest client builds with rustls")
        })
        .clone()
}

#[cfg(test)]
mod tests {
    #![allow(
        // The hubauth test lock is a std Mutex held across awaits on purpose:
        // it serializes cases that mutate process-global state (Go runs a
        // package's tests sequentially), and each #[tokio::test] runs on its
        // own thread, so a blocked locker never stalls the holder.
        clippy::await_holding_lock
    )]
    use super::*;
    use crate::hubauth::expiry::EXPIRY_LEEWAY;
    use crate::hubauth::test_helpers::{
        install_fake_hub, install_in_memory_hub, install_secret, long_lived, make_token,
        new_server, reset_state, HubReply, HubRequest, TEST_TOKEN,
    };
    use crate::hubauth::test_lock::lock;
    use crate::hubauth::token::token;
    use chrono::Utc;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::SystemTime;

    fn http_date(at: chrono::DateTime<chrono::Utc>) -> String {
        httpdate::fmt_http_date(SystemTime::from(at))
    }

    fn seconds(d: Duration) -> i64 {
        d.as_secs() as i64
    }

    // Ports Go TestRetryAfterFrom.
    #[test]
    fn retry_after_from_header() {
        // No header, empty, negative and nonsense all read as zero.
        assert_eq!(retry_after_from(None, None), Duration::ZERO);
        assert_eq!(retry_after_from(Some(""), None), Duration::ZERO);
        assert_eq!(
            seconds(retry_after_from(Some("2"), None)),
            2,
            "seconds form"
        );
        assert_eq!(
            seconds(retry_after_from(Some("-2"), None)),
            0,
            "a negative delay clamps to zero"
        );
        assert_eq!(
            seconds(retry_after_from(Some("nonsense"), None)),
            0,
            "neither seconds nor a date"
        );

        // The date form, resolved against our own clock when no Date is sent.
        let date = http_date(chrono::Utc::now() + chrono::Duration::seconds(90));
        let delta = seconds(retry_after_from(Some(&date), None));
        assert!((delta - 90).abs() <= 2, "date form ~90s, got {delta}");

        // A date is only meaningful next to the clock it was written by: an hour
        // of difference between the server and this machine must not turn a
        // 90-second delay into a whole hour, nor into none at all.
        for offset in [chrono::Duration::hours(1), chrono::Duration::hours(-1)] {
            let server_now = chrono::Utc::now() + offset;
            let date_header = http_date(server_now);
            let retry_header = http_date(server_now + chrono::Duration::seconds(90));
            let delta = seconds(retry_after_from(Some(&retry_header), Some(&date_header)));
            assert!(
                (delta - 90).abs() <= 2,
                "server clock offset {offset}: expected ~90s, got {delta}"
            );
        }
    }

    // Ports Go TestLoginEndpointOverride (5 cases).
    #[test]
    fn login_endpoint_override() {
        let _guard = lock();
        let cases = [
            ("", DEFAULT_LOGIN_ENDPOINT),
            (
                "https://HUB-STAGE.DOCKER.COM/v2/users/login",
                "https://HUB-STAGE.DOCKER.COM/v2/users/login",
            ),
            (
                "https://hub-stage.docker.com/v2/users/login",
                "https://hub-stage.docker.com/v2/users/login",
            ),
            ("https://evil.example.com/login", DEFAULT_LOGIN_ENDPOINT),
            (
                "http://hub.docker.com/v2/users/login",
                DEFAULT_LOGIN_ENDPOINT,
            ),
        ];
        // Save and restore the env var around the whole table (RAII-safe: the
        // guard holds the lock, so no other hubauth test races on the env).
        let saved = std::env::var(ENV_LOGIN_URL).ok();
        for (url, want) in cases {
            if url.is_empty() {
                std::env::remove_var(ENV_LOGIN_URL);
            } else {
                std::env::set_var(ENV_LOGIN_URL, url);
            }
            assert_eq!(resolve_login_endpoint(), want, "env {url:?}");
        }
        match saved {
            Some(value) => std::env::set_var(ENV_LOGIN_URL, value),
            None => std::env::remove_var(ENV_LOGIN_URL),
        }
    }

    // Ports Go TestIsStagingEndpoint (12 cases).
    #[test]
    fn is_staging_endpoint_cases() {
        let cases = [
            (DEFAULT_LOGIN_ENDPOINT, false),
            ("https://hub-stage.docker.com/v2/users/login", true),
            ("https://login-stage.docker.com/v2/users/login", true),
            ("https://HUB-STAGE.docker.com/v2/users/login", true),
            ("https://HuB-StAgE.DoCkEr.CoM/v2/users/login", true),
            ("https://HUB.DOCKER.COM/v2/users/login", false),
            ("https://HUB-STAGE.DOCKER.COM.evil.example/login", false),
            ("https://hub.docker.com/hub-stage/v2/users/login", false),
            ("https://hub-stage.example.com/v2/users/login", false),
            ("https://hub-stage.docker.com.example.com/login", false),
            ("http://127.0.0.1:1234/v2/users/login", false),
            ("://not a url", false),
        ];
        for (endpoint, want) in cases {
            assert_eq!(is_staging_endpoint(endpoint), want, "endpoint {endpoint}");
        }
    }

    // Ports Go TestExchangeRejectsUnusableTokens (5 subtests).
    #[tokio::test]
    async fn exchange_rejects_unusable_tokens() {
        let _guard = lock();
        let later = Utc::now() + chrono::Duration::seconds(3600);
        let leeway_half = chrono::Duration::seconds(
            i64::try_from((EXPIRY_LEEWAY / 2).as_secs()).expect("leeway fits in seconds"),
        );
        let cases = [
            ("no token", String::new(), "no token"),
            ("not a JWT", "not-a-jwt".to_string(), "unreadable"),
            (
                "unexpected issuer",
                make_token(later, |claims| {
                    claims.insert(
                        "iss".to_string(),
                        json!("https://evil.example.com/"),
                    );
                }),
                "unexpected issuer",
            ),
            (
                "unexpected audience",
                make_token(later, |claims| {
                    claims.insert(
                        "aud".to_string(),
                        json!(["https://evil.example.com"]),
                    );
                }),
                "unexpected audience",
            ),
            (
                "too close to expiry",
                make_token(Utc::now() + leeway_half, |_| {}),
                "too close to expiry",
            ),
        ];
        for (name, served, want) in cases {
            let _hub = install_fake_hub(&served);
            install_secret(TEST_TOKEN);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.to_string().contains(want), "case {name:?}: {err}");
        }
    }

    // Ports Go TestExchangeRetriesTransientFailures (5 subtests).
    #[tokio::test]
    async fn exchange_retries_transient_failures() {
        let _guard = lock();

        // retries a server error
        {
            let attempts = Arc::new(AtomicUsize::new(0));
            let minted = long_lived();
            let _reset = reset_state();
            let server = {
                let attempts = Arc::clone(&attempts);
                let minted_for_handler = minted.clone();
                new_server(move |_req: HubRequest| {
                    let attempts = Arc::clone(&attempts);
                    let minted = minted_for_handler.clone();
                    if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                        HubReply {
                            status: 502,
                            headers: Vec::new(),
                            body: "boom".to_string(),
                        }
                    } else {
                        HubReply::token(&minted)
                    }
                })
            };
            let _restore = seams::set_login_endpoint(server.url.clone());
            install_secret(TEST_TOKEN);

            let got = token(&Context::background()).await.expect("no error");
            assert_eq!(got, minted);
            assert_eq!(attempts.load(Ordering::Relaxed), 2);
        }

        // gives up after maxAttempts
        {
            let hub = install_in_memory_hub(&long_lived());
            install_secret(TEST_TOKEN);
            hub.fail(500, &[]);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_transient(), "{err}");
            assert_eq!(hub.received().len(), MAX_ATTEMPTS as usize);
        }

        // does not retry a refusal
        {
            let hub = install_in_memory_hub(&long_lived());
            install_secret(TEST_TOKEN);
            hub.fail(403, &[]);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_rejected(), "{err}");
            assert_eq!(hub.received().len(), 1);
        }

        // honours a short Retry-After
        {
            let hub = install_in_memory_hub(&long_lived());
            install_secret(TEST_TOKEN);
            hub.fail(429, &[("Retry-After", "0")]);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_transient(), "{err}");
            assert_eq!(hub.received().len(), MAX_ATTEMPTS as usize);
        }

        // gives up on a long Retry-After
        {
            let hub = install_in_memory_hub(&long_lived());
            install_secret(TEST_TOKEN);
            hub.fail(429, &[("Retry-After", "600")]);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_transient(), "{err}");
            assert_eq!(hub.received().len(), 1, "the server asked us to stay away");
        }
    }

    // Ports Go TestExchangeDoesNotFollowRedirects.
    #[tokio::test]
    async fn exchange_does_not_follow_redirects() {
        let _guard = lock();
        let leaked = Arc::new(AtomicBool::new(false));

        let target = {
            let leaked = Arc::clone(&leaked);
            new_server(move |_req: HubRequest| {
                let leaked = Arc::clone(&leaked);
                leaked.store(true, Ordering::Relaxed);
                HubReply::token(&long_lived())
            })
        };
        let login = {
            let target_url = target.url.clone();
            new_server(move |_req: HubRequest| HubReply {
                status: 307,
                headers: vec![("Location".to_string(), target_url.clone())],
                body: String::new(),
            })
        };
        let _reset = reset_state();
        let _restore = seams::set_login_endpoint(login.url.clone());
        install_secret(TEST_TOKEN);

        let err = token(&Context::background()).await.unwrap_err();
        assert!(
            !leaked.load(Ordering::Relaxed),
            "the access token must not reach the redirect target: {err}"
        );
    }
}
