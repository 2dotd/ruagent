//! Ports of `adapter_test.go`, `stream_usage_test.go`,
//! `parallel_toolcall_test.go`, the adapter rows of
//! `response_content_test.go`, `schema_enforcement_test.go` and
//! `cache_diagnostics_test.go` (response side). Standard and Beta share one
//! adapter here, so each Go pair is one test.

use super::*;
use crate::provider::oaistream::adapter::tests::events;
use crate::provider::provider_state::attach_provider_state;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{Message, MessageRole};
use serde_json::json;

pub(crate) fn sse_event(kind: &str, payload: Value) -> String {
    format!("event: {kind}\ndata: {payload}\n\n")
}

pub(crate) fn adapter(sse: &str, track: bool) -> StreamAdapter {
    StreamAdapter::new(
        events(sse, false),
        track,
        "POST",
        "https://api.anthropic.com/v1/messages",
    )
}

fn start(index: i64, block: Value) -> String {
    sse_event(
        "content_block_start",
        json!({"type": "content_block_start", "index": index, "content_block": block}),
    )
}

fn delta(index: i64, d: Value) -> String {
    sse_event(
        "content_block_delta",
        json!({"type": "content_block_delta", "index": index, "delta": d}),
    )
}

fn stop(index: i64) -> String {
    sse_event(
        "content_block_stop",
        json!({"type": "content_block_stop", "index": index}),
    )
}

fn message_start(id: &str, usage: Value) -> String {
    sse_event(
        "message_start",
        json!({"type": "message_start", "message": {"id": id, "type": "message", "role": "assistant", "model": "claude-test", "content": [], "usage": usage}}),
    )
}

fn message_delta(stop_reason: &str, usage: Value) -> String {
    sse_event(
        "message_delta",
        json!({"type": "message_delta", "delta": {"stop_reason": stop_reason}, "usage": usage}),
    )
}

fn message_stop() -> String {
    sse_event("message_stop", json!({"type": "message_stop"}))
}

