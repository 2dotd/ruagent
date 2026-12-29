//! Ports of `response_stream_test.go`, `response_stream_terminal_test.go`,
//! `tool_choice_responses_test.go`, the `client_test.go`
//! ConvertMessagesToResponseInput rows and Responses request-shape tests.

use super::*;
use crate::provider::oaistream::adapter::tests::events as sse_events;
use crate::provider::openai::client::tests::{client, last_body, mc, server};
use crate::provider::options;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::time::Duration;

fn adapter(events: &[Value], track: bool) -> ResponseStreamAdapter {
    let sse: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    ResponseStreamAdapter::new(sse_events(&sse, false), track)
}

async fn next(a: &mut ResponseStreamAdapter) -> MessageStreamResponse {
    a.recv().await.expect("event").expect("no error")
}

fn tool_calls_completed(id: &str) -> Value {
    json!({"type": "response.completed", "response": {
        "id": id,
        "output": [{"type": "function_call"}],
        "usage": {"input_tokens": 8, "output_tokens": 12, "total_tokens": 20,
                  "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}},
    }})
}

fn added(item_id: &str, call_id: &str, name: &str) -> Value {
    json!({"type": "response.output_item.added", "item_id": item_id,
           "item": {"type": "function_call", "id": item_id, "call_id": call_id, "name": name}})
}

fn args_delta(item_id: &str, d: &str) -> Value {
    json!({"type": "response.function_call_arguments.delta", "item_id": item_id, "delta": d})
}

fn args_done(item_id: &str, name: &str, args: &str) -> Value {
    json!({"type": "response.function_call_arguments.done", "item_id": item_id, "name": name, "arguments": args})
}

fn item_done(item_id: &str, call_id: &str, name: &str, args: &str) -> Value {
    json!({"type": "response.output_item.done", "item_id": item_id,
           "item": {"type": "function_call", "id": item_id, "call_id": call_id, "name": name, "arguments": args, "status": "completed"}})
}

/// Go `drainToolCalls`: names overwrite, argument bytes append.
async fn drain_tool_calls(
    a: &mut ResponseStreamAdapter,
) -> (BTreeMap<String, (String, String)>, Option<FinishReason>) {
    let mut calls: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut finish = None;
    while let Some(r) = a.recv().await {
        for c in r.unwrap().choices {
            if c.finish_reason.is_some() {
                finish = c.finish_reason.clone();
            }
            for tc in c.delta.tool_calls {
                let e = calls.entry(tc.id.clone()).or_default();
                if !tc.function.name.is_empty() {
                    e.0 = tc.function.name.clone();
                }
                e.1.push_str(&tc.function.arguments);
            }
        }
    }
    (calls, finish)
}

async fn drain_content(a: &mut ResponseStreamAdapter) -> (String, Option<FinishReason>) {
    let (mut text, mut finish) = (String::new(), None);
    while let Some(r) = a.recv().await {
        for c in r.unwrap().choices {
            if c.finish_reason.is_some() {
                finish = c.finish_reason.clone();
            }
            text.push_str(&c.delta.content);
        }
    }
    (text, finish)
}

#[tokio::test]
async fn response_stream_function_call_name() {
    for (name, top, item_name, want) in [
        ("item name", None, Some("shell"), Some("shell")),
        ("top-level name", Some(json!("shell")), None, Some("shell")),
        (
            "top-level name takes precedence",
            Some(json!("shell")),
            Some("other"),
            Some("shell"),
        ),
        (
            "empty top-level name",
            Some(json!("")),
            Some("shell"),
            Some("shell"),
        ),
        (
            "null top-level name",
            Some(Value::Null),
            Some("shell"),
            Some("shell"),
        ),
        (
            "numeric top-level name",
            Some(json!(42)),
            Some("shell"),
            Some("shell"),
        ),
        (
            "object top-level name",
            Some(json!({"name": "other"})),
            Some("shell"),
            Some("shell"),
        ),
        (
            "array top-level name",
            Some(json!(["other"])),
            Some("shell"),
            Some("shell"),
        ),
        ("missing names", None, None, None),
    ] {
        let mut item = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1"});
        if let Some(n) = item_name {
            item["name"] = json!(n);
        }
        let mut add = json!({"type": "response.output_item.added", "item": item});
        if let Some(t) = top {
            add["name"] = t;
        }
        let args = r#"{"cmd":"ls"}"#;
        let mut a = adapter(&[args_delta("fc_1", args), add], true);
        assert!(next(&mut a).await.choices.is_empty(), "{name}");
        let r = next(&mut a).await;
        match want {
            None => assert!(r.choices.is_empty(), "{name}"),
            Some(w) => {
                let tc = &r.choices[0].delta.tool_calls[0];
                assert_eq!(tc.id, "call_1", "{name}");
                assert_eq!(tc.kind, "function", "{name}");
                assert_eq!(tc.function.name, w, "{name}");
                assert_eq!(tc.function.arguments, args, "{name}");
            }
        }
        assert!(a.recv().await.is_none(), "{name}");
    }
}

#[tokio::test]
async fn response_stream_arguments_only_in_done_event() {
    let args = r#"{"cmd":"ls -la"}"#;
    let mut a = adapter(
        &[
            added("fc_1", "call_1", "shell"),
            args_done("fc_1", "shell", args),
            item_done("fc_1", "call_1", "shell", args),
            tool_calls_completed("r"),
        ],
        true,
    );
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.tool_calls[0].function.name, "shell");
    assert_eq!(r.choices[0].delta.tool_calls[0].function.arguments, "");
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.tool_calls[0].id, "call_1");
    assert_eq!(r.choices[0].delta.tool_calls[0].function.arguments, args);
    assert!(
        next(&mut a).await.choices.is_empty(),
        "snapshot must not duplicate"
    );
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].finish_reason, Some(FinishReason::ToolCalls));
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn response_stream_late_delta_after_arguments_done_ignored() {
    let args = r#"{"cmd":"ls -la"}"#;
    let mut a = adapter(
        &[
            added("fc_1", "call_1", "shell"),
            args_done("fc_1", "shell", args),
            args_delta("fc_1", "EXTRA"),
            item_done("fc_1", "call_1", "shell", args),
            tool_calls_completed("r"),
        ],
        true,
    );
    next(&mut a).await;
    assert_eq!(
        next(&mut a).await.choices[0].delta.tool_calls[0]
            .function
            .arguments,
        args
    );
    assert!(next(&mut a).await.choices.is_empty(), "late delta ignored");
    assert!(
        next(&mut a).await.choices.is_empty(),
        "snapshot not duplicated"
    );
    assert_eq!(
        next(&mut a).await.choices[0].finish_reason,
        Some(FinishReason::ToolCalls)
    );
}

