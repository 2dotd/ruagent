//! Port of `pkg/desktop/secrets_engine.go`: the Docker Hub session read from
//! the Docker Desktop secrets engine, shared between concurrent callers,
//! with a cooldown after a failure so a dead engine costs one lookup.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tokio::sync::watch;

use super::login::{remember_session, token_fingerprint, was_rejected, DockerHubInfo, Source};
use super::secrets_client::{
    desktop_socket_path, get_default_session, ConnectError, ConnectReason, Engine, EngineError,
    SocketClient, UserSession, DOCKER_HUB_AUTH, DOCKER_HUB_AUTH_METADATA, DOCKER_HUB_STAGING_AUTH,
    DOCKER_HUB_STAGING_AUTH_METADATA,
};
use crate::hubauth;

/// Go `secretsEngineBudget`: how long callers wait for a lookup.
const BUDGET: Duration = Duration::from_secs(5);
const PING_BUDGET: Duration = Duration::from_secs(1);
/// Approval can need a user prompt.
const AUTHORIZE_BUDGET: Duration = Duration::from_secs(60);
const COOLDOWN: Duration = Duration::from_secs(30);

const ERR_COOLING_DOWN: &str = "secrets engine lookup failed recently, not retrying yet";
const ERR_SLOW: &str = "secrets engine did not answer in time";

type LookupResult = (UserSession, Option<EngineError>, Instant);

struct Lookup {
    deadline: Instant,
    result: Mutex<Option<LookupResult>>,
    done: watch::Sender<bool>,
}