pub(crate) fn interleaved_thinking_events(with_message_start: bool) -> String {
    let mut s = String::new();
    if with_message_start {
        s.push_str(&sse_event(
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_raw", "model": "claude-test", "role": "assistant", "type": "message", "content": []}}),
        ));
    }
    for part in [
        start(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        delta(
            0,
            json!({"type": "thinking_delta", "thinking": "first <plan>"}),
        ),
        delta(0, json!({"type": "thinking_delta", "thinking": " & more"})),
        delta(
            0,
            json!({"type": "signature_delta", "signature": "sig1-part1"}),
        ),
        delta(0, json!({"type": "signature_delta", "signature": "-part2"})),
        stop(0),
        start(
            1,
            json!({"type": "redacted_thinking", "data": "REDACTED_BLOB"}),
        ),
        stop(1),
        start(2, json!({"type": "text", "text": ""})),
        delta(2, json!({"type": "text_delta", "text": "Let me look."})),
        stop(2),
        start(
            3,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        delta(
            3,
            json!({"type": "signature_delta", "signature": "sig-omitted"}),
        ),
        stop(3),
        start(
            4,
            json!({"type": "tool_use", "id": "toolu_A", "name": "read_file", "input": {}}),
        ),
        delta(
            4,
            json!({"type": "input_json_delta", "partial_json": "{\"path\":"}),
        ),
        delta(
            4,
            json!({"type": "input_json_delta", "partial_json": "\"a.go\"}"}),
        ),
        stop(4),
        start(5, json!({"type": "text", "text": ""})),
        delta(5, json!({"type": "text_delta", "text": "and"})),
        stop(5),
        start(
            6,
            json!({"type": "tool_use", "id": "toolu_B", "name": "list_dir", "input": {}}),
        ),
        delta(
            6,
            json!({"type": "input_json_delta", "partial_json": "{\"dir\":\".\"}"}),
        ),
        stop(6),
        message_delta("tool_use", json!({"output_tokens": 42})),
        message_stop(),
    ] {
        s.push_str(&part);
    }
    s
}

pub(crate) fn interleaved_thinking_wire() -> Value {
    json!([
        {"type": "thinking", "thinking": "first <plan> & more", "signature": "sig1-part1-part2"},
        {"type": "redacted_thinking", "data": "REDACTED_BLOB"},
        {"type": "text", "text": "Let me look."},
        {"type": "thinking", "thinking": "", "signature": "sig-omitted"},
        {"type": "tool_use", "id": "toolu_A", "name": "read_file", "input": {"path": "a.go"}},
        {"type": "text", "text": "and"},
        {"type": "tool_use", "id": "toolu_B", "name": "list_dir", "input": {"dir": "."}}
    ])
}

/// Aggregates chunks like `pkg/runtime/streaming.go` and seals the state.
pub(crate) async fn drain(sse: &str) -> Message {
    assemble(adapter(sse, true).into_stream()).await
}

/// Go `drainStream`: one assistant message from a completion stream.
pub(crate) async fn assemble(mut a: MessageStream) -> Message {
    let mut msg = Message {
        role: MessageRole::Assistant,
        ..Default::default()
    };
    let mut state = None;
    let mut index: HashMap<String, usize> = HashMap::new();
    while let Some(r) = a.next().await {
        let r = r.unwrap();
        let Some(choice) = r.choices.first() else {
            continue;
        };
        let d = &choice.delta;
        msg.content.push_str(&d.content);
        msg.reasoning_content.push_str(&d.reasoning_content);
        if !d.thinking_signature.is_empty() {
            msg.thinking_signature = d.thinking_signature.clone();
        }
        if d.provider_state.is_some() {
            state = d.provider_state.clone();
        }
        for tc in &d.tool_calls {
            let i = *index.entry(tc.id.clone()).or_insert_with(|| {
                msg.tool_calls.push(ToolCall {
                    id: tc.id.clone(),
                    kind: tc.kind.clone(),
                    ..Default::default()
                });
                msg.tool_calls.len() - 1
            });
            if !tc.function.name.is_empty() {
                msg.tool_calls[i].function.name = tc.function.name.clone();
            }
            msg.tool_calls[i]
                .function
                .arguments
                .push_str(&tc.function.arguments);
        }
    }
    attach_provider_state(&mut msg, state);
    msg
}

#[test]
fn test_usage_from_message_records_reasoning_tokens() {
    let u = WireUsage {
        input_tokens: 100,
        output_tokens: 80,
        cache_read_input_tokens: 20,
        cache_creation_input_tokens: 10,
        thinking_tokens: 55,
        speed: String::new(),
    }
    .to_usage();
    assert_eq!(
        (
            u.input_tokens,
            u.output_tokens,
            u.cached_input_tokens,
            u.cache_write_tokens,
            u.reasoning_tokens
        ),
        (100, 80, 20, 10, 55)
    );
}

#[test]
fn test_served_tier() {
    let fast = WireUsage {
        speed: "fast".into(),
        ..Default::default()
    };
    assert_eq!(fast.to_usage().service_tier, "fast");
    let standard = WireUsage {
        speed: "standard".into(),
        ..Default::default()
    };
    assert_eq!(standard.to_usage().service_tier, "");
}

#[test]
fn test_finish_reason() {
    for (stop, saw_tool, want) in [
        ("end_turn", false, FinishReason::Stop),
        ("stop_sequence", false, FinishReason::Stop),
        ("tool_use", true, FinishReason::ToolCalls),
        ("max_tokens", false, FinishReason::Length),
        ("max_tokens", true, FinishReason::Length),
        ("model_context_window_exceeded", false, FinishReason::Length),
        ("model_context_window_exceeded", true, FinishReason::Length),
        ("refusal", false, FinishReason::Refusal),
        ("refusal", true, FinishReason::Refusal),
        ("", false, FinishReason::Stop),
        ("", true, FinishReason::ToolCalls),
        ("pause_turn", true, FinishReason::ToolCalls),
    ] {
        assert_eq!(finish_reason(stop, saw_tool), want, "{stop} {saw_tool}");
    }
}

fn usage(input: i64, cached: i64, write: i64, output: i64, reasoning: i64) -> Usage {
    Usage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_tokens: write,
        output_tokens: output,
        reasoning_tokens: reasoning,
        ..Default::default()
    }
}

#[tokio::test]
async fn test_stream_usage_preserves_cumulative_counts() {
    let start_usage = json!({"input_tokens":100,"cache_read_input_tokens":300,"cache_creation_input_tokens":20,"output_tokens":1,"output_tokens_details":{"thinking_tokens":1}});
    type Case<'a> = (&'a str, Option<Value>, Vec<Value>, Vec<Usage>);
    let cases: Vec<Case> = vec![
        (
            "output-only delta preserves start counts",
            Some(start_usage.clone()),
            vec![json!({"output_tokens":25})],
            vec![usage(100, 300, 20, 25, 1)],
        ),
        (
            "deltas replace cumulative counts",
            Some(start_usage.clone()),
            vec![
                json!({"input_tokens":150,"cache_read_input_tokens":400,"cache_creation_input_tokens":30,"output_tokens":25,"output_tokens_details":{"thinking_tokens":10}}),
                json!({"input_tokens":200,"output_tokens":40}),
            ],
            vec![usage(150, 400, 30, 25, 10), usage(200, 400, 30, 40, 10)],
        ),
        (
            "explicit zero replaces start counts",
            Some(start_usage.clone()),
            vec![
                json!({"input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":25,"output_tokens_details":{"thinking_tokens":0}}),
                json!({"output_tokens":40}),
            ],
            vec![usage(0, 0, 0, 25, 0), usage(0, 0, 0, 40, 0)],
        ),
        (
            "null counts preserve start counts",
            Some(start_usage.clone()),
            vec![
                json!({"input_tokens":null,"cache_read_input_tokens":null,"cache_creation_input_tokens":null,"output_tokens":25,"output_tokens_details":null}),
            ],
            vec![usage(100, 300, 20, 25, 1)],
        ),
        (
            "delta without message start",
            None,
            vec![
                json!({"input_tokens":100,"cache_read_input_tokens":300,"cache_creation_input_tokens":20,"output_tokens":25,"output_tokens_details":{"thinking_tokens":10}}),
            ],
            vec![usage(100, 300, 20, 25, 10)],
        ),
    ];
    for (track, raw_failure) in [(true, false), (true, true), (false, false)] {
        for (name, start_u, deltas, want) in &cases {
            let mut sse = String::new();
            if let Some(u) = start_u {
                sse.push_str(&message_start("msg_usage", u.clone()));
            }
            if raw_failure {
                // A missing block index disables raw capture, not usage tracking.
                sse.push_str(&start(1, json!({"type": "text", "text": ""})));
            }
            for d in deltas {
                sse.push_str(&message_delta("end_turn", d.clone()));
            }
            sse.push_str(&message_stop());
            let mut a = adapter(&sse, track);
            let mut snapshots = vec![];
            while let Some(r) = a.recv().await {
                let r = r.unwrap();
                if let Some(u) = r.usage {
                    snapshots.push(u);
                }
                if raw_failure {
                    assert!(
                        r.choices.iter().all(|c| c.delta.provider_state.is_none()),
                        "{name}"
                    );
                }
            }
            if !track {
                assert!(snapshots.is_empty(), "{name}");
                continue;
            }
            assert_eq!(&snapshots, want, "{name} raw_failure={raw_failure}");
        }
    }
}

