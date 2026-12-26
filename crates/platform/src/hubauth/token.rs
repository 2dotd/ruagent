//! Token minting orchestration — ports `docker-agent/pkg/hubauth/token.go`.
//!
//! `token()` returns a Docker access token minted from the stored PAT, reusing
//! the last one until it is about to expire. Attempts are singleflighted and
//! run detached from the caller — reading the credential store shells out to a
//! helper that ignores cancellation, and the result serves everyone — so a
//! caller whose context is canceled returns immediately without holding up the
//! others.
//!
//! Slice 2a ports this ahead of its callers; `#![allow(dead_code)]` is removed
//! once the servers/CLI wire `token()` in.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ruagent_core::Context;

use crate::hubauth::cache;
use crate::hubauth::clock::now;
use crate::hubauth::credentials::{fingerprint, is_access_token};
use crate::hubauth::expiry::{expiring, renew_at};
use crate::hubauth::exchange::{self, seams, exchange_disabled, exchange_with_retry};
use crate::hubauth::HubError;

/// How long a minted token is served before the credential store is consulted
/// again, so a `docker logout` or an account switch is picked up quickly
/// without shelling out to a credential helper on every call.
const CRED_CHECK_TTL: Duration = Duration::from_secs(30);

/// Bounds the exchange with Hub, retries included. It cannot interrupt a hung
/// credential helper (those take no context), but callers are never blocked on
/// one: they wait on their own context.
const MINT_BUDGET: Duration = Duration::from_secs(15);

/// Keeps a broken credential store or an unreachable Hub from adding latency to
/// every single call.
const FAILURE_COOLDOWN: Duration = Duration::from_secs(30);

/// Applies when Docker refuses the stored token: that won't fix itself, so back
/// off far longer than for a transient failure.
const REJECTED_COOLDOWN: Duration = Duration::from_secs(5 * 60);

/// The outcome of one mint attempt: the token and the fingerprint of the
/// credentials that minted it, or the failure.
type Outcome = Result<(String, String), HubError>;

/// The singleflight slot: a watch channel carrying the attempt's result once
/// it completes. `watch` retains the latest value for every subscriber, so a
/// caller that arrives after completion still sees the result (Go closes the
/// `done` channel; this is the permanent-signal equivalent).
struct Inflight {
    tx: tokio::sync::watch::Sender<Option<Result<String, HubError>>>,
}

struct State {
    token: String,
    /// Time from which the token must be replaced; `None` is Go's zero time.
    renew_at: Option<DateTime<Utc>>,
    /// Fingerprint of the credentials that minted the token.
    cred_hash: String,
    /// Last time those credentials were confirmed.
    cred_checked_at: Option<DateTime<Utc>>,
    /// Why the last attempt failed.
    last_err: Option<HubError>,
    /// Earliest time a new attempt may start.
    next_attempt: Option<DateTime<Utc>>,
    /// The in-flight attempt, if any.
    inflight: Option<Arc<Inflight>>,
}

