//! Port of `pkg/desktop/login.go`: the Docker Hub token docker-agent sends,
//! from the secrets engine, Docker Desktop's backend, or minted from the
//! stored access token; cached briefly, refused tokens remembered, and a
//! coalesced refresh nudge when Desktop serves a stale one.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ruagent_core::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::backend::client_backend;
use super::secrets_engine::{await_secrets_engine_token, secrets_engine_token};
use crate::hubauth;

/// Go `DockerHubInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerHubInfo {
    #[serde(rename = "id", default)]
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
}

/// Go `Source`: where the token came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    None,
    SecretsEngine,
    Desktop,
    Minted,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SecretsEngine => "docker desktop secrets engine",
            Self::Desktop => "docker desktop",
            Self::Minted => "minted from the stored access token",
        }
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Go `cacheTTL`.
const CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Cache {
    token: String,
    source: Source,
    account: DockerHubInfo,
    expires_at: Option<DateTime<Utc>>,
    stale_at: Option<Instant>,
    rejected: HashSet<String>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn with_cache<T>(f: impl FnOnce(&mut Cache) -> T) -> T {
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Cache::default))
}

/// Go `GetToken`.
pub async fn get_token(ctx: &Context) -> String {
    get_token_with_source(ctx).await.0
}

/// Go `GetTokenWithSource`: the secrets engine first, then Desktop and the
/// minted token, then a secrets-engine lookup that finished meanwhile.
pub async fn get_token_with_source(ctx: &Context) -> (String, Source) {
    if let Some((token, source, _)) = cached_with_account() {
        return (token, source);
    }
    let start = Instant::now();
    if let Some((token, _)) = secrets_engine_token().await {
        return (token, Source::SecretsEngine);
    }
    let (token, source, found) = fallback_token(ctx).await;
    if !found {
        if let Some((engine_token, _)) = await_secrets_engine_token(start).await {
            return (engine_token, Source::SecretsEngine);
        }
    }
    (token, source)
}

async fn fallback_token(ctx: &Context) -> (String, Source, bool) {
    let fetched = fetch_token().await;
    if let Ok(token) = &fetched {
        if usable(token) && remember(token, Source::Desktop) {
            return (token.clone(), Source::Desktop, true);
        }
    }
    log_unusable_token(&fetched);
    let token = fetched.unwrap_or_default();

    match hubauth::token::token(ctx).await {
        Ok(minted) if usable(&minted) && remember(&minted, Source::Minted) => {
            return (minted, Source::Minted, true)
        }
        Ok(_) => tracing::debug!("Could not mint a Docker token from the credential store"),
        Err(error) => {
            tracing::debug!(%error, "Could not mint a Docker token from the credential store")
        }
    }

    if token.is_empty() && !is_logged_in().await {
        return (String::new(), Source::None, false);
    }
    let fresh = force_token_refresh().await;
    if !fresh.is_empty() && remember(&fresh, Source::Desktop) {
        tracing::info!(fingerprint = %token_fingerprint(&fresh), "Recovered a fresh token from Docker Desktop");
        return (fresh, Source::Desktop, true);
    }
    if token.is_empty() || was_rejected(&token) {
        tracing::warn!("Token refresh failed, no token available");
        return (String::new(), Source::None, false);
    }
    tracing::warn!(fingerprint = %token_fingerprint(&token), expires_in = %expires_in(&token), "Token refresh failed, sending a token that expired or is about to");
    (token, Source::Desktop, false)
}

/// Go `InvalidateToken`: Docker refused `token`; forget it and never serve
/// it again (expired entries are pruned).
pub fn invalidate_token(token: &str) {
    if token.is_empty() {
        return;
    }
    with_cache(|c| {
        if c.token == token {
            c.token.clear();
            c.source = Source::None;
            c.account = DockerHubInfo::default();
            c.expires_at = None;
        }
        c.rejected.retain(|known| !hubauth::expiring(known));
        c.rejected.insert(token.to_owned());
    });
    hubauth::token::invalidate(token);
}

