//! Port of docker-agent `pkg/runtime/fallback.go`: the model-fallback
//! chain, per-model retries with backoff, Retry-After, the opt-in 429
//! retry, the sticky cooldown and the one-shot idle-stream retry.
//!
//! Deviations: budget admission/charging (`attemptBudget`), runtime message
//! transforms (`prepareMessages`), serving-model attribution and the
//! fallback OpenTelemetry span are not ported (their packages are not);
//! `retryOf` lineage needs chat fields core lacks.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use ruagent_core::tools::Tool;
use ruagent_core::{Context, Error, Result};

use super::cooldown_manager::{Clock, CooldownManager};
use super::event::{Event, EventSink};
use super::streaming::{StreamResult, handle_stream, is_stream_idle_error};
use super::transforms::MessagePreparer;
use crate::agent::Agent;
use crate::modelerrors::{self, ContextOverflowError, DEFAULT_COOLDOWN, DEFAULT_RETRIES};
use crate::session::SharedSession;

/// Go `modelWithFallback`.
#[derive(Clone)]
pub struct ModelWithFallback {
    pub provider: Arc<dyn Provider>,
    pub is_fallback: bool,
    /// Index in the fallback list; `None` for the primary.
    pub index: Option<usize>,
}

/// Go `buildModelChain`.
pub fn build_model_chain(
    primary: Arc<dyn Provider>,
    fallbacks: &[Arc<dyn Provider>],
) -> Vec<ModelWithFallback> {
    let mut chain = vec![ModelWithFallback {
        provider: primary,
        is_fallback: false,
        index: None,
    }];
    chain.extend(
        fallbacks
            .iter()
            .enumerate()
            .map(|(i, p)| ModelWithFallback {
                provider: p.clone(),
                is_fallback: true,
                index: Some(i),
            }),
    );
    chain
}

/// Go `getEffectiveCooldown`.
pub fn get_effective_cooldown(a: &Agent) -> Duration {
    if a.fallback_cooldown().is_zero() {
        DEFAULT_COOLDOWN
    } else {
        a.fallback_cooldown()
    }
}

/// Go `getEffectiveRetries`: 0 = default, negative = explicitly none.
pub fn get_effective_retries(a: &Agent) -> usize {
    match a.fallback_retries() {
        r if r < 0 => 0,
        0 => DEFAULT_RETRIES as usize,
        r => r as usize,
    }
}

/// Go `idleStreamRetryAllowance`: one immediate retry of a stream that
/// went idle before any payload, shared across a delegated child run.
#[derive(Debug, Clone, Default)]
pub struct IdleStreamRetryAllowance {
    pub remaining: bool,
    pub parent_session_id: String,
}

impl IdleStreamRetryAllowance {
    pub fn enabled(parent_session_id: impl Into<String>) -> Self {
        Self {
            remaining: true,
            parent_session_id: parent_session_id.into(),
        }
    }
    fn eligible(&self, err: &Error, res: &StreamResult) -> bool {
        self.remaining && is_retryable_idle_stream(err, res)
    }
}

/// Go `idleStreamRetryPolicy`: default-disabled; direct transfer_task
/// children opt in.
#[derive(Debug, Clone, Default)]
pub struct IdleStreamRetryPolicy {
    pub enabled: bool,
    pub parent_session_id: String,
}

impl IdleStreamRetryPolicy {
    /// Go `allowance`.
    pub fn allowance(&self) -> IdleStreamRetryAllowance {
        IdleStreamRetryAllowance {
            remaining: self.enabled,
            parent_session_id: self.parent_session_id.clone(),
        }
    }
}

/// Go `defaultIdleStreamRetryPolicy`.
pub fn default_idle_stream_retry_policy() -> IdleStreamRetryPolicy {
    IdleStreamRetryPolicy::default()
}

/// Go `isRetryableIdleStream`: idle before any response payload.
pub fn is_retryable_idle_stream(err: &Error, res: &StreamResult) -> bool {
    is_stream_idle_error(err) && !res.response_started
}