#[tokio::test]
async fn response_stream_arguments_only_in_output_item_done_snapshot() {
    let args = r#"{"path":"main.go"}"#;
    let mut a = adapter(
        &[
            added("fc_1", "call_1", "read_file"),
            json!({"type": "response.function_call_arguments.done", "item_id": "fc_1"}),
            item_done("fc_1", "call_1", "read_file", args),
            tool_calls_completed("r"),
        ],
        true,
    );
    next(&mut a).await;
    assert!(next(&mut a).await.choices.is_empty());
    let r = next(&mut a).await;
    assert_eq!(r.choices[0].delta.tool_calls[0].id, "call_1");
    assert_eq!(r.choices[0].delta.tool_calls[0].function.arguments, args);
    assert_eq!(
        next(&mut a).await.choices[0].finish_reason,
        Some(FinishReason::ToolCalls)
    );
}

#[tokio::test]
async fn response_stream_streamed_deltas_not_duplicated_by_done_events() {
    let args = r#"{"cmd":"go test ./..."}"#;
    for late in [false, true] {
        let mut evs = vec![
            added("fc_1", "call_1", "shell"),
            args_delta("fc_1", r#"{"cmd":"go test"#),
            args_delta("fc_1", r#" ./..."}"#),
            args_done("fc_1", "shell", args),
        ];
        if late {
            evs.push(args_delta("fc_1", "EXTRA"));
        }
        evs.push(item_done("fc_1", "call_1", "shell", args));
        evs.push(tool_calls_completed("r"));
        let (calls, finish) = drain_tool_calls(&mut adapter(&evs, true)).await;
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls["call_1"],
            ("shell".to_owned(), args.to_owned()),
            "late={late}"
        );
        assert_eq!(finish, Some(FinishReason::ToolCalls));
    }
}

#[tokio::test]
async fn response_stream_interleaved_calls_mixed_argument_delivery() {
    let (a_args, b_args) = (r#"{"cmd":"ls"}"#, r#"{"path":"go.mod"}"#);
    let evs = vec![
        added("fc_a", "call_a", "shell"),
        added("fc_b", "call_b", "read_file"),
        args_delta("fc_a", a_args),
        args_done("fc_b", "read_file", b_args),
        args_done("fc_a", "shell", a_args),
        item_done("fc_a", "call_a", "shell", a_args),
        item_done("fc_b", "call_b", "read_file", b_args),
        tool_calls_completed("r"),
    ];
    let (calls, finish) = drain_tool_calls(&mut adapter(&evs, true)).await;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls["call_a"], ("shell".to_owned(), a_args.to_owned()));
    assert_eq!(calls["call_b"], ("read_file".to_owned(), b_args.to_owned()));
    assert_eq!(finish, Some(FinishReason::ToolCalls));
}

#[tokio::test]
async fn response_stream_final_arguments_buffered_before_output_item_added() {
    let args = r#"{"cmd":"ls"}"#;
    let cases = vec![
        (
            "arguments done then output item added",
            vec![args_done("fc_1", "shell", args)],
        ),
        (
            "late delta after arguments done is ignored",
            vec![
                args_done("fc_1", "shell", args),
                args_delta("fc_1", "EXTRA"),
            ],
        ),
        (
            "arguments done replaces partially buffered deltas",
            vec![
                args_delta("fc_1", r#"{"cmd":"#),
                args_done("fc_1", "shell", args),
            ],
        ),
    ];
    for (name, mut evs) in cases {
        evs.push(added("fc_1", "call_1", "shell"));
        evs.push(item_done("fc_1", "call_1", "shell", args));
        evs.push(tool_calls_completed("r"));
        let (calls, finish) = drain_tool_calls(&mut adapter(&evs, true)).await;
        assert_eq!(calls.len(), 1, "{name}");
        assert_eq!(
            calls["call_1"],
            ("shell".to_owned(), args.to_owned()),
            "{name}"
        );
        assert_eq!(finish, Some(FinishReason::ToolCalls), "{name}");
    }
}

fn message_done(output_index: i64, id: &str, parts: Value) -> Value {
    json!({"type": "response.output_item.done", "output_index": output_index,
           "item": {"type": "message", "id": id, "role": "assistant", "content": parts}})
}

fn completed() -> Value {
    json!({"type": "response.completed", "response": {"id": "r", "output": [{"type": "message"}]}})
}

#[tokio::test]
async fn response_stream_copilot_unstable_item_ids_output_text_not_duplicated() {
    let text = r#"{"answer":"structured","confidence":0.9}"#;
    // Deltas and done carry different item IDs but the same output_index.
    let evs = vec![
        json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "message", "id": "msg_A", "role": "assistant"}}),
        json!({"type": "response.content_part.added", "item_id": "msg_B", "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": ""}}),
        json!({"type": "response.output_text.delta", "item_id": "msg_C", "output_index": 0, "content_index": 0, "delta": &text[..10]}),
        json!({"type": "response.output_text.delta", "item_id": "msg_D", "output_index": 0, "content_index": 0, "delta": &text[10..]}),
        message_done(0, "msg_E", json!([{"type": "output_text", "text": text}])),
        completed(),
    ];
    let (got, finish) = drain_content(&mut adapter(&evs, true)).await;
    assert_eq!(got, text);
    assert_eq!(finish, Some(FinishReason::Stop));

    // Without deltas the snapshot is the only source of the text.
    let evs = vec![
        json!({"type": "response.content_part.added", "item_id": "msg_B", "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": text}}),
        message_done(0, "msg_E", json!([{"type": "output_text", "text": text}])),
        completed(),
    ];
    assert_eq!(drain_content(&mut adapter(&evs, true)).await.0, text);

    // A sibling output at another index keeps its snapshot fallback.
    let second = "A second, distinct message.";
    let evs = vec![
        json!({"type": "response.output_text.delta", "item_id": "x", "output_index": 0, "content_index": 0, "delta": text}),
        message_done(0, "y", json!([{"type": "output_text", "text": text}])),
        message_done(1, "z", json!([{"type": "output_text", "text": second}])),
        completed(),
    ];
    assert_eq!(
        drain_content(&mut adapter(&evs, true)).await.0,
        format!("{text}{second}")
    );
}