#[tokio::test]
async fn test_parallel_tool_call_ids_are_not_cross_wired() {
    let sse = [
        sse_event("message_start", json!({"type": "message_start", "message": {"id": "msg_test", "model": "claude-test", "role": "assistant", "type": "message"}})),
        start(0, json!({"type": "tool_use", "id": "toolu_AAA", "name": "memory_refresh_complete", "input": {}})),
        start(1, json!({"type": "tool_use", "id": "toolu_BBB", "name": "memory_learning_add", "input": {}})),
        delta(0, json!({"type": "input_json_delta", "partial_json": "{\"refresh_id\":\"abc-"})),
        delta(1, json!({"type": "input_json_delta", "partial_json": "{\"category\":\"tool_failure\","})),
        delta(0, json!({"type": "input_json_delta", "partial_json": "def\"}"})),
        delta(1, json!({"type": "input_json_delta", "partial_json": "\"summary\":\"x\"}"})),
        stop(0),
        stop(1),
        sse_event("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})),
        message_stop(),
    ]
    .concat();
    let msg = drain(&sse).await;
    assert_eq!(msg.tool_calls.len(), 2);
    assert_eq!(msg.tool_calls[0].id, "toolu_AAA");
    assert_eq!(msg.tool_calls[0].function.name, "memory_refresh_complete");
    assert_eq!(
        msg.tool_calls[0].function.arguments,
        r#"{"refresh_id":"abc-def"}"#
    );
    assert_eq!(msg.tool_calls[1].id, "toolu_BBB");
    assert_eq!(
        msg.tool_calls[1].function.arguments,
        r#"{"category":"tool_failure","summary":"x"}"#
    );
    for tc in &msg.tool_calls {
        serde_json::from_str::<Value>(&tc.function.arguments).expect("valid JSON arguments");
    }
}

#[tokio::test]
async fn test_stream_adapter_records_raw_content_on_message_stop() {
    let msg = drain(&interleaved_thinking_events(true)).await;
    assert_eq!(msg.content, "Let me look.and");
    assert_eq!(msg.reasoning_content, "first <plan> & more");
    assert_eq!(msg.thinking_signature, "sig-omitted");
    assert_eq!(msg.tool_calls.len(), 2);
    let state = msg.provider_state.as_ref().unwrap();
    assert_eq!(state.provider, PROVIDER_STATE_NAME);
    assert_eq!(state.message_id, "msg_raw");
    assert_eq!(state.version, PROVIDER_STATE_VERSION);
    assert_eq!(state.model, "claude-test");
    assert!(!state.content_hash.is_empty());
    assert_eq!(state.content, interleaved_thinking_wire());
}

#[tokio::test]
async fn test_stream_adapter_raw_content_without_message_start() {
    let msg = drain(&interleaved_thinking_events(false)).await;
    let state = msg.provider_state.unwrap();
    assert!(state.message_id.is_empty());
    assert_eq!(state.content, interleaved_thinking_wire());
}

#[tokio::test]
async fn test_stream_adapter_no_raw_content_for_empty_response() {
    let sse = [
        message_start("msg_e", json!({})),
        message_delta("end_turn", json!({"output_tokens": 0})),
        message_stop(),
    ]
    .concat();
    assert!(drain(&sse).await.provider_state.is_none());
}

#[tokio::test]
async fn test_stream_adapter_accumulate_failure_keeps_streaming() {
    // A delta for a block that never started disables raw capture only.
    let sse = [
        message_start("msg_f", json!({})),
        delta(3, json!({"type": "text_delta", "text": "lost"})),
        start(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "text_delta", "text": "still streams"})),
        message_delta("end_turn", json!({"output_tokens": 3})),
        message_stop(),
    ]
    .concat();
    let msg = drain(&sse).await;
    assert_eq!(msg.content, "loststill streams");
    assert!(msg.provider_state.is_none());
}

