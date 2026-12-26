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
/// is canceled.
async fn await_inflight(
    ctx: &Context,
    inflight: &Inflight,
) -> Result<String, HubError> {
    let mut rx = inflight.tx.subscribe();
    loop {
        // Read the retained result first: a value sent before we subscribed is
        // still visible (Go's closed channel wakes every receiver).
        let current = rx.borrow_and_update().clone();
        if let Some(result) = current {
            return result;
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
            // Go wraps this as errNoCredentials: any token minted earlier no
            // longer represents the user.
            return Err(HubError::no_credentials());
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
