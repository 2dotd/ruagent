//! Ports of `response_content_test.go` (replay rows) and
//! `recovered_content_test.go`.

use super::*;
use crate::provider::anthropic::adapter::tests::{
    drain, interleaved_thinking_events, interleaved_thinking_wire,
};
use crate::provider::provider_state::attach_provider_state;
use ruagent_core::chat::{MessageRole, ProviderState};
use ruagent_core::tools::ToolCall;
use serde_json::json;

fn sealed(raw: Value, m: Message) -> Message {
    let mut m = Message {
        role: MessageRole::Assistant,
        ..m
    };
    attach_provider_state(
        &mut m,
        Some(ProviderState {
            provider: PROVIDER_STATE_NAME.into(),
            version: 1,
            content: raw,
            ..Default::default()
        }),
    );
    m
}

fn read_call(id: &str) -> ToolCall {
    ToolCall::function(id, "read", "{}")
}

fn reseal(m: &mut Message) {
    let s = m.provider_state.take();
    attach_provider_state(m, s);
}

#[tokio::test]
async fn test_replay_content_exact_round_trip() {
    let msg = drain(&interleaved_thinking_events(true)).await;
    for beta in [false, true] {
        let blocks = replay_content(&msg, beta).unwrap().expect("replayable");
        assert_eq!(Value::Array(blocks), interleaved_thinking_wire());
    }
}

#[tokio::test]
async fn test_replay_content_survives_json_round_trip() {
    let msg = drain(&interleaved_thinking_events(true)).await;
    let restored: Message = serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
    let blocks = replay_content(&restored, false)
        .unwrap()
        .expect("replayable");
    assert_eq!(Value::Array(blocks), interleaved_thinking_wire());
}

#[tokio::test]
async fn test_replay_content_falls_back_when_not_replayable() {
    type Mutate = fn(&mut Message);
    let cases: [(&str, Mutate); 10] = [
        ("no state", |m| m.provider_state = None),
        ("other provider", |m| {
            m.provider_state.as_mut().unwrap().provider = "openai".into()
        }),
        ("unsealed state", |m| {
            m.provider_state.as_mut().unwrap().content_hash.clear()
        }),
        ("user edited text", |m| m.content.push_str(" (edited)")),
        ("hook redacted thinking", |m| {
            m.reasoning_content = "[REDACTED]".into()
        }),
        ("hook rewrote arguments", |m| {
            m.tool_calls[0].function.arguments = r#"{"path":"/etc/passwd"}"#.into()
        }),
        ("sanitized tool name", |m| {
            m.tool_calls[0].function.name = "read_file_safe".into();
            reseal(m);
        }),
        ("refusal dropped calls", |m| {
            m.tool_calls.clear();
            reseal(m);
        }),
        ("xml fallback added calls", |m| {
            m.tool_calls.push(ToolCall::function("xml_1", "extra", ""));
            reseal(m);
        }),
        ("calls reordered", |m| {
            m.tool_calls.swap(0, 1);
            reseal(m);
        }),
    ];
    for (name, mutate) in cases {
        let mut msg = drain(&interleaved_thinking_events(true)).await;
        mutate(&mut msg);
        for beta in [false, true] {
            assert_eq!(replay_content(&msg, beta).unwrap(), None, "{name}");
        }
    }
}

#[tokio::test]
async fn test_replay_content_falls_back_when_raw_drifted_before_sealing() {
    type Mutate = fn(&mut Message);
    let cases: [(&str, Mutate); 4] = [
        ("media marker stripped from text", |m| {
            m.content = "Let me look.".into()
        }),
        ("reasoning rewritten", |m| {
            m.reasoning_content = "[REDACTED]".into()
        }),
        ("arguments rewritten", |m| {
            m.tool_calls[0].function.arguments = r#"{"path":"/etc/passwd"}"#.into()
        }),
        ("tool name sanitized", |m| {
            m.tool_calls[0].function.name = "read_file_safe".into()
        }),
    ];
    for (name, mutate) in cases {
        let mut msg = drain(&interleaved_thinking_events(true)).await;
        mutate(&mut msg);
        reseal(&mut msg);
        assert!(
            replayable_provider_state(&msg, PROVIDER_STATE_NAME).is_some(),
            "{name}: hash matches"
        );
        for beta in [false, true] {
            assert_eq!(replay_content(&msg, beta).unwrap(), None, "{name}");
        }
    }
}