fn cached_with_account() -> Option<(String, Source, DockerHubInfo)> {
    with_cache(|c| {
        if c.token.is_empty() || c.rejected.contains(&c.token) {
            return None;
        }
        if !matches!(c.stale_at, Some(t) if Instant::now() < t) {
            return None;
        }
        let expiring = match c.expires_at {
            Some(e) => hubauth::expiring_at(e),
            None => hubauth::expiring(&c.token),
        };
        (!expiring).then(|| (c.token.clone(), c.source, c.account.clone()))
    })
}

fn usable(token: &str) -> bool {
    !token.is_empty() && !hubauth::expiring(token) && !was_rejected(token)
}

/// Go `wasRejected`.
pub(crate) fn was_rejected(token: &str) -> bool {
    with_cache(|c| c.rejected.contains(token))
}

fn remember(token: &str, source: Source) -> bool {
    remember_session(token, source, DockerHubInfo::default(), None)
}

/// Go `rememberSession`.
pub(crate) fn remember_session(
    token: &str,
    source: Source,
    account: DockerHubInfo,
    expires_at: Option<DateTime<Utc>>,
) -> bool {
    with_cache(|c| {
        if token.is_empty() || c.rejected.contains(token) {
            return false;
        }
        c.token = token.to_owned();
        c.source = source;
        c.account = account;
        c.expires_at = expires_at;
        c.stale_at = Some(Instant::now() + CACHE_TTL);
        true
    })
}

fn log_unusable_token(fetched: &Result<String, String>) {
    match fetched {
        Err(error) => tracing::warn!(%error, "Failed to fetch a token from Docker Desktop"),
        Ok(t) if t.is_empty() => tracing::warn!("Docker Desktop served an empty token"),
        Ok(t) if was_rejected(t) => {
            tracing::warn!(fingerprint = %token_fingerprint(t), "Docker Desktop served a token Docker refused")
        }
        Ok(t) => {
            let expires_at = hubauth::expiry(t)
                .map(|e| e.to_rfc3339())
                .unwrap_or_default();
            tracing::warn!(fingerprint = %token_fingerprint(t), expires_in = %expires_in(t), %expires_at, "Docker Desktop served a token that expired or is about to");
        }
    }
}

/// Go `tokenFingerprint`: the first 4 bytes of the SHA-256, in hex.
pub(crate) fn token_fingerprint(token: &str) -> String {
    let sum = Sha256::digest(token.as_bytes());
    sum[..4].iter().map(|b| format!("{b:02x}")).collect()
}

fn expires_in(token: &str) -> String {
    match hubauth::expiry(token) {
        Some(e) => format!("{}s", (e - Utc::now()).num_seconds()),
        None => "unknown".into(),
    }
}

/// Go `GetUserInfo`: the secrets engine account, else Desktop's registry
/// info, else the identity in the token.
pub async fn get_user_info(ctx: &Context) -> DockerHubInfo {
    if let Some(account) = secrets_engine_account().await {
        return account;
    }
    let info: DockerHubInfo = client_backend()
        .get("/registry/info")
        .await
        .unwrap_or_default();
    if !info.username.is_empty() {
        return info;
    }
    match hubauth::identity_from_token(&get_token(ctx).await) {
        Some(id) => DockerHubInfo {
            username: id.username,
            email: id.email,
        },
        None => info,
    }
}

async fn secrets_engine_account() -> Option<DockerHubInfo> {
    if let Some((_, source, account)) = cached_with_account() {
        return (source == Source::SecretsEngine).then_some(account);
    }
    secrets_engine_token().await.map(|(_, account)| account)
}

async fn fetch_token() -> Result<String, String> {
    client_backend().get::<String>("/registry/token").await
}

async fn is_logged_in() -> bool {
    client_backend()
        .get::<bool>("/registry/is-logged-in")
        .await
        .unwrap_or(false)
}

const REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const REFRESH_FAILURE_BACKOFF: Duration = Duration::from_secs(120);
const REFRESH_BUDGET: Duration = Duration::from_secs(10);
const REFRESH_POLL: Duration = Duration::from_millis(500);

#[derive(Default)]
struct RefreshState {
    next_attempt: Option<Instant>,
    inflight: Option<watch::Receiver<bool>>,
    result: String,
}

static REFRESH: Mutex<Option<RefreshState>> = Mutex::new(None);

fn with_refresh<T>(f: impl FnOnce(&mut RefreshState) -> T) -> T {
    let mut guard = REFRESH.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(RefreshState::default))
}

/// Go `forceTokenRefresh`: nudges Desktop to refresh and polls for a usable
/// token; concurrent callers share one attempt, and attempts are spaced
/// out (longer after a failure).
async fn force_token_refresh() -> String {
    enum Step {
        Wait(watch::Receiver<bool>),
        Cached(String),
        Start(watch::Sender<bool>, watch::Receiver<bool>),
    }
    let step = with_refresh(|r| {
        if let Some(rx) = &r.inflight {
            return Step::Wait(rx.clone());
        }
        if r.next_attempt.is_some_and(|t| Instant::now() < t) {
            return Step::Cached(r.result.clone());
        }
        let (tx, rx) = watch::channel(false);
        r.inflight = Some(rx.clone());
        Step::Start(tx, rx)
    });
    let mut rx = match step {
        Step::Wait(rx) => rx,
        Step::Cached(token) => return if usable(&token) { token } else { String::new() },
        Step::Start(tx, rx) => {
            tokio::spawn(async move {
                let token = tokio::time::timeout(REFRESH_BUDGET, run_token_refresh())
                    .await
                    .unwrap_or_else(|_| {
                        tracing::warn!("Docker Desktop did not deliver a fresh token in time");
                        String::new()
                    });
                with_refresh(|r| {
                    let backoff = if token.is_empty() {
                        REFRESH_FAILURE_BACKOFF
                    } else {
                        REFRESH_COOLDOWN
                    };
                    r.result = token;
                    r.next_attempt = Some(Instant::now() + backoff);
                    r.inflight = None;
                });
                let _ = tx.send(true);
            });
            rx
        }
    };
    let _ = rx.wait_for(|d| *d).await;
    with_refresh(|r| r.result.clone())
}

async fn run_token_refresh() -> String {
    tracing::warn!("Forcing a Docker Desktop token refresh");
    if let Err(error) = client_backend()
        .post("/registry/credstore-updated", REFRESH_BUDGET / 3)
        .await
    {
        tracing::warn!(%error, "Failed to trigger Docker Desktop token refresh");
        return String::new();
    }
    loop {
        if let Ok(token) = fetch_token().await {
            if usable(&token) {
                return token;
            }
        }
        tokio::time::sleep(REFRESH_POLL).await;
    }
}

/// Test seam: forgets cached and refused tokens and the refresh state.
#[doc(hidden)]
pub fn reset_for_test() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *REFRESH.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The Docker Desktop identity behind the `environment` and `useragent`
/// seams (`DesktopInfo`, `DesktopVersion`, `DesktopUuid`). Not installed
/// by default; the binary opts in.
#[derive(Debug, Clone, Copy, Default)]
pub struct Desktop;

#[async_trait::async_trait]
impl crate::environment::DesktopInfo for Desktop {
    async fn email(&self, ctx: &Context) -> String {
        get_user_info(ctx).await.email
    }
    async fn username(&self, ctx: &Context) -> String {
        get_user_info(ctx).await.username
    }
    async fn token(&self, ctx: &Context) -> String {
        get_token(ctx).await
    }
}

#[async_trait::async_trait]
impl crate::useragent::DesktopVersion for Desktop {
    async fn get_version(&self, _ctx: &Context) -> String {
        super::backend::get_version().await
    }
}