impl State {
    const fn new() -> Self {
        Self {
            token: String::new(),
            renew_at: None,
            cred_hash: String::new(),
            cred_checked_at: None,
            last_err: None,
            next_attempt: None,
            inflight: None,
        }
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Returns a Docker token minted from the stored PAT, reusing the last one
/// until it is about to expire. Errors when no PAT is available (not signed in,
/// or signed in with a password) or when Hub refuses the exchange.
pub async fn token(ctx: &Context) -> Result<String, HubError> {
    if exchange_disabled() {
        return Err(HubError::other(format!(
            "token exchange is disabled by {}",
            exchange::ENV_NO_EXCHANGE
        )));
    }

    // Inspect the state and decide, holding the lock only here; every await
    // below happens with the guard gone.
    enum Plan {
        Serve(String),
        Fail(HubError),
        Join(Arc<Inflight>),
        Mint(Arc<Inflight>),
    }
    let plan = {
        let mut state = state();
        let current = now();

        // A fresh, recently-confirmed token serves every caller.
        if !state.token.is_empty()
            && state
                .renew_at
                .is_some_and(|renew_at| current < renew_at)
            && state
                .cred_checked_at
                .is_some_and(|checked| current < checked + CRED_CHECK_TTL)
        {
            Plan::Serve(state.token.clone())
        } else if let Some(inflight) = state.inflight.clone() {
            // Someone is already minting: wait on their attempt.
            Plan::Join(inflight)
        } else if state.next_attempt.is_some_and(|next| current < next) {
            // A usable token from before the failure beats no token at all.
            if !state.token.is_empty() && !expiring(&state.token) {
                Plan::Serve(state.token.clone())
            } else {
                let wait = rounded_wait(state.next_attempt.unwrap() - current);
                let last_err = state.last_err.clone();
                Plan::Fail(HubError::other(format!(
                    "waiting {}s before retrying: {}",
                    wait.as_secs(),
                    last_err
                        .as_ref()
                        .map(HubError::to_string)
                        .unwrap_or_else(|| "unknown error".to_string())
                )))
            }
        } else {
            // Start a detached attempt.
            let (tx, _) = tokio::sync::watch::channel(None);
            let inflight = Arc::new(Inflight { tx });
            state.inflight = Some(Arc::clone(&inflight));
            Plan::Mint(inflight)
        }
    };

    match plan {
        Plan::Serve(token) => Ok(token),
        Plan::Fail(err) => Err(err),
        Plan::Join(inflight) => await_inflight(ctx, &inflight).await,
        Plan::Mint(inflight) => {
            // Detached from the caller's context: the result serves everyone,
            // and a canceled caller must not abort the mint for the others.
            let detached = ctx.without_cancel();
            let spawn_inflight = Arc::clone(&inflight);
            tokio::spawn(async move {
                let outcome =
                    match tokio::time::timeout(MINT_BUDGET, fresh_token(&detached)).await {
                        Ok(outcome) => outcome,
                        Err(_) => Err(HubError::other("token exchange exceeded the mint budget")),
                    };
                let result = match &outcome {
                    Ok((token, _)) => Ok(token.clone()),
                    Err(err) => Err(err.clone()),
                };
                {
                    let mut state = state();
                    record(&mut state, &outcome);
                    state.inflight = None;
                }
                // Wakes every waiter; the value is retained for later subscribers too.
                let _ = spawn_inflight.tx.send(Some(result));
            });

            await_inflight(ctx, &inflight).await
        }
    }
}

/// Drops `token` from the cache so the next [`token`] call mints a new one.
/// Called when Docker rejects a token we believed to be valid; a token that has
/// since been replaced is left alone.
pub fn invalidate(token: &str) {
    if token.is_empty() {
        return;
    }
    let mut state = state();
    if state.token != token {
        return;
    }
    state.token = String::new();
    state.cred_hash = String::new();
    state.renew_at = None;
    cache::forget();
}

/// Waits for the in-flight attempt, or gives up when the caller's own context
/// is canceled. On completion, Go's `await` re-reads the shared state rather
/// than the attempt's own return value: a usable token from before the attempt
/// serves the caller even when the attempt itself failed (a failed renewal
/// must not deny callers the token they already have).
async fn await_inflight(
    ctx: &Context,
    inflight: &Inflight,
) -> Result<String, HubError> {
    let mut rx = inflight.tx.subscribe();
    loop {
        // Read the retained result first: a value sent before we subscribed is
        // still visible (Go's closed channel wakes every receiver).
        if rx.borrow_and_update().is_some() {
            let state = state();
            if !state.token.is_empty() {
                return Ok(state.token.clone());
            }
            return Err(state
                .last_err
                .clone()
                .unwrap_or_else(|| HubError::other("unknown error")));
        }
        tokio::select! {
            _ = rx.changed() => {}
            _ = ctx.cancelled() => {
                return Err(HubError::other("token request canceled"));
            }
        }
    }
}

/// Stores the outcome of an attempt. Called with the state lock held. A token
/// that is still usable survives a failed renewal, unless the credentials
/// behind it are gone or refused: it then no longer represents the user.
fn record(state: &mut State, outcome: &Outcome) {
    match outcome {
        Err(err) => {
            state.next_attempt = Some(now() + cooldown_for(err));
            state.last_err = Some(err.clone());
            if err.is_no_credentials() || err.is_rejected() || expiring(&state.token) {
                state.token = String::new();
                state.cred_hash = String::new();
                cache::forget();
            }
        }
        Ok((minted, cred_hash)) => {
            state.token = minted.clone();
            state.cred_hash = cred_hash.clone();
            state.renew_at = Some(renew_at(minted));
            state.cred_checked_at = Some(now());
            state.last_err = None;
            state.next_attempt = None;
        }
    }
}

fn cooldown_for(err: &HubError) -> Duration {
    if err.is_rejected() {
        REJECTED_COOLDOWN
    } else {
        FAILURE_COOLDOWN
    }
}

/// Returns a token minted from the credentials currently in the store, along
/// with their fingerprint. The cached token is kept when it comes from those
/// same credentials and is not due for renewal.
async fn fresh_token(ctx: &Context) -> Outcome {
    let (username, secret) = match seams::lookup_credentials() {
        Ok(creds) => creds,
        Err(err) => {
            tracing::debug!(
                target: "hubauth",
                error = %err,
                "Could not read the Docker credentials"
            );
            // Go wraps this as `fmt.Errorf("%w: %w", errNoCredentials, err)`:
            // the sentinel classification plus the cause for logs. Any token
            // minted earlier no longer represents the user.
            return Err(HubError::no_credentials_cause(err.to_string()));
        }
    };
    if username.is_empty() || !is_access_token(&secret) {
        return Err(HubError::no_credentials());
    }
    let cred_hash = fingerprint(&username, &secret);

    // Reuse the in-memory token when it came from these same credentials and
    // is not due for renewal.
    {
        let state = state();
        let cached = state.token.clone();
        let same_credentials = cred_hash == state.cred_hash;
        let due_for_renewal = state
            .renew_at
            .is_none_or(|renew_at| now() >= renew_at);
        if !cached.is_empty() && same_credentials && !due_for_renewal {
            return Ok((cached, cred_hash));
        }
    }

    // A token minted by another ruagent process is as good as ours.
    if let Some(shared) = cache::load(&cred_hash) {
        tracing::debug!(target: "hubauth", "Reusing a Docker token minted by another process");
        return Ok((shared, cred_hash));
    }

    let minted = exchange_with_retry(ctx, &username, &secret).await?;
    cache::store(&cred_hash, &minted);
    Ok((minted, cred_hash))
}

/// Rounds a positive delta to whole seconds the way Go's `Duration.Round(time
/// .Second)` does for the cooldown message.
fn rounded_wait(delta: chrono::TimeDelta) -> Duration {
    let millis = delta.num_milliseconds();
    let secs = if millis > 0 {
        (millis + 500) / 1000
    } else {
        0
    };
    Duration::from_secs(secs.max(0) as u64)
}

// --- Test hooks (Go `helpers_test.go` reaches into `state` directly) ---

/// Go `resetState`: fresh in-memory state.
#[cfg(test)]
pub(crate) fn reset_state() {
    *state() = State::new();
}

/// Go `expireCredentialCheck`: age `credCheckedAt` past the re-check window.
#[cfg(test)]
pub(crate) fn expire_credential_check() {
    let mut guard = state();
    let aged_by =
        chrono::Duration::from_std(CRED_CHECK_TTL + Duration::from_secs(1)).expect("ttl fits");
    guard.cred_checked_at = Some(now() - aged_by);
}

/// Go `expireRenewal`: mark the cached token due for renewal; the shared file
/// ages at the same time because it is the very same token.
#[cfg(test)]
pub(crate) fn expire_renewal() {
    cache::forget();
    let mut guard = state();
    guard.renew_at = Some(now() - chrono::Duration::seconds(1));
}

/// Go `time.Until(state.nextAttempt)`: how long until a new attempt may start.
#[cfg(test)]
pub(crate) fn next_attempt_in() -> Option<Duration> {
    let guard = state();
    let next = guard.next_attempt?;
    (next - now()).to_std().ok()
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
    use crate::hubauth::credentials::TOKEN_PREFIX;
    use crate::hubauth::test_helpers::{
        expire_credential_check, expire_renewal, install_fake_hub, install_secret, long_lived,
        new_server, reset_state, Credentials, HubRequest, HubReply, TEST_TOKEN,
    };
    use crate::hubauth::test_lock::lock;
    use std::sync::mpsc;
    use std::sync::Arc;

    // Ports Go TestToken (14 subtests). Each section installs its own fake
    // hub; dropping it resets the state for the next section (Go's per-
    // subtest `installFakeHub` + `t.Cleanup`).
    #[tokio::test]
    async fn token_orchestration() {
        let _guard = lock();

        // exchanges the stored access token
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let got = token(&Context::background()).await.expect("no error");
            assert!(!got.is_empty());
            assert_eq!(
                hub.received(),
                vec![Credentials {
                    username: "bob".to_string(),
                    secret: TEST_TOKEN.to_string(),
                }]
            );
        }

        // reuses the minted token until it is about to expire
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let first = token(&Context::background()).await.expect("no error");
            let second = token(&Context::background()).await.expect("no error");

            assert_eq!(first, second);
            assert_eq!(hub.received().len(), 1);
        }

        // mints again when the token is due for renewal
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            token(&Context::background()).await.expect("no error");
            expire_renewal();

            token(&Context::background()).await.expect("no error");
            assert_eq!(hub.received().len(), 2);
        }