#[tokio::test]
async fn test_replay_content_arguments_compare_as_json() {
    let mut msg = drain(&interleaved_thinking_events(true)).await;
    msg.tool_calls[0].function.arguments = r#"{ "path" : "a.go" }"#.into();
    reseal(&mut msg);
    assert!(replay_content(&msg, false).unwrap().is_some());

    // A cut-off call: unparsable arguments and an empty raw input are both `{}`.
    let msg = sealed(
        json!([{"type": "tool_use", "id": "toolu_C", "name": "read_file", "input": {}}]),
        Message {
            tool_calls: vec![ToolCall::function("toolu_C", "read_file", r#"{"path":"#)],
            ..Default::default()
        },
    );
    let blocks = replay_content(&msg, false).unwrap().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["id"], "toolu_C");
}

#[test]
fn test_replay_content_rejects_malformed_state() {
    // Go's "invalid json" row cannot exist: the state holds a parsed value.
    for (name, raw) in [
        ("not an array", json!({"type": "text", "text": "x"})),
        (
            "unknown block type",
            json!([{"type": "text", "text": "x"}, {"type": "hologram", "data": "?"}]),
        ),
    ] {
        let msg = sealed(raw, Message::assistant("x"));
        for beta in [false, true] {
            assert!(replay_content(&msg, beta).is_err(), "{name}");
        }
    }
}

#[test]
fn test_replay_content_skips_blocks_the_api_rejects() {
    let msg = sealed(
        json!([
            {"type": "thinking", "thinking": "cut off", "signature": ""},
            {"type": "text", "text": ""},
            {"type": "text", "text": "done"}
        ]),
        Message {
            content: "done".into(),
            reasoning_content: "cut off".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        replay_content(&msg, false).unwrap(),
        Some(vec![json!({"type": "text", "text": "done"})])
    );

    let msg = sealed(
        json!([{"type": "text", "text": ""}]),
        Message::assistant(""),
    );
    assert_eq!(
        replay_content(&msg, false).unwrap(),
        None,
        "nothing left is not an error"
    );
}

#[test]
fn test_replay_content_omitted_thinking_stays_thinking() {
    let msg = sealed(
        json!([{"type": "thinking", "thinking": "", "signature": "sig-omitted"}, {"type": "text", "text": "ok"}]),
        Message {
            content: "ok".into(),
            thinking_signature: "sig-omitted".into(),
            ..Default::default()
        },
    );
    let blocks = replay_content(&msg, false).unwrap().unwrap();
    assert_eq!(
        blocks[0],
        json!({"type": "thinking", "thinking": "", "signature": "sig-omitted"})
    );
}

#[test]
fn replay_drops_null_response_fields_and_keeps_beta_blocks_on_beta_only() {
    let msg = sealed(
        json!([{"type": "text", "text": "hi", "citations": null}]),
        Message::assistant("hi"),
    );
    assert_eq!(
        replay_content(&msg, false).unwrap(),
        Some(vec![json!({"type": "text", "text": "hi"})])
    );

    let compaction = sealed(
        json!([{"type": "compaction", "content": "c"}]),
        Message::assistant(""),
    );
    assert!(replay_content(&compaction, false).is_err());
    assert!(replay_content(&compaction, true).unwrap().is_some());
}

fn recovered(raw: Value, m: Message) -> Message {
    let mut m = sealed(raw, m);
    // Edited after recording: the hash no longer matches.
    m.provider_state.as_mut().unwrap().content_hash = "stale".into();
    m
}

#[test]
fn test_recovered_content_preserves_text_boundaries() {
    for fallback in [false, true] {
        let mut blocks = vec![json!({"type": "text", "text": "before "})];
        if fallback {
            blocks = vec![
                json!({"type": "thinking", "thinking": "declined", "signature": "old"}),
                json!({"type": "text", "text": "before "}),
                json!({"type": "tool_use", "id": "declined", "name": "read", "input": {}}),
                json!({"type": "fallback", "from": {"model": "claude-opus-4-8"}, "to": {"model": "claude-sonnet-4-6"}, "trigger": {"type": "refusal", "category": "cyber"}}),
            ];
        }
        blocks.extend([
            json!({"type": "thinking", "thinking": "plan", "signature": "sig-intact"}),
            json!({"type": "redacted_thinking", "data": "opaque"}),
            json!({"type": "text", "text": "middle", "citations": []}),
            json!({"type": "tool_use", "id": "t1", "name": "read\" path=\"x", "input": {"token": "secret"}}),
            json!({"type": "text", "text": " after"}),
        ]);
        let raw = Value::Array(blocks);
        let turn = recovered(
            raw.clone(),
            Message {
                content: "before middle after".into(),
                reasoning_content: "plan".into(),
                thinking_signature: "sig-intact".into(),
                tool_calls: vec![ToolCall::function(
                    "t1",
                    "read",
                    r#"{"token":"[REDACTED]"}"#,
                )],
                ..Default::default()
            },
        );
        let before = serde_json::to_string(&turn).unwrap();
        for beta in [false, true] {
            let got = recovered_params(&turn, false, beta).expect("recoverable");
            let want = project_server_fallback(&raw, beta)
                .to_string()
                .replace(r#"read\" path=\"x"#, "read")
                .replace(r#""secret""#, r#""[REDACTED]""#);
            assert_eq!(
                Value::Array(got),
                serde_json::from_str::<Value>(&want).unwrap(),
                "fallback={fallback} beta={beta}"
            );
        }
        assert_eq!(
            serde_json::to_string(&turn).unwrap(),
            before,
            "recorded history is not mutated"
        );
    }
}

#[test]
fn test_recovered_content_text_edits() {
    let edited = || Message {
        content: "edited".into(),
        reasoning_content: "plan".into(),
        tool_calls: vec![read_call("t1")],
        ..Default::default()
    };
    let want = json!([{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"edited"},{"type":"tool_use","id":"t1","name":"read","input":{}}]);
    for (name, text) in [
        ("single block", Some(json!({"type": "text", "text": "old"}))),
        ("no block", None),
    ] {
        let mut raw = vec![json!({"type":"thinking","thinking":"plan","signature":"sig"})];
        raw.extend(text);
        raw.push(json!({"type":"tool_use","id":"t1","name":"read","input":{}}));
        let turn = recovered(Value::Array(raw), edited());
        for beta in [false, true] {
            assert_eq!(
                recovered_params(&turn, false, beta).map(Value::Array),
                Some(want.clone()),
                "{name}"
            );
        }
    }

    let turn = recovered(
        json!([{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"old"}]),
        Message {
            reasoning_content: "plan".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        recovered_content(&turn, false, false).map(Value::Array),
        Some(
            json!([{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":""}])
        ),
        "cleared text block"
    );

    let turn = recovered(
        json!([{"type":"thinking","thinking":"plan","signature":"sig"}]),
        Message {
            content: "edited".into(),
            reasoning_content: "plan".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        recovered_params(&turn, false, false).map(Value::Array),
        Some(
            json!([{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"edited"}])
        ),
        "no text or tools"
    );

    for (name, raw) in [
        (
            "text before thinking",
            json!([{"type":"text","text":"old"},{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"tool_use","id":"t1","name":"read","input":{}}]),
        ),
        (
            "text before redacted thinking",
            json!([{"type":"text","text":"old"},{"type":"redacted_thinking","data":"opaque"},{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"tool_use","id":"t1","name":"read","input":{}}]),
        ),
        (
            "insertion before thinking",
            json!([{"type":"tool_use","id":"t1","name":"read","input":{}},{"type":"thinking","thinking":"plan","signature":"sig"}]),
        ),
        (
            "insertion before redacted thinking",
            json!([{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"tool_use","id":"t1","name":"read","input":{}},{"type":"redacted_thinking","data":"opaque"}]),
        ),
        (
            "ambiguous text edit",
            json!([{"type":"text","text":"before"},{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"after"},{"type":"tool_use","id":"t1","name":"read","input":{}}]),
        ),
    ] {
        let turn = recovered(raw, edited());
        for beta in [false, true] {
            assert_eq!(recovered_params(&turn, false, beta), None, "{name}");
        }
    }
}

#[test]
fn test_recorded_thinking_and_projection() {
    let m = |raw: Value, version: i64| Message {
        provider_state: Some(ProviderState {
            provider: PROVIDER_STATE_NAME.into(),
            version,
            content: raw,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(recorded_thinking(&m(
        json!([{"type": "thinking", "signature": "s"}]),
        1
    )));
    assert!(recorded_thinking(&m(
        json!([{"type": "redacted_thinking", "data": "d"}]),
        1
    )));
    assert!(!recorded_thinking(&m(
        json!([{"type": "thinking", "signature": ""}]),
        1
    )));
    assert!(
        recorded_thinking(&m(json!([]), PROVIDER_STATE_VERSION + 1)),
        "newer formats are assumed to think"
    );
    assert!(
        recorded_thinking(&m(json!({}), 1)),
        "unreadable states are assumed to think"
    );

    // Before the final marker only text, answered server tools and markers stay.
    let raw = json!([
        {"type": "thinking", "signature": "s"},
        {"type": "server_tool_use", "id": "s1"},
        {"type": "web_search_tool_result", "tool_use_id": "s1"},
        {"type": "server_tool_use", "id": "s2"},
        {"type": "connector_text", "text": "c"},
        {"type": "fallback", "to": {"model": "b"}},
        {"type": "thinking", "signature": "kept"}
    ]);
    assert_eq!(
        project_server_fallback(&raw, true),
        json!([
            {"type": "server_tool_use", "id": "s1"},
            {"type": "web_search_tool_result", "tool_use_id": "s1"},
            {"type": "fallback", "to": {"model": "b"}},
            {"type": "thinking", "signature": "kept"}
        ])
    );
    assert_eq!(
        project_server_fallback(&raw, false)
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let plain = json!([{"type": "text", "text": "x"}]);
    assert_eq!(project_server_fallback(&plain, true), plain);
}

#[test]
fn tool_use_input_keeps_large_integers_and_rejects_non_objects() {
    for (args, want) in [
        (
            r#"{"id":9007199254740993,"nested":{"ids":[1234567890123456789]}}"#,
            r#"{"id":9007199254740993,"nested":{"ids":[1234567890123456789]}}"#,
        ),
        ("[1]", "{}"),
        (r#"{"a":1} x"#, "{}"),
        ("null", "{}"),
        ("", "{}"),
    ] {
        assert_eq!(tool_use_input(args).to_string(), want, "{args}");
    }
}
