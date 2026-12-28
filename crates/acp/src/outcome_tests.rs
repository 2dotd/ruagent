//! Tests for [`PromptOutcome`](super::PromptOutcome). The pure table portions
//! of Go `TestPromptOutcomeFallbackAndFatalCodes` (outcome_test.go:333) port
//! 1:1 below; the rest of outcome_test.go drives the full Prompt integration
//! and stays pending. The remaining tests are additive observe/result cases.

use ruagent_core::chat::{FinishReason, Message as ChatMessage, MessageRole};
use ruagent_runtime::runtime::event::{
    AgentContext, Event, ERROR_CODE_CONTEXT_EXCEEDED, ERROR_CODE_HOOK_BLOCKED,
    ERROR_CODE_LOOP_DETECTED, ERROR_CODE_MODEL_ERROR, ERROR_CODE_RATE_LIMITED,
    ERROR_CODE_TOOL_FAILED,
};
use ruagent_runtime::runtime::loop_steps::{
    ERROR_CODE_MEDIA_TOO_LARGE, ERROR_CODE_REQUEST_TOO_LARGE, STREAM_STOP_REASON_MAX_ITERATIONS,
    TURN_END_REASON_NORMAL,
};
use ruagent_runtime::session;

use super::{session_not_found, PromptOutcome};
use crate::sdk::types_gen::StopReason;

/// Go `runtime.MessageAdded("root", &session.Message{Message: chat.Message{Role: assistant, FinishReason: fr}}, "root")`.
fn assistant_message_event(session_id: &str, finish_reason: Option<FinishReason>) -> Event {
    let msg = session::Message {
        id: 0,
        agent_name: "root".into(),
        message: ChatMessage {
            role: MessageRole::Assistant,
            finish_reason,
            ..Default::default()
        },
        implicit: false,
    };
    Event::message_added(session_id, &msg, "root")
}

// --- 1:1 ports of TestPromptOutcomeFallbackAndFatalCodes -------------------

#[test]
fn finish_reason_fallback_table() {
    // Go table (outcome_test.go:335): chat.FinishReason "" ↔ None;
    // "future" ↔ Other("future").
    for (finish, want) in [
        (Some(FinishReason::Length), StopReason::max_tokens()),
        (Some(FinishReason::Refusal), StopReason::refusal()),
        (None, StopReason::end_turn()),
        (
            Some(FinishReason::Other("future".into())),
            StopReason::end_turn(),
        ),
    ] {
        let mut o = PromptOutcome::new("root");
        o.observe(&assistant_message_event("root", finish));
        assert_eq!(o.result().unwrap(), want);
    }
}

#[test]
fn fatal_codes_stay_fatal_after_recoverable_diagnostic() {
    // Go: each fatal code followed by ErrorForSession("root", "later
    // recoverable diagnostic") (uncoded) keeps the fatal error.
    for code in [
        ERROR_CODE_MODEL_ERROR,
        ERROR_CODE_RATE_LIMITED,
        ERROR_CODE_CONTEXT_EXCEEDED,
        ERROR_CODE_REQUEST_TOO_LARGE,
        ERROR_CODE_MEDIA_TOO_LARGE,
        ERROR_CODE_TOOL_FAILED,
        ERROR_CODE_HOOK_BLOCKED,
        ERROR_CODE_LOOP_DETECTED,
        super::ERROR_CODE_STRUCTURED_OUTPUT_FAILED,
    ] {
        let mut o = PromptOutcome::new("root");
        o.observe(&Event::error_for_session("root", code, "fatal"));
        o.observe(&Event::error_for_session(
            "root",
            "",
            "later recoverable diagnostic",
        ));
        let err = o.result().unwrap_err();
        assert_eq!(err.code, -32603);
        assert_eq!(err.message, "Internal error");
        let data = err.data.expect("data");
        assert_eq!(data["sessionId"], "root");
        assert_eq!(data["runtimeCode"], code);
        assert_eq!(data["error"], "fatal");
    }
}

#[test]
fn budget_exceeded_root_fatal_child_ignored() {
    // Go: BudgetExceededEvent{SessionID: sid, Message: "cost ceiling reached"}
    // — "root" errors with the message, "child" is ignored (session mismatch).
    for sid in ["root", "child"] {
        let mut o = PromptOutcome::new("root");
        o.observe(&Event::BudgetExceeded {
            ctx: AgentContext::new("root"),
            session_id: sid.into(),
            budget: String::new(),
            limit: String::new(),
            used: String::new(),
            max: String::new(),
            config_path: String::new(),
            message: "cost ceiling reached".into(),
            stop_message: None,
        });
        let result = o.result();
        if sid == "root" {
            let err = result.unwrap_err();
            let data = err.data.expect("data");
            assert_eq!(data["runtimeCode"], "budget_exceeded");
            assert_eq!(data["error"], "cost ceiling reached");
        } else {
            assert_eq!(result.unwrap(), StopReason::end_turn());
        }
    }
}

// --- additive observe/result cases ------------------------------------------

#[test]
fn stream_stop_reason_normal_falls_through() {
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::stream_stopped(
        "root",
        "root",
        TURN_END_REASON_NORMAL,
        None,
    ));
    assert_eq!(o.result().unwrap(), StopReason::end_turn());
}

#[test]
fn cancellation_wins_over_fatal() {
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::error_for_session(
        "root",
        ERROR_CODE_MODEL_ERROR,
        "fatal",
    ));
    o.observe(&Event::stream_stopped("root", "root", "canceled", None));
    assert_eq!(o.result().unwrap(), StopReason::cancelled());
}