#[tokio::test]
async fn response_stream_refusal() {
    let evs = vec![
        json!({"type": "response.refusal.delta", "item_id": "m", "output_index": 0, "content_index": 0, "delta": "I can't help."}),
        message_done(
            0,
            "m",
            json!([{"type": "refusal", "refusal": "I can't help."}]),
        ),
        completed(),
    ];
    let (got, finish) = drain_content(&mut adapter(&evs, true)).await;
    assert_eq!(got, "I can't help.");
    assert_eq!(finish, Some(FinishReason::Refusal));

    // Refusal only in the snapshot.
    let evs = vec![
        message_done(0, "m", json!([{"type": "refusal", "refusal": "No."}])),
        completed(),
    ];
    let (got, finish) = drain_content(&mut adapter(&evs, true)).await;
    assert_eq!(got, "No.");
    assert_eq!(finish, Some(FinishReason::Refusal));
}

#[tokio::test]
async fn response_stream_snapshot_parts() {
    // Part 0 streamed, part 1 only in the snapshot: add only part 1.
    let evs = vec![
        json!({"type": "response.output_text.delta", "item_id": "m", "output_index": 0, "content_index": 0, "delta": "one "}),
        message_done(
            0,
            "m",
            json!([{"type": "output_text", "text": "one "}, {"type": "output_text", "text": "two"}]),
        ),
        completed(),
    ];
    assert_eq!(drain_content(&mut adapter(&evs, true)).await.0, "one two");

    // Deltas without content_index: the whole output counts as emitted.
    let evs = vec![
        json!({"type": "response.output_text.delta", "item_id": "m", "delta": "all"}),
        message_done(
            0,
            "m",
            json!([{"type": "output_text", "text": "all"}, {"type": "output_text", "text": "more"}]),
        ),
        completed(),
    ];
    assert_eq!(drain_content(&mut adapter(&evs, true)).await.0, "all");
}

