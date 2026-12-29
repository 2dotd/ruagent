//! Port of docker-agent `pkg/runtime/loop_steps.go`: `enforceMaxIterations`,
//! `handleStreamError`, `classifyErrorCode`, plus the turn-end reason and
//! error-code constants from `turn_end.go` / `event.go`.

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::{Context, Error};
use ruagent_support::modelerrors::OverflowKind;

use super::event::{Event, EventSink};
use super::hooks;
use super::local::LocalRuntime;
use super::resume::ResumeType;
use super::session_compaction::COMPACTION_REASON_OVERFLOW;
use crate::agent::Agent;
use crate::modelerrors;
use crate::session::{self, SharedSession};

pub const ERROR_CODE_MODEL_ERROR: &str = "model_error";
pub const ERROR_CODE_RATE_LIMITED: &str = "rate_limited";
pub const ERROR_CODE_CONTEXT_EXCEEDED: &str = "context_exceeded";
pub const ERROR_CODE_REQUEST_TOO_LARGE: &str = "request_too_large";
pub const ERROR_CODE_MEDIA_TOO_LARGE: &str = "media_too_large";
pub const ERROR_CODE_TOOL_FAILED: &str = "tool_failed";
pub const ERROR_CODE_HOOK_BLOCKED: &str = "hook_blocked";
pub const ERROR_CODE_LOOP_DETECTED: &str = "loop_detected";

pub const STREAM_STOP_REASON_MAX_ITERATIONS: &str = "max_iterations";
pub const TURN_END_REASON_NORMAL: &str = "normal";
pub const TURN_END_REASON_ERROR: &str = "error";
pub const TURN_END_REASON_CANCELED: &str = "canceled";
pub const TURN_END_REASON_CLIENT_TOOL_CALLS: &str = "client_tool_calls";
pub const TURN_END_REASON_CONTINUE: &str = "continue";
pub const TURN_END_REASON_STEERED: &str = "steered";
pub const TURN_END_REASON_HOOK_BLOCKED: &str = "hook_blocked";
pub const TURN_END_REASON_LOOP_DETECTED: &str = "loop_detected";
pub const TURN_END_REASON_BUDGET_EXCEEDED: &str = "budget_exceeded";

/// Go `iterationDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IterationDecision {
    Continue,
    Stop,
}

/// Go `streamErrorOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamErrorOutcome {
    Retry,
    Fatal,
}

/// Go `classifyErrorCode`.
pub fn classify_error_code(err: &Error) -> &'static str {
    match modelerrors::overflow_kind_of(err) {
        Some(OverflowKind::Wire) => return ERROR_CODE_REQUEST_TOO_LARGE,
        Some(OverflowKind::Media) => return ERROR_CODE_MEDIA_TOO_LARGE,
        Some(OverflowKind::Tokens) => return ERROR_CODE_CONTEXT_EXCEEDED,
        None => {}
    }
    if modelerrors::classify_model_error(err).1 {
        ERROR_CODE_RATE_LIMITED
    } else {
        ERROR_CODE_MODEL_ERROR
    }
}

impl LocalRuntime {
    /// Go `enforceMaxIterations`: at the limit, non-interactive sessions
    /// stop; interactive ones wait for a resume (approve = +10 iterations).
    pub async fn enforce_max_iterations(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        iteration: i32,
        max: i32,
        events: &EventSink,
    ) -> (i32, IterationDecision) {
        if max <= 0 || iteration < max {
            return (max, IterationDecision::Continue);
        }
        tracing::debug!(
            agent = a.name(),
            iteration,
            max,
            "Maximum iterations reached"
        );
        let (non_interactive, sid) = {
            let s = sess.read().unwrap();
            (s.non_interactive, s.id.clone())
        };
        if !non_interactive && !ctx.is_cancelled() {
            self.inner.resume.arm();
        }
        events.emit(Event::max_iterations_reached(max));
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_ON_MAX_ITERATIONS,
            hooks::Input {
                session_id: sid.clone(),
                reason: format!("Maximum iterations reached ({max})"),
                ..Default::default()
            },
        )
        .await;