#[tokio::test]
async fn cut_off_tool_input_is_recorded_as_empty_object() {
    let sse = [
        start(
            0,
            json!({"type": "tool_use", "id": "toolu_C", "name": "read_file", "input": {}}),
        ),
        delta(
            0,
            json!({"type": "input_json_delta", "partial_json": "{\"path\":"}),
        ),
        message_delta("max_tokens", json!({"output_tokens": 3})),
        message_stop(),
    ]
    .concat();
    let msg = drain(&sse).await;
    assert_eq!(
        msg.provider_state.unwrap().content,
        json!([{"type": "tool_use", "id": "toolu_C", "name": "read_file", "input": {}}])
    );
}

#[tokio::test]
async fn test_schema_enforcement_failed_is_an_error() {
    let sse = [
        start(
            0,
            json!({"type": "tool_use", "id": "t", "name": "x", "input": {}}),
        ),
        message_delta(
            STOP_REASON_SCHEMA_ENFORCEMENT_FAILED,
            json!({"output_tokens": 9}),
        ),
        message_stop(),
    ]
    .concat();
    let mut a = adapter(&sse, true);
    assert!(a.recv().await.unwrap().is_ok());
    let billed = a.recv().await.unwrap().unwrap();
    assert_eq!(
        billed.usage.unwrap().output_tokens,
        9,
        "the failed response's usage is reported first"
    );
    let err = a.recv().await.unwrap().unwrap_err().to_string();
    assert!(err.contains(SCHEMA_ENFORCEMENT_FAILED), "{err}");
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn in_band_error_event_maps_to_status() {
    let sse = [
        message_start("m", json!({})),
        sse_event("error", json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}})),
    ]
    .concat();
    let mut a = adapter(&sse, true);
    assert!(a.recv().await.unwrap().is_ok());
    match a.recv().await.unwrap().unwrap_err() {
        Error::Status {
            status, message, ..
        } => {
            assert_eq!(status, 529);
            assert!(
                message.contains("overloaded_error: Overloaded"),
                "{message}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn ping_is_skipped_and_unknown_delta_errors() {
    let sse = [
        sse_event("ping", json!({"type": "ping"})),
        start(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "citations_delta", "citation": {}})),
    ]
    .concat();
    let mut a = adapter(&sse, true);
    let first = a.recv().await.unwrap().unwrap();
    assert_eq!(first.object, "chat.completion.chunk");
    assert_eq!(first.choices[0].delta.role, "assistant");
    let err = a.recv().await.unwrap().unwrap_err().to_string();
    assert!(err.contains("unknown delta type: citations_delta"), "{err}");
}