#[tokio::test]
async fn reasoning_deltas_and_structural_events() {
    let evs = vec![
        json!({"type": "response.created", "response": {"id": "r"}}),
        json!({"type": "response.reasoning_summary_text.delta", "item_id": "rs", "delta": "think"}),
        json!({"type": "response.reasoning_text.delta", "item_id": "rs", "delta": "ing"}),
        json!({"type": "response.some_future_event"}),
        completed(),
    ];
    let mut a = adapter(&evs, true);
    assert!(next(&mut a).await.choices.is_empty());
    assert_eq!(
        next(&mut a).await.choices[0].delta.reasoning_content,
        "think"
    );
    assert_eq!(next(&mut a).await.choices[0].delta.reasoning_content, "ing");
    assert!(
        next(&mut a).await.choices.is_empty(),
        "unknown events are ignored"
    );
}

// --- response_stream_terminal_test.go ---

#[tokio::test]
async fn response_stream_incomplete_max_output_tokens() {
    let ev = json!({"type": "response.incomplete", "response": {
        "id": "resp_123", "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}, "output": [],
        "usage": {"input_tokens": 8212, "output_tokens": 4000, "total_tokens": 12212,
                  "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 8209},
                  "output_tokens_details": {"reasoning_tokens": 4000}}}});
    let r = next(&mut adapter(&[ev], true)).await;
    assert_eq!(r.choices[0].finish_reason, Some(FinishReason::Length));
    let u = r.usage.unwrap();
    assert_eq!(
        (
            u.output_tokens,
            u.reasoning_tokens,
            u.cache_write_tokens,
            u.input_tokens
        ),
        (4000, 4000, 8209, 3)
    );
}