        let stop_msg = format!(
            "Execution stopped after reaching the configured max_iterations limit ({max})."
        );
        if non_interactive {
            self.append_stop_message(sess, a, &stop_msg, events).await;
            return (max, IterationDecision::Stop);
        }
        if ctx.is_cancelled() {
            return (max, IterationDecision::Stop);
        }
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_ON_USER_INPUT,
            hooks::Input {
                session_id: sid,
                reason: "max iterations reached".into(),
                ..Default::default()
            },
        )
        .await;

        let mut rx = self.inner.resume.lock().await;
        let req = tokio::select! {
            r = rx.recv() => r,
            _ = ctx.cancelled() => None,
        };
        drop(rx);
        match req {
            Some(r) if r.kind == ResumeType::Approve => {
                tracing::debug!(
                    agent = a.name(),
                    "User chose to continue after max iterations"
                );
                (iteration + 10, IterationDecision::Continue)
            }
            Some(_) => {
                self.append_stop_message(sess, a, &stop_msg, events).await;
                (max, IterationDecision::Stop)
            }
            None => (max, IterationDecision::Stop),
        }
    }

    async fn append_stop_message(
        &self,
        sess: &SharedSession,
        a: &Agent,
        msg: &str,
        events: &EventSink,
    ) {
        let m = ChatMessage {
            role: MessageRole::Assistant,
            content: msg.into(),
            created_at: self.now_rfc3339(),
            ..Default::default()
        };
        self.add_message(sess, session::Message::agent(a.name(), m), a.name(), events)
            .await;
    }

    /// Go `handleStreamError`: overflow → compact and retry (bounded),
    /// cancellation → graceful stop, anything else → Error event.
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_stream_error(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        err: &Error,
        overflow_compactions: &mut i32,
        events: &EventSink,
    ) -> StreamErrorOutcome {
        if matches!(err, Error::Cancelled) {
            tracing::debug!(agent = a.name(), "Model stream canceled by context");
            return StreamErrorOutcome::Fatal;
        }
        if modelerrors::is_context_overflow_error(err)
            && self.session_compaction_enabled(a)
            && *overflow_compactions < self.inner.max_overflow_compactions
        {
            *overflow_compactions += 1;
            tracing::warn!(
                agent = a.name(),
                attempt = *overflow_compactions,
                "Context window overflow detected, attempting auto-compaction"
            );
            events.emit(Event::warning(
                "The conversation has exceeded the model's context window. Automatically compacting the conversation history...",
                a.name(),
            ));
            if let Err(e) = self
                .compact_with_reason(ctx, sess, "", COMPACTION_REASON_OVERFLOW, events)
                .await
            {
                self.emit_error(sess, "", &e.to_string(), events).await;
                return StreamErrorOutcome::Fatal;
            }
            return StreamErrorOutcome::Retry;
        }
        tracing::error!(agent = a.name(), error = %err, "All models failed");
        let msg = modelerrors::format_error(err);
        self.emit_error(sess, classify_error_code(err), &msg, events)
            .await;
        self.notify_error(ctx, a, sess, &msg).await;
        StreamErrorOutcome::Fatal
    }

    /// Go `notifyError`: fires on_error hooks.
    pub(crate) async fn notify_error(
        &self,
        ctx: &Context,
        a: &Agent,
        sess: &SharedSession,
        msg: &str,
    ) {
        let sid = sess.read().unwrap().id.clone();
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_ON_ERROR,
            hooks::Input {
                session_id: sid,
                error_message: msg.into(),
                ..Default::default()
            },
        )
        .await;
    }

    /// Go `notifyBudgetExceeded` (hooks.go:399): fires notification hooks
    /// at warning level with the breach message.
    pub(crate) async fn notify_budget_exceeded(
        &self,
        ctx: &Context,
        a: &Agent,
        session_id: &str,
        message: &str,
    ) {
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_NOTIFICATION,
            hooks::Input {
                session_id: session_id.into(),
                notification_level: "warning".into(),
                notification_message: message.into(),
                ..Default::default()
            },
        )
        .await;
    }

    pub(crate) async fn dispatch_hook(
        &self,
        ctx: &Context,
        a: &Agent,
        event: &str,
        mut input: hooks::Input,
    ) -> Option<hooks::HookResult> {
        let h = self.inner.hooks.as_ref()?;
        if input.agent_name.is_empty() {
            input.agent_name = a.name().into();
        }
        h.dispatch(ctx, a, event, input).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modelerrors::{ContextOverflowError, StatusError, to_error};

    #[test]
    fn classify_error_codes() {
        assert_eq!(
            classify_error_code(&to_error(StatusError::new(429, "x"))),
            ERROR_CODE_RATE_LIMITED
        );
        assert_eq!(
            classify_error_code(&Error::Provider("boom".into())),
            ERROR_CODE_MODEL_ERROR
        );
        assert_eq!(
            classify_error_code(&to_error(ContextOverflowError::wrap(
                "prompt is too long: 300000 tokens > 200000 maximum"
            ))),
            ERROR_CODE_CONTEXT_EXCEEDED
        );
    }
}