#[tokio::test]
async fn message_start_carries_id_and_model() {
    let sse = [
        message_start("msg_1", json!({"input_tokens": 3})),
        message_stop(),
    ]
    .concat();
    let mut a = adapter(&sse, true);
    let r = a.recv().await.unwrap().unwrap();
    assert_eq!((r.id.as_str(), r.model.as_str()), ("msg_1", "claude-test"));
    let stop = a.recv().await.unwrap().unwrap();
    assert!(stop.id.is_empty());
    assert_eq!(stop.choices[0].finish_reason, Some(FinishReason::Stop));
}

#[tokio::test]
async fn fallback_marker_supersedes_tool_calls() {
    let sse = [
        start(
            0,
            json!({"type": "tool_use", "id": "t", "name": "x", "input": {}}),
        ),
        start(
            1,
            json!({"type": "fallback", "from": {"model": "a"}, "to": {"model": "b"}}),
        ),
        start(2, json!({"type": "text", "text": "hi"})),
        sse_event(
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": null}}),
        ),
        message_stop(),
    ]
    .concat();
    let mut a = adapter(&sse, false);
    let mut finish = None;
    while let Some(r) = a.recv().await {
        if let Some(f) = r.unwrap().choices[0].finish_reason.clone() {
            finish = Some(f);
        }
    }
    assert_eq!(finish, Some(FinishReason::Stop));
}

#[tokio::test]
async fn cache_diagnostics_are_recorded_on_the_state() {
    // Go TestCacheDiagnostics_MissWithoutTokensKeepsReason / _EmptyResponse.
    let diag = |d: Value| {
        [
            sse_event("message_start", json!({"type": "message_start", "message": {"id": "msg_d", "model": "m", "content": [], "diagnostics": d}})),
            message_delta("end_turn", json!({"output_tokens": 0})),
            message_stop(),
        ]
        .concat()
    };
    let msg = drain(&diag(
        json!({"cache_miss_reason": {"type": "system_changed"}}),
    ))
    .await;
    let state = msg.provider_state.unwrap();
    assert_eq!(state.message_id, "msg_d");
    assert_eq!(state.content, json!([]));
    assert_eq!(
        state.cache_diagnostics,
        Some(CacheDiagnostics {
            reason: "system_changed".into(),
            missed_input_tokens: 0
        })
    );
    let msg = drain(&diag(
        json!({"cache_miss_reason": {"type": "tools_changed", "cache_missed_input_tokens": 120}}),
    ))
    .await;
    assert_eq!(
        msg.provider_state
            .unwrap()
            .cache_diagnostics
            .unwrap()
            .missed_input_tokens,
        120
    );
    assert!(drain(&diag(json!({}))).await.provider_state.is_none());
}