#[test]
fn stream_stop_reason_max_iterations_maps_to_max_turn_requests() {
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::stream_stopped(
        "root",
        "root",
        STREAM_STOP_REASON_MAX_ITERATIONS,
        None,
    ));
    assert_eq!(o.result().unwrap(), StopReason::max_turn_requests());
}

#[test]
fn stream_stop_error_reasons_are_fatal() {
    for reason in ["error", "hook_blocked", "loop_detected", "budget_exceeded"] {
        let mut o = PromptOutcome::new("root");
        o.observe(&Event::stream_stopped("root", "root", reason, None));
        let err = o.result().unwrap_err();
        assert_eq!(err.code, -32603);
        assert_eq!(err.message, "Internal error");
        let data = err.data.expect("data");
        assert_eq!(data["sessionId"], "root");
        assert_eq!(data["runtimeCode"], reason);
        assert_eq!(data["error"], format!("agent execution stopped: {reason}"));
    }
}

#[test]
fn fatal_beats_finish_reason_regardless_of_order() {
    // Fatal observed before the partial assistant message.
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::error_for_session(
        "root",
        ERROR_CODE_MODEL_ERROR,
        "fatal",
    ));
    o.observe(&assistant_message_event("root", Some(FinishReason::Length)));
    assert!(o.result().is_err());
    // Partial assistant message observed before the fatal.
    let mut o = PromptOutcome::new("root");
    o.observe(&assistant_message_event("root", Some(FinishReason::Length)));
    o.observe(&Event::error_for_session(
        "root",
        ERROR_CODE_MODEL_ERROR,
        "fatal",
    ));
    assert!(o.result().is_err());
}

#[test]
fn stream_stopped_finish_reason_overrides_and_keeps() {
    // Go: StreamStopped FinishReason != "" overrides the previous finish
    // reason; "" keeps it.
    let mut o = PromptOutcome::new("root");
    o.observe(&assistant_message_event("root", Some(FinishReason::Length)));
    o.observe(&Event::stream_stopped(
        "root",
        "root",
        TURN_END_REASON_NORMAL,
        Some(FinishReason::Refusal),
    ));
    assert_eq!(o.result().unwrap(), StopReason::refusal());

    let mut o = PromptOutcome::new("root");
    o.observe(&assistant_message_event("root", Some(FinishReason::Length)));
    o.observe(&Event::stream_stopped(
        "root",
        "root",
        TURN_END_REASON_NORMAL,
        None,
    ));
    assert_eq!(o.result().unwrap(), StopReason::max_tokens());
}

#[test]
fn message_added_non_assistant_ignored() {
    let mut o = PromptOutcome::new("root");
    let user_msg = session::Message::user("hi");
    o.observe(&Event::message_added("root", &user_msg, "root"));
    assert!(o.finish_reason.is_none());
    assert_eq!(o.result().unwrap(), StopReason::end_turn());
}

#[test]
fn stream_stopped_other_session_ignored() {
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::stream_stopped("child", "child", "canceled", None));
    assert!(o.stream_reason.is_empty());
    assert_eq!(o.result().unwrap(), StopReason::end_turn());
}

#[test]
fn error_other_session_and_unscoped_ignored() {
    let mut o = PromptOutcome::new("root");
    o.observe(&Event::error_for_session(
        "child",
        ERROR_CODE_MODEL_ERROR,
        "other session",
    ));
    // Unscoped runtime.Error (SessionID "") never matches a real session.
    o.observe(&Event::error_for_session(
        "",
        ERROR_CODE_MODEL_ERROR,
        "unscoped",
    ));
    assert!(o.fatal.is_none());
    assert_eq!(o.result().unwrap(), StopReason::end_turn());
}

#[test]
fn named_fatal_error_codes() {
    // The Go table covers 9 of the 10 fatal codes; routing_failed plus the
    // hook/loop/structured codes get direct coverage here.
    for code in [
        ERROR_CODE_HOOK_BLOCKED,
        ERROR_CODE_LOOP_DETECTED,
        super::ERROR_CODE_STRUCTURED_OUTPUT_FAILED,
        super::ERROR_CODE_ROUTING_FAILED,
    ] {
        let mut o = PromptOutcome::new("root");
        o.observe(&Event::error_for_session("root", code, "boom"));
        let err = o.result().unwrap_err();
        assert_eq!(err.data.expect("data")["runtimeCode"], code);
    }
}

#[test]
fn recoverable_diagnostics_then_normal_stop_ends_turn() {
    // Uncoded, unknown, and compaction codes are recoverable diagnostics.
    for code in ["", "future_diagnostic", "compaction_failed"] {
        let mut o = PromptOutcome::new("root");
        o.observe(&Event::error_for_session("root", code, "diagnostic"));
        o.observe(&Event::stream_stopped(
            "root",
            "root",
            TURN_END_REASON_NORMAL,
            None,
        ));
        assert_eq!(o.result().unwrap(), StopReason::end_turn(), "code {code:?}");
    }
}

#[test]
fn session_not_found_error_exact() {
    let err = session_not_found("s1");
    assert_eq!(err.code, -32002);
    assert_eq!(err.message, "Resource not found");
    assert_eq!(
        err.data,
        Some(serde_json::json!({
            "sessionId": "s1",
            "error": "session s1 not found",
        }))
    );
}
