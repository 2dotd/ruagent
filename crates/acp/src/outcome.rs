//! Port of docker-agent `pkg/acp/outcome.go` (all 77 lines):
//! `sessionNotFound`, `promptOutcome` (`observe`/`result`),
//! `runtimePromptError`.
//!
//! The `Prompt` wiring that observes runtime events and maps `result()` onto
//! the wire response stays pending with the agent/session layer.
//!
//! Deviations:
//! - Go's `runtime.SessionScoped` interface check becomes a match on the
//!   four event variants carrying `session_id` (MessageAdded, StreamStopped,
//!   Error, BudgetExceeded — exactly the Go types that implement
//!   `SessionScoped` and are handled by the switch); all other variants are
//!   ignored. A Go `*ErrorEvent` with `SessionID == ""` (unscoped
//!   `runtime.Error`) never matches a non-empty outcome session, mirroring
//!   `runtime.Error` vs `runtime.ErrorForSession`.
//! - Go `chat.FinishReason` is a string type whose zero value is `""`;
//!   Rust uses `Option<chat::FinishReason>` (`None` ↔ `""`).
//! - `result()` returns `Result<StopReason, RequestError>` instead of Go's
//!   `(StopReason, error)` — the error arm is always the `*acp.RequestError`
//!   Go returns.
//! - Go error-code constants missing from the runtime port
//!   (`structured_output_failed`, `routing_failed`) are local constants.

use ruagent_core::chat::{FinishReason, MessageRole};
use ruagent_runtime::runtime::event::{
    Event, ERROR_CODE_CONTEXT_EXCEEDED, ERROR_CODE_HOOK_BLOCKED, ERROR_CODE_LOOP_DETECTED,
    ERROR_CODE_MODEL_ERROR, ERROR_CODE_RATE_LIMITED, ERROR_CODE_TOOL_FAILED,
};
use ruagent_runtime::runtime::loop_steps::{
    ERROR_CODE_MEDIA_TOO_LARGE, ERROR_CODE_REQUEST_TOO_LARGE, STREAM_STOP_REASON_MAX_ITERATIONS,
    TURN_END_REASON_CANCELED,
};
use serde_json::json;

use crate::sdk::errors::RequestError;
use crate::sdk::types_gen::StopReason;

/// Go `runtime.ErrorCodeStructuredOutputFailed` (structured_output.go:27) —
/// not yet ported as a runtime constant.
const ERROR_CODE_STRUCTURED_OUTPUT_FAILED: &str = "structured_output_failed";
/// Go `runtime.ErrorCodeRoutingFailed` (routing.go) — not yet ported as a
/// runtime constant.
const ERROR_CODE_ROUTING_FAILED: &str = "routing_failed";

/// Go `sessionNotFound` (outcome.go:12).
pub fn session_not_found(sid: &str) -> RequestError {
    RequestError {
        code: -32002,
        message: "Resource not found".into(),
        data: Some(json!({
            "sessionId": sid,
            "error": format!("session {sid} not found"),
        })),
    }
}

/// Go `runtimePromptError` (outcome.go:75).
pub fn runtime_prompt_error(sid: &str, code: &str, message: &str) -> RequestError {
    RequestError::internal_error(Some(json!({
        "sessionId": sid,
        "runtimeCode": code,
        "error": message,
    })))
}

/// Go `promptOutcome` (outcome.go:16): observes one prompt turn's runtime
/// events and derives the ACP stop reason / error.
pub struct PromptOutcome {
    session_id: String,
    finish_reason: Option<FinishReason>,
    stream_reason: String,
    fatal: Option<RequestError>,
}

impl PromptOutcome {
    pub fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.into(),
            finish_reason: None,
            stream_reason: String::new(),
            fatal: None,
        }
    }

    /// Go `(*promptOutcome).observe` (outcome.go:23).
    pub fn observe(&mut self, event: &Event) {
        match event {
            Event::MessageAdded {
                session_id,
                message,
                ..
            } => {
                if session_id != &self.session_id {
                    return;
                }
                if let Some(msg) = message.as_ref() {
                    if msg.message.role == MessageRole::Assistant {
                        // Assigns unconditionally like Go: an assistant
                        // message without a finish reason clears the
                        // previous one ("" ↔ None).
                        self.finish_reason = msg.message.finish_reason.clone();
                    }
                }
            }
            Event::StreamStopped {
                session_id,
                reason,
                finish_reason,
                ..
            } => {
                if session_id != &self.session_id {
                    return;
                }
                self.stream_reason = reason.clone();
                if let Some(fr) = finish_reason {
                    self.finish_reason = Some(fr.clone());
                }
            }
            Event::Error {
                session_id,
                error,
                code,
            } => {
                if session_id != &self.session_id {
                    return;
                }
                // Uncoded compaction errors and unscoped RAG errors can be
                // recoverable.
                if is_fatal_error_code(code) {
                    self.fatal = Some(runtime_prompt_error(&self.session_id, code, error));
                }
            }
            Event::BudgetExceeded {
                session_id,
                message,
                ..
            } => {
                if session_id != &self.session_id {
                    return;
                }
                self.fatal = Some(runtime_prompt_error(
                    &self.session_id,
                    "budget_exceeded",
                    message,
                ));
            }
            _ => {}
        }
    }

    /// Go `(*promptOutcome).result` (outcome.go:52).
    pub fn result(&self) -> Result<StopReason, RequestError> {
        if self.stream_reason == TURN_END_REASON_CANCELED {
            return Ok(StopReason::cancelled());
        }
        if let Some(fatal) = &self.fatal {
            return Err(fatal.clone());
        }
        if self.stream_reason == STREAM_STOP_REASON_MAX_ITERATIONS {
            return Ok(StopReason::max_turn_requests());
        }
        if matches!(
            self.stream_reason.as_str(),
            "error" | "hook_blocked" | "loop_detected" | "budget_exceeded"
        ) {
            let reason = &self.stream_reason;
            return Err(runtime_prompt_error(
                &self.session_id,
                reason,
                &format!("agent execution stopped: {reason}"),
            ));
        }
        match self.finish_reason {
            Some(FinishReason::Length) => Ok(StopReason::max_tokens()),
            Some(FinishReason::Refusal) => Ok(StopReason::refusal()),
            _ => Ok(StopReason::end_turn()),
        }
    }
}

/// The error codes `observe` treats as fatal (Go outcome.go:40-46).
fn is_fatal_error_code(code: &str) -> bool {
    matches!(
        code,
        ERROR_CODE_MODEL_ERROR
            | ERROR_CODE_RATE_LIMITED
            | ERROR_CODE_CONTEXT_EXCEEDED
            | ERROR_CODE_REQUEST_TOO_LARGE
            | ERROR_CODE_MEDIA_TOO_LARGE
            | ERROR_CODE_TOOL_FAILED
            | ERROR_CODE_HOOK_BLOCKED
            | ERROR_CODE_LOOP_DETECTED
            | ERROR_CODE_STRUCTURED_OUTPUT_FAILED
            | ERROR_CODE_ROUTING_FAILED
    )
}

#[cfg(test)]
#[path = "outcome_tests.rs"]
mod outcome_tests;