impl Lookup {
    fn result(&self) -> Option<LookupResult> {
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Waits until the lookup ends or `until`; `None` on timeout.
    async fn wait(&self, until: Option<Instant>) -> Option<LookupResult> {
        let mut rx = self.done.subscribe();
        let wait = rx.wait_for(|d| *d);
        match until {
            Some(t) => {
                let _ =
                    tokio::time::timeout(t.saturating_duration_since(Instant::now()), wait).await;
            }
            None => {
                let _ = wait.await;
            }
        }
        self.result()
    }
}

#[derive(Default)]
struct State {
    authorized: bool,
    authorized_until: Option<DateTime<Utc>>,
    next_attempt: Option<Instant>,
    reported: bool,
    inflight: Option<Arc<Lookup>>,
    last: Option<Arc<Lookup>>,
    last_found: Option<Arc<Lookup>>,
    last_err: Option<EngineError>,
}

/// Go `secretsEngine`.
pub struct SecretsEngine {
    engine: Arc<dyn Engine>,
    socket_path: String,
    staging: bool,
    state: Mutex<State>,
}

impl SecretsEngine {
    pub fn new(engine: Arc<dyn Engine>, socket_path: impl Into<String>, staging: bool) -> Self {
        Self {
            engine,
            socket_path: socket_path.into(),
            staging,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn auth_patterns(&self) -> Vec<String> {
        if self.staging {
            vec![
                DOCKER_HUB_STAGING_AUTH.into(),
                DOCKER_HUB_STAGING_AUTH_METADATA.into(),
            ]
        } else {
            vec![DOCKER_HUB_AUTH.into(), DOCKER_HUB_AUTH_METADATA.into()]
        }
    }

    /// Go `fetch`: joins (or starts) the shared lookup and waits for it
    /// within its budget.
    pub(crate) async fn fetch(self: &Arc<Self>) -> (UserSession, Option<EngineError>) {
        let lookup = match self.join() {
            Ok(l) => l,
            Err(e) => return (UserSession::default(), Some(e)),
        };
        match lookup.wait(Some(lookup.deadline)).await {
            Some((s, e, _)) => (s, e),
            None => (
                UserSession::default(),
                Some(EngineError::Other(ERR_SLOW.into())),
            ),
        }
    }

    fn join(self: &Arc<Self>) -> Result<Arc<Lookup>, EngineError> {
        let mut st = self.state();
        if let Some(l) = &st.inflight {
            return Ok(l.clone());
        }
        if st.next_attempt.is_some_and(|t| Instant::now() < t) {
            return Err(EngineError::Other(ERR_COOLING_DOWN.into()));
        }
        let (done, _) = watch::channel(false);
        let lookup = Arc::new(Lookup {
            deadline: Instant::now() + BUDGET,
            result: Mutex::new(None),
            done,
        });
        st.inflight = Some(lookup.clone());
        let this = self.clone();
        let l = lookup.clone();
        tokio::spawn(async move { this.run(l).await });
        Ok(lookup)
    }

    async fn run(&self, lookup: Arc<Lookup>) {
        let (session, err) = match self.session().await {
            Ok(s) => (s, None),
            Err(e) => {
                self.log_error(&e);
                (UserSession::default(), Some(e))
            }
        };
        let mut st = self.state();
        if err.is_some() {
            st.next_attempt = Some(Instant::now() + COOLDOWN);
        } else {
            st.reported = false;
        }
        st.last_err = err.clone();
        st.inflight = None;
        *lookup.result.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((session.clone(), err.clone(), Instant::now()));
        st.last = Some(lookup.clone());
        if err.is_none() {
            st.last_found = session_usable(&session).then(|| lookup.clone());
        }
        drop(st);
        let _ = lookup.done.send(true);
    }

    /// Go `awaitPending`: a lookup that ended (or is running) since `since`.
    pub(crate) async fn await_pending(
        &self,
        since: Instant,
    ) -> Option<(UserSession, Option<EngineError>)> {
        let lookup = {
            let st = self.state();
            let finished_since = |l: &Arc<Lookup>| l.result().is_some_and(|(_, _, at)| at >= since);
            match (&st.last_found, &st.inflight, &st.last) {
                (Some(f), _, _)
                    if finished_since(f)
                        && f.result().is_some_and(|(s, _, _)| session_usable(&s)) =>
                {
                    Some(f.clone())
                }
                (_, Some(i), _) => Some(i.clone()),
                (_, None, Some(l)) if finished_since(l) => Some(l.clone()),
                _ => None,
            }
        }?;
        let (s, e, _) = lookup.wait(None).await?;
        Some((s, e))
    }

    /// Go `lastError`.
    pub fn last_error(&self) -> Option<EngineError> {
        let st = self.state();
        if st.inflight.is_some() {
            return Some(EngineError::Other(ERR_SLOW.into()));
        }
        st.last_err.clone()
    }

    async fn session(&self) -> Result<UserSession, EngineError> {
        self.authorize().await?;
        match get_default_session(self.engine.as_ref(), self.staging, BUDGET).await {
            Ok(s) => Ok(s),
            Err(EngineError::NoSession(_)) => Ok(UserSession::default()),
            Err(e) => Err(e),
        }
    }

    /// Go `authorize`: the approval is cached until it expires.
    async fn authorize(&self) -> Result<(), EngineError> {
        {
            let mut st = self.state();
            if st.authorized && !matches!(st.authorized_until, Some(u) if Utc::now() >= u) {
                return Ok(());
            }
            st.authorized = false;
            st.authorized_until = None;
        }
        self.ping().await?;
        let resp = self
            .engine
            .authorize(&self.auth_patterns(), AUTHORIZE_BUDGET)
            .await
            .and_then(|r| {
                if r.allow {
                    Ok(r)
                } else {
                    Err(EngineError::AccessDenied)
                }
            })
            .map_err(|e| {
                EngineError::Other(format!("authorizing access to the Docker Hub session: {e}"))
            })?;
        let mut st = self.state();
        st.authorized = true;
        st.authorized_until = resp.expiry;
        Ok(())
    }

    /// Go `ping`: a timeout is reported as a `ConnectError` so the hint
    /// points at the engine.
    async fn ping(&self) -> Result<(), EngineError> {
        match self.engine.version(PING_BUDGET).await {
            Ok(_) => Ok(()),
            Err(EngineError::Rpc(e)) if e.code == "deadline_exceeded" => {
                Err(EngineError::Connect(ConnectError {
                    reason: ConnectReason::Timeout,
                    socket_path: self.socket_path.clone(),
                    err: e.to_string(),
                }))
            }
            Err(e) => Err(e),
        }
    }

    /// Go `logError`: warn once per run of failures; "not running" is debug.
    fn log_error(&self, err: &EngineError) {
        let not_running =
            matches!(err, EngineError::Connect(c) if c.reason == ConnectReason::NotRunning);
        let reported = {
            let mut st = self.state();
            std::mem::replace(&mut st.reported, true)
        };
        let hint = match err {
            EngineError::Connect(c) => c.hint(),
            _ => String::new(),
        };
        const MSG: &str = "Could not read the Docker Hub session from the secrets engine";
        if not_running || reported {
            tracing::debug!(error = %err, hint = %hint, "{MSG}");
        } else {
            tracing::warn!(error = %err, hint = %hint, "{MSG}");
        }
    }
}

/// Go `sessionUsable`.
fn session_usable(s: &UserSession) -> bool {
    !s.access_token.is_empty()
        && !s.claims.username.is_empty()
        && s.claims
            .expires_at
            .is_some_and(|e| !hubauth::expiring_at(e))
        && !was_rejected(&s.access_token)
}

static DEFAULT: RwLock<Option<Arc<SecretsEngine>>> = RwLock::new(None);

/// Go `defaultSecretsEngine`.
pub fn default_secrets_engine() -> Arc<SecretsEngine> {
    if let Some(e) = DEFAULT.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return e;
    }
    let mut slot = DEFAULT.write().unwrap_or_else(|e| e.into_inner());
    slot.get_or_insert_with(|| {
        let path = desktop_socket_path();
        Arc::new(SecretsEngine::new(
            Arc::new(SocketClient::new(path.clone())),
            path,
            hubauth::staging(),
        ))
    })
    .clone()
}

/// Test seam: replaces the process-wide engine; returns the previous one.
#[doc(hidden)]
pub fn set_secrets_engine_for_test(
    engine: Option<Arc<SecretsEngine>>,
) -> Option<Arc<SecretsEngine>> {
    std::mem::replace(
        &mut *DEFAULT.write().unwrap_or_else(|e| e.into_inner()),
        engine,
    )
}

/// Go `SecretsEngineError`: why the last lookup failed, `None` when it
/// didn't.
pub fn secrets_engine_error() -> Option<EngineError> {
    default_secrets_engine().last_error()
}

/// Go `usableSecretsEngineToken`.
fn usable_token(session: UserSession, err: Option<EngineError>) -> Option<(String, DockerHubInfo)> {
    if let Some(err) = err {
        tracing::debug!(error = %err, "Skipping the secrets engine");
        return None;
    }
    let token = session.access_token;
    let claims = session.claims;
    if token.is_empty() {
        tracing::debug!("No Docker Hub session in the secrets engine");
        return None;
    }
    if claims.username.is_empty() {
        tracing::warn!(fingerprint = %token_fingerprint(&token), "The secrets engine served a session without an account");
        return None;
    }
    let expires_at = match claims.expires_at {
        Some(e) if !hubauth::expiring_at(e) => e,
        other => {
            tracing::debug!(fingerprint = %token_fingerprint(&token), expires_at = %other.map(|e| e.to_rfc3339()).unwrap_or_else(|| "none".into()), "The secrets engine served a session that expired, is about to, or has no expiry");
            return None;
        }
    };
    if was_rejected(&token) {
        tracing::debug!(fingerprint = %token_fingerprint(&token), "The secrets engine served a token Docker refused");
        return None;
    }
    let account = DockerHubInfo {
        username: claims.username,
        email: claims.email,
    };
    remember_session(
        &token,
        Source::SecretsEngine,
        account.clone(),
        Some(expires_at),
    )
    .then_some((token, account))
}

/// Go `secretsEngineToken`.
pub(crate) async fn secrets_engine_token() -> Option<(String, DockerHubInfo)> {
    let (session, err) = default_secrets_engine().fetch().await;
    usable_token(session, err)
}

/// Go `awaitSecretsEngineToken`: a lookup that started after `since` is
/// waited for before asking again.
pub(crate) async fn await_secrets_engine_token(since: Instant) -> Option<(String, DockerHubInfo)> {
    if let Some((session, err)) = default_secrets_engine().await_pending(since).await {
        return usable_token(session, err);
    }
    secrets_engine_token().await
}
