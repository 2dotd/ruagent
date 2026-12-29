//! Ports of `pkg/runtime/streaming_test.go` and `xml_tool_calls_test.go`
//! (media/marker cases skipped: core has no media deltas).

use super::*;
use crate::session::Session;
use crate::testutil::StreamBuilder;
use ruagent_core::chat::{MessageDelta, MessageStreamChoice, MessageStreamResponse};
use tokio::sync::mpsc::UnboundedReceiver;

const IDLE: Option<Duration> = Some(Duration::from_secs(300));

async fn run(
    b: StreamBuilder,
    idle: Option<Duration>,
) -> (StreamResult, Result<()>, Vec<Event>, SharedSession) {
    let sess = Session::new().with_user_message("go").shared();
    let (sink, rx) = EventSink::channel();
    let (r, e) = handle_stream(
        &Context::background(),
        b.build(),
        "root",
        &[],
        &sess,
        &sink,
        idle,
    )
    .await;
    drop(sink);
    (r, e, drain(rx), sess)
}

fn drain(mut rx: UnboundedReceiver<Event>) -> Vec<Event> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

fn retracted(evs: &[Event]) -> Vec<Vec<String>> {
    evs.iter()
        .filter_map(|e| {
            if let Event::ToolCallsRetracted { tool_call_ids, .. } = e {
                Some(tool_call_ids.clone())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn refusal() {
    let (r, e, _, _) = run(StreamBuilder::new().add_refusal(), IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Refusal));
    assert!(r.stopped && r.calls.is_empty() && r.usage.is_some());
}

#[tokio::test]
async fn refusal_drops_partial_tool_calls() {
    let b = StreamBuilder::new()
        .add_tool_call_name("call_1", "rm_rf")
        .add_tool_call_arguments("call_1", r#"{"path":"/"}"#)
        .add_refusal();
    let (r, e, evs, _) = run(b, IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Refusal));
    assert!(r.calls.is_empty() && r.stopped);
    assert_eq!(retracted(&evs), vec![vec!["call_1".to_string()]]);
}

#[tokio::test]
async fn length_drops_truncated_tool_calls() {
    let b = StreamBuilder::new()
        .add_tool_call_name("call_1", "write_file")
        .add_tool_call_arguments("call_1", r#"{"path":"notes.txt","content":"hel"#)
        .add_length_with_usage(10, 5);
    let (r, e, evs, _) = run(b, IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Length));
    assert!(r.calls.is_empty() && r.stopped);
    assert!(!retracted(&evs).is_empty());
}

#[tokio::test]
async fn failed_stream_retracts_tool_calls() {
    let b = StreamBuilder::new()
        .add_content("let me check")
        .add_tool_call_name("call_1", "pick_date")
        .add_tool_call_arguments("call_1", r#"{"after":"#)
        .add_error("connection reset");
    let (r, e, evs, _) = run(b, IDLE).await;
    let err = e.unwrap_err().to_string();
    assert!(
        err.contains("error receiving from stream: ") && err.contains("connection reset"),
        "{err}"
    );
    assert!(r.stopped && r.response_started);
    assert_eq!(retracted(&evs), vec![vec!["call_1".to_string()]]);
}

#[tokio::test]
async fn length_keeps_partial_text() {
    let (r, e, _, _) = run(
        StreamBuilder::new()
            .add_content("The first three steps are")
            .add_length_with_usage(10, 5),
        IDLE,
    )
    .await;
    e.unwrap();
    assert_eq!(
        (r.finish_reason, r.content.as_str(), r.stopped),
        (
            Some(FinishReason::Length),
            "The first three steps are",
            true
        )
    );
}

#[tokio::test]
async fn tool_call_and_stop_in_same_chunk() {
    let (r, e, _, sess) = run(
        StreamBuilder::new().add_tool_call_with_stop(
            "call_1",
            "company_search",
            r#"{"query":"x"}"#,
        ),
        IDLE,
    )
    .await;
    e.unwrap();
    assert_eq!(r.calls.len(), 1);
    assert_eq!(r.calls[0].function.name, "company_search");
    assert_eq!(r.calls[0].function.arguments, r#"{"query":"x"}"#);
    assert_eq!(r.finish_reason, Some(FinishReason::ToolCalls));
    assert!(!r.stopped);
    assert_eq!(
        sess.read().unwrap().usage(),
        (1, 1),
        "usage recorded on the session"
    );
}

#[tokio::test]
async fn tool_call_then_separate_stop() {
    let b = StreamBuilder::new()
        .add_tool_call_name("call_1", "company_search")
        .add_tool_call_arguments("call_1", r#"{"query":"x"}"#)
        .add_stop_with_usage(1, 1);
    let (r, e, evs, _) = run(b, IDLE).await;
    e.unwrap();
    assert_eq!(r.calls[0].function.arguments, r#"{"query":"x"}"#);
    assert_eq!(r.finish_reason, Some(FinishReason::ToolCalls));
    assert!(!r.stopped);
    let partials: Vec<_> = evs
        .iter()
        .filter_map(|e| {
            if let Event::PartialToolCall { tool_call, .. } = e {
                Some(tool_call.function.arguments.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        partials,
        vec!["".to_string(), r#"{"query":"x"}"#.to_string()],
        "name emit, then only the new argument bytes"
    );
}

#[tokio::test]
async fn content_in_terminal_chunk() {
    for reason in [FinishReason::Stop, FinishReason::Length] {
        let terminal = MessageStreamResponse {
            choices: vec![MessageStreamChoice {
                index: 0,
                delta: MessageDelta {
                    content: ".1-flash".into(),
                    reasoning_content: "done".into(),
                    ..Default::default()
                },
                finish_reason: Some(reason.clone()),
            }],
            usage: Some(Usage {
                input_tokens: 1,
                output_tokens: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let b = StreamBuilder::new()
            .add_reasoning("thinking ")
            .add_content("M")
            .add_content("1-deepseek-v4")
            .add_raw(terminal);
        let (r, e, evs, _) = run(b, IDLE).await;
        e.unwrap();
        let live: String = evs
            .iter()
            .filter_map(|e| {
                if let Event::AgentChoice { content, .. } = e {
                    Some(content.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(r.content, "M1-deepseek-v4.1-flash");
        assert_eq!(live, r.content);
        assert_eq!(r.reasoning_content, "thinking done");
        assert_eq!(r.finish_reason, Some(reason.clone()));
        assert!(r.stopped);
    }
}

#[tokio::test]
async fn whitespace_only_content_bare_eof_stops() {
    let (r, e, _, _) = run(StreamBuilder::new().add_content("\n\n   "), IDLE).await;
    e.unwrap();
    assert!(r.calls.is_empty() && r.stopped);
    assert_eq!(r.finish_reason, Some(FinishReason::Stop));
}

#[tokio::test]
async fn content_only_bare_eof_stops() {
    let (r, e, _, _) = run(
        StreamBuilder::new().add_content("Frontmatter ingestion complete."),
        IDLE,
    )
    .await;
    e.unwrap();
    assert!(r.stopped);
    assert_eq!(r.finish_reason, Some(FinishReason::Stop));
}

#[tokio::test]
async fn bare_eof_inference() {
    let (r, _, _, _) = run(StreamBuilder::new(), IDLE).await;
    assert_eq!(
        (r.finish_reason, r.stopped),
        (Some(FinishReason::Null), true),
        "empty stream"
    );
    let (r, _, _, _) = run(StreamBuilder::new().add_tool_call_name("a", "t"), IDLE).await;
    assert_eq!(
        (r.finish_reason, r.stopped),
        (Some(FinishReason::ToolCalls), false)
    );
    let (r, _, _, _) = run(
        StreamBuilder::new().add_tool_call_stop_with_usage(1, 1),
        IDLE,
    )
    .await;
    assert_eq!(
        r.finish_reason,
        Some(FinishReason::Null),
        "tool_calls reason with no calls → null"
    );
}

#[tokio::test(start_paused = true)]
async fn configured_idle_timeout_boundary() {
    let (_, e, _, _) = run(
        StreamBuilder::new()
            .add_stall(Duration::from_secs(300) - Duration::from_millis(1))
            .add_content("x"),
        IDLE,
    )
    .await;
    e.unwrap();
    let (r, e, _, _) = run(
        StreamBuilder::new().add_stall(Duration::from_secs(300) + Duration::from_millis(1)),
        IDLE,
    )
    .await;
    assert!(is_stream_idle_error(&e.unwrap_err()));
    assert!(r.stopped && !r.response_started);
}

#[tokio::test(start_paused = true)]
async fn idle_timeout_after_response_started() {
    let cases: Vec<(&str, StreamBuilder)> = vec![
        ("content", StreamBuilder::new().add_content("partial")),
        ("reasoning", StreamBuilder::new().add_reasoning("thinking")),
        (
            "thinking signature",
            StreamBuilder::new().add_raw(MessageStreamResponse {
                choices: vec![MessageStreamChoice {
                    index: 0,
                    delta: MessageDelta {
                        thinking_signature: "sig".into(),
                        ..Default::default()
                    },
                    finish_reason: None,
                }],
                ..Default::default()
            }),
        ),
        (
            "tool call",
            StreamBuilder::new().add_tool_call_name("call", "tool"),
        ),
    ];
    for (name, b) in cases {
        let (r, e, evs, _) = run(
            b.add_stall(Duration::from_secs(1)),
            Some(Duration::from_millis(50)),
        )
        .await;
        let err = e.unwrap_err();
        assert!(is_stream_idle_error(&err), "{name}");
        assert!(
            err.to_string().contains("model stream stalled after"),
            "{name}"
        );
        assert!(r.response_started, "{name}");
        if name == "tool call" {
            assert_eq!(retracted(&evs).len(), 1, "partials retracted on stall");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn idle_disabled_waits() {
    let (_, e, _, _) = run(
        StreamBuilder::new()
            .add_stall(Duration::from_secs(3600))
            .add_content("late"),
        None,
    )
    .await;
    e.unwrap();
}

#[tokio::test]
async fn context_cancellation() {
    let sess = Session::new().shared();
    let (sink, _rx) = EventSink::channel();
    let ctx = Context::background();
    let c2 = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel.cancel();
    });
    let b = StreamBuilder::new()
        .add_content("a")
        .add_stall(Duration::from_secs(30));
    let (r, e) = handle_stream(&ctx, b.build(), "root", &[], &sess, &sink, None).await;
    assert!(matches!(e, Err(Error::Cancelled)));
    assert!(r.stopped);
}

#[tokio::test]
async fn preserves_provider_tool_call_id() {
    let mut first = MessageStreamResponse::default();
    let mut tc = ToolCall::function("local-call", "lookup", "");
    tc.provider_id = "gemini-call".into();
    first.choices.push(MessageStreamChoice {
        index: 0,
        delta: MessageDelta {
            tool_calls: vec![tc],
            ..Default::default()
        },
        finish_reason: None,
    });
    let b = StreamBuilder::new()
        .add_raw(first)
        .add_tool_call_arguments("local-call", r#"{"city":"Paris"}"#)
        .add_stop_with_usage(1, 1);
    let (r, e, _, _) = run(b, IDLE).await;
    e.unwrap();
    assert_eq!(
        (r.calls[0].id.as_str(), r.calls[0].provider_id.as_str()),
        ("local-call", "gemini-call")
    );
    assert_eq!(r.calls[0].function.arguments, r#"{"city":"Paris"}"#);
}

// --- edge cases requested by the coordinator --------------------------------

#[tokio::test]
async fn out_of_order_and_interleaved_tool_call_deltas() {
    let b = StreamBuilder::new()
        .add_tool_call_arguments("b", r#"{"y":"#) // args before the name is known
        .add_tool_call_name("a", "first")
        .add_tool_call_name("b", "second")
        .add_tool_call_arguments("a", r#"{"x":1}"#)
        .add_tool_call_arguments("b", "2}")
        .add_stop_with_usage(1, 1);
    let (r, e, evs, _) = run(b, IDLE).await;
    e.unwrap();
    let got: Vec<_> = r
        .calls
        .iter()
        .map(|c| {
            (
                c.id.as_str(),
                c.function.name.as_str(),
                c.function.arguments.as_str(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![("b", "second", r#"{"y":2}"#), ("a", "first", r#"{"x":1}"#)],
        "first-seen order, args merged by id"
    );
    let partial_ids: Vec<_> = evs
        .iter()
        .filter_map(|e| {
            if let Event::PartialToolCall { tool_call, .. } = e {
                Some(tool_call.id.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        partial_ids,
        vec!["a", "b", "a", "b"],
        "nothing emitted for b until its name is learned"
    );
}

#[tokio::test]
async fn partial_carries_definition_only_once() {
    let tool = Tool {
        name: "lookup".into(),
        description: "d".into(),
        ..Default::default()
    };
    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();
    let b = StreamBuilder::new()
        .add_tool_call_name("c", "lookup")
        .add_tool_call_arguments("c", "{")
        .add_tool_call_arguments("c", "}");
    let (r, _) = handle_stream(
        &Context::background(),
        b.build(),
        "root",
        std::slice::from_ref(&tool),
        &sess,
        &sink,
        IDLE,
    )
    .await;
    drop(sink);
    assert_eq!(r.finish_reason, Some(FinishReason::ToolCalls));
    let defs: Vec<_> = drain(rx)
        .into_iter()
        .filter_map(|e| {
            if let Event::PartialToolCall {
                tool_definition, ..
            } = e
            {
                Some(tool_definition.is_some())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(defs, vec![true, false, false]);
}

#[tokio::test]
async fn provider_error_mid_stream_before_any_data() {
    let (r, e, evs, _) = run(StreamBuilder::new().add_error("boom"), IDLE).await;
    assert!(e.is_err());
    assert!(!r.response_started);
    assert!(retracted(&evs).is_empty());
}

#[tokio::test]
async fn typed_errors_keep_chain_through_wrap() {
    let wrapped = wrap_recv_error(crate::modelerrors::to_error(
        crate::modelerrors::StatusError::new(503, "unavailable"),
    ));
    assert!(
        crate::modelerrors::classify_model_error(&wrapped).0,
        "503 still classified retryable after wrapping"
    );
    assert!(
        wrapped
            .to_string()
            .starts_with("error receiving from stream: ")
    );
}

#[tokio::test]
async fn xml_fallback_on_stop_and_eof_hides_markup() {
    let xml =
        "Let me look.\n<tool_call>{\"name\":\"read_file\",\"arguments\":{\"p\":1}}</tool_call>";
    for b in [
        StreamBuilder::new()
            .add_content(xml)
            .add_stop_with_usage(1, 1),
        StreamBuilder::new().add_content(xml),
    ] {
        let (r, e, evs, _) = run(b, IDLE).await;
        e.unwrap();
        assert_eq!(r.calls.len(), 1);
        assert_eq!(
            (
                r.calls[0].id.as_str(),
                r.calls[0].function.arguments.as_str()
            ),
            ("call_0", r#"{"p":1}"#)
        );
        assert_eq!(r.content, "Let me look.");
        assert_eq!(r.finish_reason, Some(FinishReason::ToolCalls));
        let live: String = evs
            .iter()
            .filter_map(|e| {
                if let Event::AgentChoice { content, .. } = e {
                    Some(content.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert!(!live.contains("<tool_call>"));
    }
}

#[test]
fn extract_xml_tool_calls_cases() {
    assert!(extract_xml_tool_calls("no blocks here").is_none());
    let (c, before) = extract_xml_tool_calls(r#"<tool_call>{"name":"ls"}</tool_call>"#).unwrap();
    assert_eq!(
        (
            c[0].function.name.as_str(),
            c[0].function.arguments.as_str(),
            c[0].kind.as_str(),
            before.as_str()
        ),
        ("ls", "{}", "function", "")
    );
    let (c, _) =
        extract_xml_tool_calls(r#"<tool_call>{"name":"ls","arguments":{"a":"b"}}</tool_call>"#)
            .unwrap();
    assert_eq!(c[0].function.arguments, r#"{"a":"b"}"#);
    let (_, before) =
        extract_xml_tool_calls("hello\n\n<tool_call>{\"name\":\"ls\"}</tool_call>").unwrap();
    assert_eq!(before, "hello");
    let (c, _) = extract_xml_tool_calls(
        "<tool_call>{\"name\":\"a\"}</tool_call>\n<tool_call>{\"name\":\"b\"}</tool_call>",
    )
    .unwrap();
    assert_eq!(
        c.iter()
            .map(|c| (c.id.as_str(), c.function.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("call_0", "a"), ("call_1", "b")]
    );
    let (c, _) =
        extract_xml_tool_calls(r#"<tool_call>{"name":"ls","arguments":null}</tool_call>"#).unwrap();
    assert_eq!(c[0].function.arguments, "{}");
    assert!(extract_xml_tool_calls("<tool_call>not json</tool_call>").is_none());
    assert!(extract_xml_tool_calls(r#"<tool_call>{"arguments":{}}</tool_call>"#).is_none());
    let (c, _) = extract_xml_tool_calls(r#"x<tool_call>{"name":"ls"}</tool_call>"#).unwrap();
    assert_eq!(c.len(), 1);
    let (_, before) =
        extract_xml_tool_calls(r#"pre<tool_call>{"name":"ls"}</tool_call>post text"#).unwrap();
    assert_eq!(before, "pre", "text after the call is discarded");
}

#[test]
fn canonical_tool_names() {
    assert_eq!(canonical_tool_name("read_file"), "read_file");
    assert_eq!(
        canonical_tool_name(r#"view_file" path="foo.php""#),
        "view_file"
    );
    assert_eq!(canonical_tool_name("!!!"), "unknown_tool");
    assert_eq!(canonical_tool_name(&"a".repeat(80)).len(), 64);
}

fn test_provider_state() -> ProviderState {
    ProviderState {
        provider: "anthropic".into(),
        message_id: "msg_1".into(),
        content: serde_json::json!([
            {"type": "thinking", "thinking": "t", "signature": "s"},
            {"type": "text", "text": "Hello"}
        ]),
        ..Default::default()
    }
}

/// Go `AddStopWithProviderState`: terminal chunk carrying the raw response.
fn stop_with_provider_state(b: StreamBuilder, reason: FinishReason) -> StreamBuilder {
    b.add_raw(MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            index: 0,
            finish_reason: Some(reason),
            delta: MessageDelta {
                provider_state: Some(test_provider_state()),
                ..Default::default()
            },
        }],
        usage: Some(Usage {
            input_tokens: 1,
            output_tokens: 1,
            ..Default::default()
        }),
        ..Default::default()
    })
}

fn thinking_signature(b: StreamBuilder, sig: &str) -> StreamBuilder {
    b.add_raw(MessageStreamResponse {
        choices: vec![MessageStreamChoice {
            delta: MessageDelta {
                thinking_signature: sig.into(),
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
}

// Go TestHandleStream_ProviderStatePropagates (pkg/runtime/provider_state_test.go).
#[tokio::test]
async fn provider_state_propagates() {
    let (r, e, _, _) = run(
        stop_with_provider_state(
            StreamBuilder::new().add_content("Hello"),
            FinishReason::Stop,
        ),
        IDLE,
    )
    .await;
    e.unwrap();
    assert_eq!(
        r.provider_state.unwrap().message_id,
        "msg_1",
        "on terminal chunk"
    );

    let b = StreamBuilder::new()
        .add_tool_call_name("toolu_1", "read_file")
        .add_tool_call_arguments("toolu_1", "{}");
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::ToolCalls), IDLE).await;
    e.unwrap();
    assert_eq!(r.calls.len(), 1, "with tool calls then bare EOF");
    assert!(r.provider_state.is_some(), "with tool calls then bare EOF");

    let b = thinking_signature(StreamBuilder::new(), "sig-signed").add_content("partial answer");
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::Length), IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Length));
    assert!(r.stopped);
    assert!(
        r.provider_state.is_some(),
        "a length turn that retracts no calls keeps the raw response"
    );
    assert_eq!(r.thinking_signature, "sig-signed");

    let b = thinking_signature(StreamBuilder::new(), "sig-signed")
        .add_tool_call_name("toolu_1", "read_file")
        .add_tool_call_arguments("toolu_1", r#"{"pa"#);
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::Length), IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Length));
    assert!(r.calls.is_empty());
    assert!(
        r.provider_state.is_none(),
        "the retracted tool_use blocks live in the raw response"
    );
    assert!(
        r.thinking_signature.is_empty(),
        "the kept signature no longer describes the thinking"
    );

    let b = StreamBuilder::new().add_tool_call_name("toolu_1", "rm_rf");
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::Refusal), IDLE).await;
    e.unwrap();
    assert_eq!(r.finish_reason, Some(FinishReason::Refusal));
    assert!(r.calls.is_empty());
    assert!(r.provider_state.is_none(), "dropped on refusal");

    let b = StreamBuilder::new()
        .add_content(r#"<tool_call>{"name":"read_file","arguments":{}}</tool_call>"#);
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::Stop), IDLE).await;
    e.unwrap();
    assert_eq!(r.calls.len(), 1);
    assert!(
        r.provider_state.is_none(),
        "dropped on XML tool call fallback"
    );
}

// Edge case: a refusal with no tool calls still voids the state.
#[tokio::test]
async fn provider_state_dropped_on_refusal_without_calls() {
    let b = StreamBuilder::new().add_content("I can't help with that");
    let (r, e, _, _) = run(stop_with_provider_state(b, FinishReason::Refusal), IDLE).await;
    e.unwrap();
    assert!(r.provider_state.is_none());
}