/// Go `logFallbackAttempt`.
fn log_fallback_attempt(
    agent: &str,
    m: &ModelWithFallback,
    attempt: usize,
    max_retries: usize,
    err: &str,
) {
    if m.is_fallback {
        tracing::warn!(agent, model = %m.provider.id(), fallback_index = m.index, attempt = attempt + 1, max_retries = max_retries + 1, previous_error = %err, "Fallback model attempt");
    } else {
        tracing::warn!(agent, model = %m.provider.id(), error = %err, "Primary model failed, trying fallbacks");
    }
}

/// Go `logRetryBackoff`.
fn log_retry_backoff(agent: &str, model: &str, attempt: usize, delay: Duration) {
    tracing::debug!(agent, model, attempt = attempt + 1, backoff = ?delay, "Backing off before retry");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryDecision {
    /// Retry the same model.
    Continue,
    /// Skip to the next model.
    Break,
    /// Cancelled while sleeping.
    Return,
}

/// Go `fallbackExecutor`.
pub struct FallbackExecutor {
    pub retry_on_rate_limit: bool,
    pub cooldowns: CooldownManager,
    /// Go `streamIdleTimeoutFor`; `None` disables the watchdog.
    pub stream_idle_timeout: Option<Duration>,
    /// Go `prepareMessages` (= `LocalRuntime.prepareMessagesForModel`):
    /// runs the before_llm_call transforms for each attempt's model. `None`
    /// sends the messages as given.
    pub prepare: Option<Arc<MessagePreparer>>,
}

impl FallbackExecutor {
    /// Go `newFallbackExecutor`: rate-limit retries off.
    pub fn new(now: Clock) -> Self {
        Self {
            retry_on_rate_limit: false,
            cooldowns: CooldownManager::new(now),
            stream_idle_timeout: None,
            prepare: None,
        }
    }

    /// Go `chainStartIndex`: skips the primary during an active cooldown.
    pub fn chain_start_index(&self, a: &Agent, fallback_count: usize) -> usize {
        match self.cooldowns.get(a.name()) {
            Some(s) if s.fallback_index < fallback_count => {
                tracing::debug!(
                    agent = a.name(),
                    start_from_fallback_index = s.fallback_index,
                    "Skipping primary due to cooldown"
                );
                s.fallback_index + 1
            }
            _ => 0,
        }
    }

    /// Go `recordSuccess`.
    pub fn record_success(
        &self,
        a: &Agent,
        m: &ModelWithFallback,
        primary_failed_non_retryable: bool,
    ) {
        match (m.is_fallback, m.index) {
            (true, Some(i)) if primary_failed_non_retryable => {
                self.cooldowns.set(a.name(), i, get_effective_cooldown(a))
            }
            (false, _) => self.cooldowns.clear(a.name()),
            _ => {}
        }
    }

    /// Go `handleModelError`.
    // The argument list mirrors the Go signature 1:1; `execute` below carries
    // the same allowance, and a params struct would obscure the port mapping.
    #[allow(clippy::too_many_arguments)]
    async fn handle_model_error(
        &self,
        ctx: &Context,
        err: &Error,
        a: &Agent,
        m: &ModelWithFallback,
        attempt: usize,
        has_fallbacks: bool,
        primary_failed_non_retryable: &mut bool,
    ) -> (RetryDecision, Duration) {
        let (retryable, rate_limited, retry_after) = modelerrors::classify_model_error(err);
        let model = m.provider.id().to_string();
        if rate_limited {
            if !self.retry_on_rate_limit || has_fallbacks {
                tracing::warn!(agent = a.name(), %model, error = %err, "Rate limited, treating as non-retryable");
                if !m.is_fallback {
                    *primary_failed_non_retryable = true;
                }
                return (RetryDecision::Break, Duration::ZERO);
            }
            let wait = if retry_after.is_zero() {
                modelerrors::backoff(attempt as i32)
            } else {
                retry_after.min(modelerrors::MAX_RETRY_AFTER_WAIT)
            };
            tracing::warn!(agent = a.name(), %model, attempt = attempt + 1, ?wait, "Rate limited, retrying (opt-in enabled)");
            if !modelerrors::sleep_with_context(ctx, wait).await {
                return (RetryDecision::Return, Duration::ZERO);
            }
            return (RetryDecision::Continue, Duration::ZERO);
        }
        if !retryable {
            tracing::error!(agent = a.name(), %model, error = %err, "Non-retryable error from model");
            if !m.is_fallback {
                *primary_failed_non_retryable = true;
            }
            return (RetryDecision::Break, Duration::ZERO);
        }
        let hint = modelerrors::retry_after_hint(err);
        tracing::warn!(agent = a.name(), %model, attempt = attempt + 1, retry_after = ?hint, error = %err, "Retryable error from model");
        (RetryDecision::Continue, hint)
    }

    /// Go `execute`. Returns the stream result and the model that answered.
    /// `admit_idle_retry` mirrors Go `idleRetryAdmission` (fallback.go:70):
    /// consulted before an idle retry is granted; a denial (e.g. budget
    /// exhausted) aborts the whole call with that error, bypassing generic
    /// model-error handling.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute<F, Fut>(
        &self,
        ctx: &Context,
        a: &Agent,
        primary: Arc<dyn Provider>,
        messages: &[Message],
        tools: &[Tool],
        sess: &SharedSession,
        events: &EventSink,
        mut idle_retry: Option<&mut IdleStreamRetryAllowance>,
        mut admit_idle_retry: Option<F>,
    ) -> Result<(StreamResult, Arc<dyn Provider>)>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let fallbacks = a.fallback_models();
        let retries = get_effective_retries(a);
        let chain = build_model_chain(primary.clone(), fallbacks);
        let start = self.chain_start_index(a, fallbacks.len());
        let has_fallbacks = !fallbacks.is_empty();
        let mut last_err: Option<Error> = None;
        let mut primary_failed_non_retryable = false;
        let mut announced = primary.id();
        let mut needs_announcement = false;
        let max_attempts = 1 + retries;

        let session_id = sess.read().unwrap().id.clone();
        for chain_idx in start..chain.len() {
            let m = &chain[chain_idx];
            // Go prepareMessages: transforms see the model this attempt calls.
            let prepared;
            let messages: &[Message] = match &self.prepare {
                Some(p) => {
                    prepared =
                        p.prepare_for_model(ctx, &session_id, a.name(), &m.provider.id(), messages);
                    &prepared
                }
                None => messages,
            };
            let mut pending_retry_after = Duration::ZERO;
            for attempt in 0..max_attempts {
                if ctx.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                if attempt > 0 {
                    let delay = if pending_retry_after.is_zero() {
                        modelerrors::backoff(attempt as i32 - 1)
                    } else {
                        pending_retry_after.min(modelerrors::MAX_RETRY_AFTER_WAIT)
                    };
                    log_retry_backoff(a.name(), &m.provider.id().to_string(), attempt, delay);
                    if !modelerrors::sleep_with_context(ctx, delay).await {
                        return Err(Error::Cancelled);
                    }
                }
                if chain_idx > start && attempt == 0 {
                    let reason = last_err.as_ref().map(|e| e.to_string()).unwrap_or_default();
                    log_fallback_attempt(a.name(), m, attempt, retries, &reason);
                    events.emit(Event::model_fallback(
                        a.name(),
                        &chain[chain_idx - 1].provider.id().to_string(),
                        &m.provider.id().to_string(),
                        &reason,
                        attempt as i32 + 1,
                        max_attempts as i32,
                    ));
                    needs_announcement = true;
                }

                let attempt_ctx = ctx.child();
                let res = match m
                    .provider
                    .create_chat_completion_stream(&attempt_ctx, messages, tools)
                    .await
                {
                    Err(e) => Err((StreamResult::default(), e)),
                    Ok(stream) => {
                        self.announce(a, m, &mut announced, &mut needs_announcement, events);
                        let (mut res, mut r) = handle_stream(
                            &attempt_ctx,
                            stream,
                            a.name(),
                            tools,
                            sess,
                            events,
                            self.stream_idle_timeout,
                        )
                        .await;
                        if let (Err(e), Some(idle)) = (&r, idle_retry.as_deref_mut()) {
                            if idle.eligible(e, &res) && !ctx.is_cancelled() {
                                // Go fallback.go:419: admission runs before
                                // the allowance is consumed; a denial stops
                                // the run without generic error handling.
                                if let Some(admit) = admit_idle_retry.as_mut() {
                                    admit().await?;
                                    if ctx.is_cancelled() {
                                        return Err(Error::Cancelled);
                                    }
                                }
                                idle.remaining = false;
                                tracing::warn!(agent = a.name(), model = %m.provider.id(), parent_session_id = %idle.parent_session_id, "Delegated model stream idle before response; retrying immediately");
                                events.emit(Event::warning(
                                    "Delegated model stream was idle before responding; retrying once.",
                                    a.name(),
                                ));
                                let retry_ctx = ctx.child();
                                match m
                                    .provider
                                    .create_chat_completion_stream(&retry_ctx, messages, tools)
                                    .await
                                {
                                    Ok(stream) => {
                                        (res, r) = handle_stream(
                                            &retry_ctx,
                                            stream,
                                            a.name(),
                                            tools,
                                            sess,
                                            events,
                                            self.stream_idle_timeout,
                                        )
                                        .await;
                                    }
                                    Err(e) => r = Err(e),
                                }
                            }
                        }
                        r.map(|()| res.clone()).map_err(|e| (res, e))
                    }
                };
                match res {
                    Ok(res) => {
                        self.record_success(a, m, primary_failed_non_retryable);
                        return Ok((res, m.provider.clone()));
                    }
                    Err((_, e)) => {
                        let (d, ra) = self
                            .classify_attempt_error(
                                ctx,
                                &e,
                                a,
                                m,
                                attempt,
                                has_fallbacks,
                                &mut primary_failed_non_retryable,
                            )
                            .await?;
                        last_err = Some(e);
                        pending_retry_after = ra;
                        match d {
                            RetryDecision::Break => break,
                            RetryDecision::Continue | RetryDecision::Return => {}
                        }
                    }
                }
            }
        }

        let Some(last) = last_err else {
            return Err(Error::Provider("model failed with unknown error".into()));
        };
        let prefix = if has_fallbacks {
            "all models failed"
        } else {
            "model failed"
        };
        let overflow = modelerrors::is_context_overflow_error(&last);
        let wrapped = modelerrors::wrap(prefix, last);
        if overflow {
            return Err(modelerrors::to_error(ContextOverflowError::wrap(wrapped)));
        }
        Err(wrapped)
    }

    /// Go `classifyAttemptError`: cancellation bubbles up; otherwise the
    /// retry decision for this attempt (never `Return`).
    #[allow(clippy::too_many_arguments)]
    async fn classify_attempt_error(
        &self,
        ctx: &Context,
        err: &Error,
        a: &Agent,
        m: &ModelWithFallback,
        attempt: usize,
        has_fallbacks: bool,
        primary_failed_non_retryable: &mut bool,
    ) -> Result<(RetryDecision, Duration)> {
        if matches!(err, Error::Cancelled) || ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (d, ra) = self
            .handle_model_error(
                ctx,
                err,
                a,
                m,
                attempt,
                has_fallbacks,
                primary_failed_non_retryable,
            )
            .await;
        if d == RetryDecision::Return {
            return Err(Error::Cancelled);
        }
        Ok((d, ra))
    }

    fn announce(
        &self,
        a: &Agent,
        m: &ModelWithFallback,
        announced: &mut ruagent_core::provider::ModelId,
        needs: &mut bool,
        events: &EventSink,
    ) {
        let id = m.provider.id();
        if *needs || id != *announced {
            events.emit(Event::agent_info(
                a.name(),
                &id.to_string(),
                a.description(),
                a.welcome_message(),
                0,
            ));
            *announced = id;
            *needs = false;
        }
    }
}

#[cfg(test)]
mod tests;