#[tokio::test]
async fn response_stream_incomplete_content_filter() {
    let ev = json!({"type": "response.incomplete", "response": {"id": "r", "incomplete_details": {"reason": "content_filter"}, "output": []}});
    let r = next(&mut adapter(&[ev], true)).await;
    assert_eq!(r.choices[0].finish_reason, Some(FinishReason::Refusal));
}

#[tokio::test]
async fn response_stream_failed_returns_error() {
    let ev = json!({"type": "response.failed", "response": {"id": "resp_789", "status": "failed",
                    "error": {"code": "server_error", "message": "upstream exploded"}}});
    let mut a = adapter(&[ev], true);
    let msg = a.recv().await.unwrap().unwrap_err().to_string();
    for want in ["server_error", "upstream exploded", "resp_789"] {
        assert!(msg.contains(want), "{msg}");
    }
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn response_stream_failed_reports_usage_first() {
    let ev = json!({"type": "response.failed", "response": {"id": "resp_789", "status": "failed",
                    "error": {"code": "server_error", "message": "upstream exploded"},
                    "usage": {"input_tokens": 10, "output_tokens": 7, "total_tokens": 17}}});
    let mut a = adapter(&[ev], true);
    let r = next(&mut a).await;
    assert_eq!(
        r,
        MessageStreamResponse {
            usage: Some(Usage {
                input_tokens: 10,
                output_tokens: 7,
                ..Default::default()
            }),
            ..Default::default()
        }
    );
    assert!(a
        .recv()
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("upstream exploded"));
    assert!(a.recv().await.is_none());
}

#[tokio::test]
async fn response_stream_failed_overloaded_is_retryable() {
    for (headers, want) in [
        (
            json!({"retry-after": "330", "retry-after-ms": "330000"}),
            Duration::from_secs(330),
        ),
        (
            json!({"retry-after": "not-a-number", "retry-after-ms": 2500}),
            Duration::from_millis(2500),
        ),
    ] {
        let ev = json!({"type": "response.failed", "response": {"id": "x", "status": "failed", "error": {
            "code": "server_is_overloaded", "message": "Our servers are currently overloaded. Please try again later.",
            "type": "service_unavailable_error", "headers": headers}}});
        match adapter(&[ev], true).recv().await.unwrap() {
            Err(e @ Error::Status { .. }) => {
                let Error::Status {
                    status,
                    retry_after,
                    ..
                } = &e
                else {
                    unreachable!()
                };
                assert_eq!(*status, 503);
                assert_eq!(*retry_after, Some(want));
                assert!(e.to_string().contains("overloaded"));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn response_stream_service_tier() {
    for terminal in ["response.completed", "response.done", "response.incomplete"] {
        for (name, early, fin, want) in [
            ("fast", None, Some("fast"), "fast"),
            ("priority alias", None, Some("priority"), "priority"),
            ("early tier retained", Some("fast"), None, "fast"),
            (
                "terminal downgrade wins",
                Some("fast"),
                Some("default"),
                "default",
            ),
            ("missing tier", None, None, ""),
        ] {
            let mut evs = vec![];
            let mut created = json!({"type": "response.created", "response": {"id": "r"}});
            if let Some(e) = early {
                created["response"]["service_tier"] = json!(e);
            }
            evs.push(created);
            let mut term = json!({"type": terminal, "response": {"id": "r", "output": [],
                "usage": {"input_tokens": 5, "output_tokens": 1, "total_tokens": 6}}});
            if let Some(f) = fin {
                term["response"]["service_tier"] = json!(f);
            }
            evs.push(term);
            let mut a = adapter(&evs, true);
            next(&mut a).await;
            let u = next(&mut a).await.usage.unwrap();
            assert_eq!(u.service_tier, want, "{terminal}/{name}");
        }
    }
}

#[tokio::test]
async fn response_stream_tracking_disabled() {
    let mut a = adapter(&[tool_calls_completed("r")], false);
    let r = next(&mut a).await;
    assert!(r.usage.is_none());
    assert_eq!(r.choices[0].finish_reason, Some(FinishReason::ToolCalls));
}

#[tokio::test]
async fn in_band_top_level_error_event() {
    let ev = json!({"type": "error", "error": {"type": "rate_limit_error", "message": "slow"}});
    assert!(matches!(
        adapter(&[ev], true).recv().await,
        Some(Err(Error::Status { status: 429, .. }))
    ));
}

// --- request shape (tool_choice_responses_test.go, CreateResponseStream) ---

fn tool(name: &str, params: Value) -> Tool {
    Tool {
        name: name.into(),
        description: "d".into(),
        parameters: params,
        ..Default::default()
    }
}

#[tokio::test]
async fn responses_api_tool_choice_auto_explicit_and_strict_flag() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let strict_tool = tool(
        "a",
        json!({"type": "object", "properties": {"x": {"type": "string"}}, "required": ["x"]}),
    );
    let loose_tool = tool(
        "b",
        json!({"type": "object", "properties": {"m": {"type": "object", "additionalProperties": {"type": "string"}}}}),
    );
    crate::provider::openai::client::tests::drain(
        &c,
        &[Message::user("hi")],
        &[strict_tool, loose_tool],
    )
    .await;
    let body = last_body(&srv).await;
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["name"], "a");
    assert_eq!(body["tools"][0]["strict"], true);
    assert_eq!(body["tools"][1]["strict"], false);
    assert_eq!(body["reasoning"], json!({"summary": "detailed"}));
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn responses_api_no_tool_choice_without_tools() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let chunks =
        crate::provider::openai::client::tests::drain(&c, &[Message::user("hi")], &[]).await;
    assert_eq!(
        chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<String>(),
        "Hi"
    );
    let body = last_body(&srv).await;
    assert!(body.get("tool_choice").is_none() && body.get("tools").is_none());
    assert_eq!(body["input"], json!([{"role": "user", "content": "hi"}]));
}

#[tokio::test]
async fn responses_reasoning_and_max_output_tokens() {
    let srv = server().await;
    let mut cfg = mc("openai", "gpt-5", &srv.uri());
    cfg.max_tokens = Some(20);
    let c = client(cfg.clone(), vec![options::with_no_thinking()]).await;
    let body = c
        .build_responses_request(&Context::background(), &[Message::user("t")], &[])
        .unwrap();
    assert_eq!(body["reasoning"], json!({"effort": "low"}));
    assert_eq!(body["max_output_tokens"], 256);

    cfg.thinking_budget = Some(crate::config::ThinkingBudget::effort("high"));
    cfg.max_tokens = Some(5000);
    let c = client(cfg, vec![]).await;
    let body = c
        .build_responses_request(&Context::background(), &[Message::user("t")], &[])
        .unwrap();
    assert_eq!(
        body["reasoning"],
        json!({"summary": "detailed", "effort": "high"})
    );
    assert_eq!(body["max_output_tokens"], 5000);
}

#[tokio::test]
async fn responses_input_conversion() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let assistant = Message {
        role: MessageRole::Assistant,
        content: "calling".into(),
        tool_calls: vec![
            ToolCall::function("call_1", "shell", r#"{"cmd":"ls"}"#),
            ToolCall::function("call_2", "read", "{}"),
        ],
        ..Default::default()
    };
    let input = c.convert_messages_to_response_input(&[
        Message::system("sys"),
        Message::user("q"),
        assistant,
        Message::tool_result("call_1", "out", false),
        Message::assistant("   "),
    ]);
    assert_eq!(
        Value::Array(input),
        json!([
            {"role": "system", "content": [{"type": "input_text", "text": "sys"}]},
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "calling"},
            {"type": "function_call", "call_id": "call_1", "name": "shell", "arguments": "{\"cmd\":\"ls\"}"},
            {"type": "function_call", "call_id": "call_2", "name": "read", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "call_1", "output": "out"},
            {"type": "function_call_output", "call_id": "call_2", "output": ORPHAN_OUTPUT},
        ])
    );
}

#[tokio::test]
async fn responses_tool_result_multimodal_output() {
    use ruagent_core::chat::{MessageImageUrl, MessagePart};
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let part = |kind, text: &str, url: Option<&str>| MessagePart {
        kind: Some(kind),
        text: text.into(),
        image_url: url.map(|u| MessageImageUrl {
            url: u.into(),
            detail: Some(ImageUrlDetail::High),
        }),
        file: None,
        document: None,
    };
    let tool_msg = Message {
        role: MessageRole::Tool,
        tool_call_id: "c".into(),
        content: "fallback".into(),
        multi_content: vec![part(
            MessagePartType::ImageUrl,
            "",
            Some("data:image/png;base64,AQID"),
        )],
        ..Default::default()
    };
    assert_eq!(
        c.convert_tool_result_output(&tool_msg),
        json!([{"type": "input_text", "text": "fallback"}, {"type": "input_image", "image_url": "data:image/png;base64,AQID", "detail": "high"}])
    );
    let text_only = Message {
        multi_content: vec![part(MessagePartType::Text, "only", None)],
        ..tool_msg
    };
    assert_eq!(c.convert_tool_result_output(&text_only), json!("only"));
}

#[test]
fn image_detail_mapping() {
    assert_eq!(response_image_detail(Some(ImageUrlDetail::High)), "high");
    assert_eq!(response_image_detail(Some(ImageUrlDetail::Low)), "low");
    assert_eq!(response_image_detail(Some(ImageUrlDetail::Auto)), "auto");
    assert_eq!(response_image_detail(None), "auto");
}

// --- client_test.go TestConvertMessagesToResponseInput rows ---

// Go TestConvertMessagesToResponseInput_OrphanedFunctionCall — a call whose
// result never arrived (cancelled/interrupted run) gets a placeholder output.
#[tokio::test]
async fn convert_messages_to_response_input_orphaned_function_call() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let assistant = Message {
        role: MessageRole::Assistant,
        tool_calls: vec![
            ToolCall::function("call_1", "tool_a", "{}"),
            ToolCall::function("call_2", "tool_b", "{}"),
        ],
        ..Default::default()
    };
    let input = c.convert_messages_to_response_input(&[
        Message::user("hello"),
        assistant,
        Message::tool_result("call_1", "result a", false),
        // call_2 has no result — orphaned
    ]);
    let mut call_ids: Vec<&str> = Vec::new();
    let mut output_ids: Vec<&str> = Vec::new();
    for item in &input {
        if item["type"] == "function_call" {
            call_ids.push(item["call_id"].as_str().unwrap());
        }
        if item["type"] == "function_call_output" {
            output_ids.push(item["call_id"].as_str().unwrap());
        }
    }
    assert_eq!(call_ids, ["call_1", "call_2"]);
    assert_eq!(
        output_ids,
        ["call_1", "call_2"],
        "orphaned function call should get a placeholder output"
    );
}

// Go TestConvertMessagesToResponseInput_AssistantTextWithToolCalls — assistant
// text must not be silently discarded when tool calls are present.
#[tokio::test]
async fn convert_messages_to_response_input_assistant_text_with_tool_calls() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let assistant = Message {
        role: MessageRole::Assistant,
        content: "Let me search that for you.".into(),
        tool_calls: vec![ToolCall::function("call_1", "search", r#"{"q":"test"}"#)],
        ..Default::default()
    };
    let input = c.convert_messages_to_response_input(&[
        Message::user("hello"),
        assistant,
        Message::tool_result("call_1", "result", false),
    ]);
    let found_function_call = input
        .iter()
        .any(|item| item["type"] == "function_call" && item["call_id"] == "call_1");
    let found_assistant_text = input.iter().any(|item| {
        item["role"] == "assistant" && item["content"] == "Let me search that for you."
    });
    assert!(found_function_call, "function call should be present");
    assert!(
        found_assistant_text,
        "assistant text content should not be discarded when tool calls are present"
    );
}

// Go TestConvertMessagesToResponseInput_NoOrphans — all tool calls have
// matching results, so no placeholder output is injected.
#[tokio::test]
async fn convert_messages_to_response_input_no_orphans() {
    let srv = server().await;
    let c = client(mc("openai", "gpt-5", &srv.uri()), vec![]).await;
    let assistant = Message {
        role: MessageRole::Assistant,
        tool_calls: vec![ToolCall::function("call_1", "tool_a", "{}")],
        ..Default::default()
    };
    let input = c.convert_messages_to_response_input(&[
        Message::user("hello"),
        assistant,
        Message::tool_result("call_1", "result a", false),
    ]);
    let output_count = input
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .count();
    assert_eq!(
        output_count, 1,
        "should not inject extra outputs when all calls have results"
    );
}

// Go TestResponseStreamAdapter_ArgumentsNotLogged: argument text reaches the
// model but only its length reaches the debug log.
#[tokio::test(flavor = "current_thread")]
async fn response_stream_adapter_arguments_not_logged() {
    use crate::provider::openai::request_logging_tests::{log_text, reset_log, DebugCapture};
    let _guard = tracing::subscriber::set_default(DebugCapture);
    reset_log();
    let mut a = adapter(
        &[
            added("fc_1", "call_1", "update_shared_state"),
            args_delta("fc_1", r#"{"patch":"s3cr3t"}"#),
            tool_calls_completed("resp_args_not_logged"),
        ],
        true,
    );
    let mut args = String::new();
    for _ in 0..2 {
        for choice in next(&mut a).await.choices {
            for tc in choice.delta.tool_calls {
                args.push_str(&tc.function.arguments);
            }
        }
    }
    assert_eq!(
        serde_json::from_str::<Value>(&args).unwrap(),
        json!({"patch": "s3cr3t"})
    );
    let logs = log_text();
    assert!(logs.contains("Emitting arguments delta"), "{logs}");
    assert!(!logs.contains("s3cr3t"), "{logs}");
    assert!(!logs.contains("patch"), "{logs}");
}

// Go TestResponseStreamAdapter_RawDumpsRedactArguments: the raw dumps of a
// response.incomplete and of an unhandled event keep registered call
// arguments out of the debug log.
#[tokio::test(flavor = "current_thread")]
async fn response_stream_adapter_raw_dumps_redact_arguments() {
    use crate::provider::openai::request_logging_tests::{log_text, reset_log, DebugCapture};
    use ruagent_platform::attachment::{register_redaction, Redaction};
    let _guard = tracing::subscriber::set_default(DebugCapture);
    reset_log();
    register_redaction(Redaction {
        envelope: String::new(),
        tools: vec!["stream_test_update".into()],
    });
    let state_call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1",
        "name": "stream_test_update", "arguments": r#"{"patch":"incomplete-secret"}"#, "status": "completed"});
    let mut a = adapter(
        &[
            json!({"type": "response.future_event", "item": {"type": "function_call",
                "name": "stream_test_update", "arguments": "unhandled-secret"}}),
            json!({"type": "response.incomplete", "response": {
                "id": "resp_incomplete", "status": "incomplete",
                "incomplete_details": {"reason": "max_output_tokens"},
                "output": [state_call],
            }}),
        ],
        true,
    );
    loop {
        let resp = next(&mut a).await;
        if resp
            .choices
            .first()
            .is_some_and(|c| c.finish_reason.is_some())
        {
            break;
        }
    }
    let logs = log_text();
    assert!(logs.contains("Response incomplete"), "{logs}");
    assert!(logs.contains("Unhandled stream event payload"), "{logs}");
    assert!(logs.contains("stream_test_update"), "{logs}");
    assert!(!logs.contains("incomplete-secret"), "{logs}");
    assert!(!logs.contains("unhandled-secret"), "{logs}");
}