        // credentials are re-checked but not re-exchanged
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let first = token(&Context::background()).await.expect("no error");
            expire_credential_check();

            let second = token(&Context::background()).await.expect("no error");
            assert_eq!(first, second);
            assert_eq!(hub.received().len(), 1, "same credentials and token still fresh");
        }

        // a credential change mints a new token
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            token(&Context::background()).await.expect("no error");
            expire_credential_check();
            install_secret(&format!("{TOKEN_PREFIX}pat_other"));

            token(&Context::background()).await.expect("no error");
            assert_eq!(hub.received().len(), 2);
        }

        // signing out drops the minted token
        {
            let _hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            token(&Context::background()).await.expect("no error");
            expire_credential_check();
            install_secret("");

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_no_credentials(), "{err}");
        }

        // passwords are never exchanged
        {
            let hub = install_fake_hub(&long_lived());
            install_secret("hunter2");

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_no_credentials(), "{err}");
            assert!(hub.received().is_empty());
        }

        // credential store failure is reported
        {
            let _hub = install_fake_hub(&long_lived());
            let _restore = seams::set_lookup_credentials(|| Err(HubError::other("boom")));

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_no_credentials(), "{err}");
            assert!(err.to_string().contains("boom"), "{err}");
        }

        // a usable token survives a failed renewal
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let first = token(&Context::background()).await.expect("no error");

            hub.serve("");
            expire_renewal();
            let second = token(&Context::background()).await.expect("no error");
            assert_eq!(first, second);

            // Still served while the failure cooldown holds off new attempts.
            let third = token(&Context::background()).await.expect("no error");
            assert_eq!(first, third);
            assert_eq!(hub.received().len(), 2);
        }

        // failures are cached to keep callers fast
        {
            let hub = install_fake_hub("");
            install_secret(TEST_TOKEN);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.to_string().contains("no token"), "{err}");

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.to_string().contains("before retrying"), "{err}");
            assert_eq!(hub.received().len(), 1, "no new exchange while cooling down");
        }

        // a refused access token backs off for longer
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);
            hub.fail(401, &[]);

            let err = token(&Context::background()).await.unwrap_err();
            assert!(err.is_rejected(), "{err}");
            assert!(err.to_string().contains("docker login"), "{err}");

            let cooldown = next_attempt_in().expect("cooldown set");
            assert!(
                cooldown > FAILURE_COOLDOWN,
                "a revoked token won't fix itself"
            );
        }

        // concurrent callers share a single exchange
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let mut callers = Vec::new();
            for _ in 0..8 {
                let ctx = Context::background();
                callers.push(tokio::spawn(async move { token(&ctx).await }));
            }
            for caller in callers {
                caller
                    .await
                    .expect("caller task panicked")
                    .expect("no error");
            }

            assert_eq!(hub.received().len(), 1);
        }

        // a canceled caller neither blocks nor poisons the others
        {
            let (release_tx, release_rx) = mpsc::channel::<()>();
            let release_rx = Arc::new(Mutex::new(Some(release_rx)));
            let _reset = reset_state();
            let server = {
                let release_rx = Arc::clone(&release_rx);
                new_server(move |_req: HubRequest| {
                    let release_rx = Arc::clone(&release_rx);
                    // Blocks this connection thread until the test releases
                    // it, so the mint is still in flight when the caller
                    // cancels (Go: `<-release`).
                    if let Some(release) =
                        release_rx.lock().unwrap_or_else(|e| e.into_inner()).take()
                    {
                        let _ = release.recv();
                    }
                    HubReply::token(&long_lived())
                })
            };
            let _restore = seams::set_login_endpoint(server.url.clone());
            install_secret(TEST_TOKEN);

            let ctx = Context::background().child();
            ctx.cancel.cancel();
            let err = token(&ctx).await.unwrap_err();
            assert!(err.to_string().contains("canceled"), "{err}");

            let _ = release_tx.send(());
            let got = token(&Context::background())
                .await
                .expect("mint completed after release");
            assert!(!got.is_empty());
        }

        // the exchange can be turned off
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);
            let saved = std::env::var(exchange::ENV_NO_EXCHANGE).ok();
            std::env::set_var(exchange::ENV_NO_EXCHANGE, "1");

            let err = token(&Context::background()).await.unwrap_err();
            assert!(
                err.to_string().contains(exchange::ENV_NO_EXCHANGE),
                "{err}"
            );
            assert!(hub.received().is_empty());

            match saved {
                Some(value) => std::env::set_var(exchange::ENV_NO_EXCHANGE, value),
                None => std::env::remove_var(exchange::ENV_NO_EXCHANGE),
            }
        }
    }

    // Ports Go TestInvalidate (2 subtests). Renamed from the Go name because
    // a test fn called `invalidate` would shadow the fn it tests.
    #[tokio::test]
    async fn invalidate_orchestration() {
        let _guard = lock();

        // drops the token the caller found unusable
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let got = token(&Context::background()).await.expect("no error");

            invalidate(&got);
            token(&Context::background()).await.expect("no error");
            assert_eq!(hub.received().len(), 2);
        }

        // keeps a token that was already replaced
        {
            let hub = install_fake_hub(&long_lived());
            install_secret(TEST_TOKEN);

            let got = token(&Context::background()).await.expect("no error");

            invalidate("some-other-token");
            let fresh = token(&Context::background()).await.expect("no error");
            assert_eq!(got, fresh);
            assert_eq!(hub.received().len(), 1);
        }
    }
}
