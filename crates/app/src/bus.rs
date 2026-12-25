//! Port of docker-agent `pkg/app/event_generation.go` + `pkg/app/operation.go`
//! stamping helpers.
//!
//! Go carries producer identity in context values (`eventGenerationKey`,
//! `operationKey`) and the operation id in a per-event `OperationID` field.
//! `ruagent_runtime::Event` has no operation field yet (ledger PENDING #1), so
//! the app bus carries a [`Stamped`] envelope holding both.

use ruagent_core::context::Context;
use ruagent_runtime::runtime::Event;

/// Context value carrying the event generation (Go `eventGenerationKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generation(pub u64);

/// Context value carrying the foreground operation id (Go `operationKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation(pub u64);

/// Context value carrying a tool-produced recall (Go `runtime.WithRecall` /
/// `runtime.IsRecall`; `chat.Message.Recall` is not ported to ruagent-core).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recall(pub bool);

/// Go `runtime.WithRecall`.
pub fn with_recall(ctx: &Context, recall: bool) -> Context {
    ctx.with_value(Recall(recall))
}

/// Go `runtime.IsRecall`.
pub fn is_recall(ctx: &Context) -> bool {
    ctx.value::<Recall>().is_some_and(|r| r.0)
}

/// Bus envelope: Go's `generationEvent` wrapper (`event_generation.go`) plus
/// the operation tag Go stores on the event's `OperationID` field
/// (`operation.go`). `operation == 0` means untagged, matching Go's zero-value
/// `OperationID` (always "current" for [`crate::app::App::is_current_operation`]).
#[derive(Debug, Clone)]
pub struct Stamped {
    pub generation: u64,
    pub operation: u64,
    pub event: Event,
}

/// Event kinds that Go's `operationEvent` tags with the operation id.
pub fn is_lifecycle_kind(kind: &str) -> bool {
    matches!(
        kind,
        "stream_started" | "routing_decision" | "agent_route" | "stream_stopped" | "error" | "session_compaction"
    )
}

/// Go `operationEvent(ctx, msg)`: returns the operation id stamped onto the
/// event, or 0 when the event type is not lifecycle-tagged / ctx is unstamped.
pub fn operation_of(ctx: &Context, event: &Event) -> u64 {
    let Some(op) = ctx.value::<Operation>() else {
        return 0;
    };
    if is_lifecycle_kind(event.kind()) {
        op.0
    } else {
        0
    }
}

/// Go `isTurnBoundaryEvent`: events consumers use to track turn state
/// (running/waiting/failed/paused) and identity (title).
pub fn is_turn_boundary_event(event: &Event) -> bool {
    matches!(
        event.kind(),
        "stream_started" | "stream_stopped" | "user_message" | "error" | "runtime_paused" | "session_title"
    )
}

/// Go `isElicitationRequestEvent`.
pub fn is_elicitation_request(event: &Event) -> bool {
    matches!(event, Event::ElicitationRequest { .. })
}

/// Go `runtime.SessionScoped.GetSessionID`: `None` for events that carry no
/// session scope (Go: events not implementing `SessionScoped`).
pub fn session_id_of(event: &Event) -> Option<&str> {
    match event {
        Event::UserMessage { session_id, .. }
        | Event::StreamStarted { session_id, .. }
        | Event::AgentChoice { session_id, .. }
        | Event::AgentChoiceReasoning { session_id, .. }
        | Event::Error { session_id, .. }
        | Event::Warning { session_id, .. }
        | Event::TokenUsage { session_id, .. }
        | Event::SessionCompaction { session_id, .. }
        | Event::SessionSummary { session_id, .. }
        | Event::StreamStopped { session_id, .. }
        | Event::AgentInfo { session_id, .. }
        | Event::MessageAdded { session_id, .. }
        | Event::BackgroundAgentStatus { session_id, .. }
        | Event::BudgetExceeded { session_id, .. }
        | Event::BudgetUsage { session_id, .. }
        | Event::ElicitationClosed { session_id, .. }
        | Event::EvaluationUsage { session_id, .. }
        | Event::HookStarted { session_id, .. }
        | Event::HookFinished { session_id, .. }
        | Event::RoutingDecision { session_id, .. }
        | Event::Paused { session_id, .. }
        | Event::SessionRecovered { session_id, .. }
        | Event::SessionTitle { session_id, .. }
        | Event::AgentRoute { session_id, .. } => Some(session_id.as_str()),
        // Go `ElicitationRequestEvent` carries SessionID; the Rust Event
        // variant has no session_id field yet (ledger PENDING), so it falls
        // into the not-scoped arm and is treated as root-scoped.
        _ => None,
    }
}

/// Go `isRootSessionEvent`: events that are not session-scoped, or carry an
/// empty session id, are treated as root-scoped by convention.
pub fn is_root_session_event(event: &Event, session_id: &str) -> bool {
    match session_id_of(event) {
        None => true,
        Some(id) => id.is_empty() || id == session_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_boundary_kinds_match_go() {
        // Go: StreamStarted, StreamStopped, UserMessage, Error, Paused, SessionTitle.
        for kind in [
            Event::stream_started("s", "root"),
            Event::stream_stopped("s", "root", "normal", None),
            Event::user_message("hi", "s", vec![], 0),
            Event::error_for_session("s", "code", "boom"),
            Event::warning("w", "root"), // not a boundary
        ] {
            let expected = !matches!(kind.kind(), "warning");
            assert_eq!(is_turn_boundary_event(&kind), expected, "{}", kind.kind());
        }
    }

    #[test]
    fn root_session_events_follow_session_scope() {
        let ev = Event::stream_started("sess-1", "root");
        assert!(is_root_session_event(&ev, "sess-1"));
        assert!(!is_root_session_event(&ev, "sess-2"));
        // Non-scoped events are root by convention.
        let unscoped = Event::max_iterations_reached(3);
        assert!(is_root_session_event(&unscoped, "sess-1"));
        let empty = Event::stream_started("", "root");
        assert!(is_root_session_event(&empty, "sess-1"));
    }

    #[test]
    fn operation_only_tags_lifecycle_kinds() {
        let ctx = Context::background().with_value(Operation(7));
        assert_eq!(operation_of(&ctx, &Event::stream_started("s", "root")), 7);
        assert_eq!(operation_of(&ctx, &Event::stream_stopped("s", "root", "normal", None)), 7);
        // Content deltas are never tagged (Go: default branch of operationEvent).
        assert_eq!(operation_of(&ctx, &Event::agent_choice("root", "s", "x", "m")), 0);
        // Unstamped ctx never tags.
        assert_eq!(operation_of(&Context::background(), &Event::stream_started("s", "root")), 0);
    }

    #[test]
    fn recall_roundtrips_through_context() {
        let ctx = Context::background();
        assert!(!is_recall(&ctx));
        assert!(is_recall(&with_recall(&ctx, true)));
        // Later value shadows earlier one, like context.WithValue.
        assert!(!is_recall(&with_recall(&with_recall(&ctx, true), false)));
    }
}