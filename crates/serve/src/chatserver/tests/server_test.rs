//! Port of the cases from `pkg/chatserver/server_test.go`
//! (docker-agent, read-only) — all 30 Go test funcs are ported here.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::Extension;
use axum::http::{Request, StatusCode};
use axum::middleware;
use axum::routing::get;
use axum::Router;
use ruagent_core::chat::{MessagePartType, MessageRole};
use ruagent_core::Context;
use tokio::sync::mpsc;
use tower::ServiceExt;

use crate::chatserver::agent::{build_session, new_agent_policy};
use crate::chatserver::cors::cors_middleware_config;
use crate::chatserver::server::{new_router, Options};
use crate::chatserver::sse::SseStream;
use crate::chatserver::tests::helpers::new_test_server;
use crate::chatserver::types::{
    err_type_for, validate_sampling_params, ChatCompletionMessage, ChatCompletionRequest,
    ChatCompletionStreamDelta, ChatCompletionUsage, ContentImageURL, ContentPart, StopSequences,
    ToolCallFunction, ToolCallReference,
};

/// Go `TestErrTypeFor`.
#[test]
fn test_err_type_for() {
    assert_eq!(err_type_for(400), "invalid_request_error");
    assert_eq!(err_type_for(404), "invalid_request_error");
    assert_eq!(err_type_for(500), "internal_error");
    assert_eq!(err_type_for(502), "internal_error");
}

/// Go `TestValidateSamplingParams` (8 subcases).
#[test]
fn test_validate_sampling_params() {
    let f = |v: f64| Some(v);
    let i = |v: i64| Some(v);

    // "all empty"
    assert!(validate_sampling_params(&ChatCompletionRequest::default()).is_ok());

    // "valid"
    let valid = ChatCompletionRequest {
        temperature: f(0.7),
        top_p: f(0.95),
        max_tokens: i(256),
        stop: StopSequences(vec!["\n\n".to_string(), "END".to_string()]),
        ..Default::default()
    };
    assert!(validate_sampling_params(&valid).is_ok());

    // "temp negative"
    let e = validate_sampling_params(&ChatCompletionRequest {
        temperature: f(-0.1),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("temperature"), "{e}");

    // "temp too high"
    let e = validate_sampling_params(&ChatCompletionRequest {
        temperature: f(2.5),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("temperature"), "{e}");

    // "topp zero"
    let e = validate_sampling_params(&ChatCompletionRequest {
        top_p: f(0.0),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("top_p"), "{e}");

    // "topp too high"
    let e = validate_sampling_params(&ChatCompletionRequest {
        top_p: f(1.5),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("top_p"), "{e}");

    // "max_tokens zero"
    let e = validate_sampling_params(&ChatCompletionRequest {
        max_tokens: i(0),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("max_tokens"), "{e}");

    // "empty stop"
    let e = validate_sampling_params(&ChatCompletionRequest {
        stop: StopSequences(vec![String::new()]),
        ..Default::default()
    })
    .unwrap_err();
    assert!(e.contains("stop"), "{e}");
}

/// Go `TestChatCompletionMessage_UnmarshalContentString`.
#[test]
fn test_chat_completion_message_unmarshal_content_string() {
    let m: ChatCompletionMessage =
        serde_json::from_str(r#"{"role":"user","content":"hello"}"#).unwrap();
    assert_eq!(m.role, "user");
    assert_eq!(m.content, "hello");
    assert!(m.parts.is_empty());
}

/// Go `TestChatCompletionMessage_UnmarshalContentParts`.
#[test]
fn test_chat_completion_message_unmarshal_content_parts() {
    let input = r#"{
        "role":"user",
        "content":[
            {"type":"text","text":"What is in this picture?"},
            {"type":"image_url","image_url":{"url":"https://example.com/x.png","detail":"high"}}
        ]
    }"#;
    let m: ChatCompletionMessage = serde_json::from_str(input).unwrap();
    assert_eq!(m.role, "user");
    assert_eq!(m.parts.len(), 2);
    assert_eq!(m.parts[0].kind, "text");
    assert_eq!(m.parts[1].kind, "image_url");
    let image = m.parts[1].image_url.as_ref().expect("image_url part");
    assert_eq!(image.url, "https://example.com/x.png");
    // Flat text is pre-computed for callers that don't care about parts.
    assert_eq!(m.content, "What is in this picture?");
}

/// Go `TestChatCompletionMessage_RoundTripText`.
#[test]
fn test_chat_completion_message_round_trip_text() {
    let m = ChatCompletionMessage {
        role: "assistant".to_string(),
        content: "hi there".to_string(),
        ..Default::default()
    };
    let raw = serde_json::to_string(&m).unwrap();
    assert_json_eq(&raw, r#"{"role":"assistant","content":"hi there"}"#);
}

/// Go `TestChatCompletionMessage_RoundTripParts`.
#[test]
fn test_chat_completion_message_round_trip_parts() {
    let m = ChatCompletionMessage {
        role: "user".to_string(),
        parts: vec![
            crate::chatserver::types::ContentPart {
                kind: "text".to_string(),
                text: "hi".to_string(),
                ..Default::default()
            },
            crate::chatserver::types::ContentPart {
                kind: "image_url".to_string(),
                image_url: Some(crate::chatserver::types::ContentImageURL {
                    url: "http://x/y".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let raw = serde_json::to_string(&m).unwrap();
    assert_json_eq(
        &raw,
        r#"{"role":"user","content":[{"type":"text","text":"hi"},{"type":"image_url","image_url":{"url":"http://x/y"}}]}"#,
    );
}

/// Go `TestStopSequences_UnmarshalJSON` (5 subcases).
///
/// Deviation: Go's `null` case yields a nil slice and the test compares
/// against `nil`; Rust's `Vec` has no nil, so both `null` and `[]` assert
/// as the empty vector.
#[test]
fn test_stop_sequences_unmarshal_json() {
    let null: StopSequences = serde_json::from_str("null").unwrap();
    assert_eq!(null.0, Vec::<String>::new());

    let one: StopSequences = serde_json::from_str("\"END\"").unwrap();
    assert_eq!(one.0, vec!["END".to_string()]);

    let arr: StopSequences = serde_json::from_str(r#"["a", "b"]"#).unwrap();
    assert_eq!(arr.0, vec!["a".to_string(), "b".to_string()]);

    let empty: StopSequences = serde_json::from_str("[]").unwrap();
    assert!(empty.0.is_empty());

    let err = serde_json::from_str::<StopSequences>("42");
    assert!(err.is_err(), "number must not decode");
}

/// Go `TestChatCompletionRequest_UnmarshalStreamOptions`.
///
/// Deviation: Go models `StreamOptions` as a pointer (nil = absent); the
/// Rust port always carries the value with `include_usage` defaulting to
/// false, so the NotNil assertion becomes a plain field read.
#[test]
fn test_chat_completion_request_unmarshal_stream_options() {
    let req: ChatCompletionRequest = serde_json::from_str(
        r#"{
            "messages": [{"role":"user","content":"hi"}],
            "stream": true,
            "stream_options": {"include_usage": true}
        }"#,
    )
    .unwrap();
    assert!(req.stream);
    assert!(req.stream_options.include_usage);
}

/// Go `TestRun_RejectsAutonomousYAMLSafety`.
///
/// Deviation (ledger 9): no listener / `OPENAI_API_KEY` env dance — the
/// port's [`run`](crate::chatserver::server::run) performs the safety
/// pre-check before any binding and returns the resolve error; the
/// assertion is the same error text.
#[tokio::test]
async fn test_run_rejects_autonomous_yaml_safety() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/chatserver/testdata/autonomous.yaml");
    let err = crate::chatserver::server::run(path, &Default::default())
        .await
        .expect_err("autonomous safety in YAML must be rejected");
    assert!(
        err.to_string().contains("--safety autonomous"),
        "error must explain the rejection: {err}"
    );
}

/// Go `TestBuildSession_RequiresUserMessage` (4 subcases).
#[test]
fn test_build_session_requires_user_message() {
    let msg = |role: &str, content: &str| ChatCompletionMessage {
        role: role.to_string(),
        content: content.to_string(),
        ..Default::default()
    };
    let cases: Vec<(&str, Vec<ChatCompletionMessage>, bool)> = vec![
        ("empty list", vec![], true),
        (
            "only system messages",
            vec![msg("system", "be helpful")],
            true,
        ),
        ("blank user message is ignored", vec![msg("user", "   ")], true),
        ("valid user message", vec![msg("user", "hello")], false),
    ];
    for (name, messages, want_none) in cases {
        let sess = build_session(&messages, "");
        if want_none {
            assert!(sess.is_none(), "{name}: must be rejected");
            continue;
        }
        let sess = sess.unwrap_or_else(|| panic!("{name}: must build"));
        assert!(sess.non_interactive, "{name}");
    }
}

/// Go `TestBuildSession_StampsWorkspaceProvenance`.
#[test]
fn test_build_session_stamps_workspace_provenance() {
    let sess = build_session(
        &[ChatCompletionMessage {
            role: "user".to_string(),
            content: "hello".to_string(),
            ..Default::default()
        }],
        "/srv/workspace",
    )
    .expect("must build");
    assert_eq!(sess.working_dir, "/srv/workspace");
}

/// Go `TestBuildSession_PreservesHistory`.
#[test]
fn test_build_session_preserves_history() {
    let msg = |role: &str, content: &str| ChatCompletionMessage {
        role: role.to_string(),
        content: content.to_string(),
        ..Default::default()
    };
    let sess = build_session(
        &[
            msg("system", "you are a docker agent"),
            msg("user", "hello"),
            msg("assistant", "hi there"),
            msg("user", "how are you?"),
        ],
        "",
    )
    .expect("must build");

    // get_all_messages omits system messages.
    let all = sess.get_all_messages();
    assert_eq!(all.len(), 3);
    let roles: Vec<MessageRole> = all.iter().map(|m| m.message.role).collect();
    assert_eq!(
        roles,
        vec![MessageRole::User, MessageRole::Assistant, MessageRole::User]
    );

    assert_eq!(sess.get_last_user_message_content(), "how are you?");
    assert_eq!(sess.get_last_assistant_message_content(), "hi there");
}

/// Go `TestBuildSession_PreservesToolMessage`.
#[test]
fn test_build_session_preserves_tool_message() {
    let sess = build_session(
        &[
            ChatCompletionMessage {
                role: "user".to_string(),
                content: "compute 2+2".to_string(),
                ..Default::default()
            },
            // dropped: empty content
            ChatCompletionMessage {
                role: "assistant".to_string(),
                content: String::new(),
                ..Default::default()
            },
            ChatCompletionMessage {
                role: "tool".to_string(),
                content: "4".to_string(),
                tool_call_id: "call_1".to_string(),
                ..Default::default()
            },
        ],
        "",
    )
    .expect("must build");

    let all = sess.get_all_messages();
    assert_eq!(all.len(), 2);

    let last = all.last().expect("messages").message.clone();
    assert_eq!(last.role, MessageRole::Tool);
    assert_eq!(last.content, "4");
    assert_eq!(last.tool_call_id, "call_1");
}

/// Go `TestBuildSession_UnknownRoleTreatedAsUser`.
#[test]
fn test_build_session_unknown_role_treated_as_user() {
    let sess = build_session(
        &[ChatCompletionMessage {
            role: "developer".to_string(),
            content: "do this".to_string(),
            ..Default::default()
        }],
        "",
    )
    .expect("must build");

    let all = sess.get_all_messages();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].message.role, MessageRole::User);
    assert_eq!(all[0].message.content, "do this");
}

/// Go `TestAgentPolicy_Pick`.
#[test]
fn test_agent_policy_pick() {
    let names = vec!["root".to_string(), "reviewer".to_string()];
    let p = new_agent_policy(names.clone(), "root", false);
    assert_eq!(p.exposed, names);
    let pinned = new_agent_policy(names, "reviewer", true);
    assert_eq!(pinned.exposed, vec!["reviewer".to_string()]);
    assert_eq!(pinned.pick("root"), "reviewer");
    assert_eq!(pinned.pick(""), "reviewer");

    assert_eq!(p.pick("reviewer"), "reviewer");
    assert_eq!(p.pick("root"), "root");
    assert_eq!(p.pick(""), "root", "empty model falls back");
    assert_eq!(p.pick("gpt-4"), "root", "unknown model falls back");
}

/// testify `assert.JSONEq` equivalent.
fn assert_json_eq(got: &str, want: &str) {
    let got: serde_json::Value = serde_json::from_str(got).expect("valid JSON");
    let want: serde_json::Value = serde_json::from_str(want).expect("valid JSON");
    assert_eq!(got, want);
}

/// Drain every frame currently queued on an SSE receiver into one string
/// (Go: `rec.Body.String()`).
fn drain(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> String {
    let mut out = String::new();
    while let Ok(frame) = rx.try_recv() {
        out.push_str(&String::from_utf8(frame).expect("utf8 frame"));
    }
    out
}

/// Go `TestSSEStream_ToolCallDelta`.
#[tokio::test]
async fn test_sse_stream_tool_call_delta() {
    let (s, mut rx) = SseStream::new("chatcmpl-x", "root", None);
    s.send(
        ChatCompletionStreamDelta {
            tool_calls: vec![ToolCallReference {
                index: 0,
                id: "call_1".to_string(),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: "search".to_string(),
                    arguments: r#"{"q":"docker"}"#.to_string(),
                },
            }],
            ..Default::default()
        },
        "",
    )
    .await;

    let body = drain(&mut rx);
    assert!(body.contains("\"tool_calls\":["), "{body}");
    assert!(body.contains("\"id\":\"call_1\""), "{body}");
    assert!(body.contains("\"name\":\"search\""), "{body}");
    assert!(
        body.contains("\"arguments\":\"{\\\"q\\\":\\\"docker\\\"}\""),
        "{body}"
    );
}

/// Go `TestSSEStream_SendUsage`.
#[tokio::test]
async fn test_sse_stream_send_usage() {
    let (s, mut rx) = SseStream::new("chatcmpl-x", "root", None);
    s.send(ChatCompletionStreamDelta::default(), "stop").await;
    s.send_usage(Some(&ChatCompletionUsage {
        prompt_tokens: 5,
        completion_tokens: 7,
        total_tokens: 12,
    }))
    .await;
    s.done().await;

    let body = drain(&mut rx);
    assert!(body.contains("\"finish_reason\":\"stop\""), "{body}");
    assert!(body.contains("\"choices\":[]"), "{body}");
    assert!(
        body.contains("\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":7,\"total_tokens\":12}"),
        "{body}"
    );
    assert!(body.contains("data: [DONE]"), "{body}");
}

/// Go `TestSSEStream_SendError`.
///
/// Deviation: Go asserts `rec.Flushed` (a recorder concept); the port's
/// frames landing on the channel prove the write happened instead.
#[tokio::test]
async fn test_sse_stream_send_error() {
    let (s, mut rx) = SseStream::new("chatcmpl-x", "root", None);
    s.send_error("model exploded").await;
    let body = drain(&mut rx);
    assert_eq!(
        body,
        "data: {\"error\":{\"message\":\"model exploded\",\"type\":\"internal_error\"}}\n\n"
    );

    s.send(ChatCompletionStreamDelta::default(), "error").await;
    s.done().await;
    let body = drain(&mut rx);
    // One terminating chunk with finish_reason=error (instead of stop).
    assert!(body.contains("\"finish_reason\":\"error\""), "{body}");
    // And the OpenAI sentinel.
    assert!(body.contains("data: [DONE]"), "{body}");
}

/// Go `TestBearerAuthMiddleware` (4 subcases).
#[tokio::test]
async fn test_bearer_auth_middleware() {
    let cases = [
        ("missing", None, StatusCode::UNAUTHORIZED),
        ("wrong scheme", Some("Basic abc"), StatusCode::UNAUTHORIZED),
        ("wrong token", Some("Bearer wrong"), StatusCode::UNAUTHORIZED),
        ("correct token", Some("Bearer secret"), StatusCode::OK),
    ];
    for (name, header, want) in cases {
        let server = new_test_server(&["root"]);
        let router = new_router(
            server,
            &Options {
                api_key: "secret".to_string(),
                ..Default::default()
            },
        );

        let mut builder = Request::builder().method("GET").uri("/v1/models");
        if let Some(h) = header {
            builder = builder.header("authorization", h);
        }
        let res = router
            .oneshot(builder.body(Body::empty()).expect("valid request"))
            .await
            .expect("router is infallible");
        assert_eq!(res.status(), want, "{name}");
    }
}

/// Go `TestBearerAuthMiddleware_AllowsCORSPreflight`.
///
/// CORS preflight must succeed without an Authorization header.
///
/// Deviation: `parse_origins` now delegates to `ruagent_support::httpsec`,
/// so the CORS layer registers for real; the preflight is answered by the
/// CORS middleware (204) before routing. The Go assertion (not 401) holds
/// either way.
#[tokio::test]
async fn test_bearer_auth_middleware_allows_cors_preflight() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            api_key: "secret".to_string(),
            cors_origin: "https://example.com".to_string(),
            ..Default::default()
        },
    );
    let res = router
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/v1/models")
                .header("origin", "https://example.com")
                .header("access-control-request-method", "GET")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");
    assert_ne!(res.status(), StatusCode::UNAUTHORIZED);
}

/// Go `TestHandleChatCompletions_RejectsConcurrentSameConversation`.
#[tokio::test]
async fn test_handle_chat_completions_rejects_concurrent_same_conversation() {
    let server = new_test_server(&["root"]);
    let router = new_router(Arc::clone(&server), &Options::default());

    // Pre-acquire the conversation lock to simulate an in-flight request.
    // The next request with the same id must get 409.
    assert!(server.conversation_locks.try_acquire("conv-x"));

    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .header("x-conversation-id", "conv-x")
                .body(Body::from(
                    r#"{"messages":[{"role":"user","content":"hi"}]}"#,
                ))
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");

    assert_eq!(res.status(), StatusCode::CONFLICT);
    let bytes = to_bytes(res.into_body(), 1 << 20).await.expect("body");
    let body = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert!(
        body.contains("another request is already in flight"),
        "{body}"
    );

    server.conversation_locks.release("conv-x");
}

/// Go `TestNewRouter_RejectsOversizedBody`.
#[tokio::test]
async fn test_new_router_rejects_oversized_body() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            max_request_bytes: 16,
            ..Default::default()
        },
    );
    let res = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"messages":[{"role":"user","content":"this body is far longer than sixteen bytes"}]}"#,
                ))
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

/// Go `TestNewRouter_CORSDisabledByDefault`.
#[tokio::test]
async fn test_new_router_cors_disabled_by_default() {
    let server = new_test_server(&["root"]);
    let router = new_router(server, &Options::default());

    let res = router
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/v1/models")
                .header("origin", "https://example.com")
                .header("access-control-request-method", "GET")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");

    assert!(
        res.headers().get("access-control-allow-origin").is_none(),
        "no CORS header should be emitted when no origin is configured"
    );
}

/// Go `TestRequestTimeoutMiddleware_AppliesDeadline`, on a standalone
/// mini-router exactly like Go's standalone echo app.
///
/// Deviation (ledger 8): Go runs under `synctest` virtual time and asserts
/// `context.DeadlineExceeded`; the port uses a real 5 ms deadline and
/// asserts the handler observed the per-request [`Context`]'s token
/// cancellation instead.
#[tokio::test]
async fn test_request_timeout_middleware_applies_deadline() {
    async fn sleep_handler(Extension(ctx): Extension<Context>) -> String {
        tokio::select! {
            _ = ctx.cancel.cancelled() => "canceled".to_string(),
            _ = tokio::time::sleep(Duration::from_secs(1)) => "too slow".to_string(),
        }
    }
    let app = Router::new()
        .route("/sleep", get(sleep_handler))
        .layer(middleware::from_fn_with_state(
            Duration::from_millis(5),
            crate::chatserver::server::request_timeout,
        ));
    let res = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/sleep")
                .body(Body::empty())
                .expect("valid request"),
        )
        .await
        .expect("router is infallible");
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 1 << 20).await.expect("body");
    assert_eq!(
        String::from_utf8(bytes.to_vec()).expect("utf8"),
        "canceled",
        "handler must observe the deadline cancellation"
    );
}

/// Go `TestBuildSession_AcceptsImageParts`.
#[test]
fn test_build_session_accepts_image_parts() {
    let sess = build_session(
        &[ChatCompletionMessage {
            role: "user".to_string(),
            content: String::new(),
            parts: vec![
                ContentPart {
                    kind: "text".to_string(),
                    text: "What is this?".to_string(),
                    image_url: None,
                },
                ContentPart {
                    kind: "image_url".to_string(),
                    text: String::new(),
                    image_url: Some(ContentImageURL {
                        url: "https://example.com/x.png".to_string(),
                        detail: String::new(),
                    }),
                },
            ],
            ..Default::default()
        }],
        "",
    )
    .expect("must build");

    let all = sess.get_all_messages();
    assert_eq!(all.len(), 1);
    let last = all[0].message.clone();
    assert_eq!(last.role, MessageRole::User);
    assert_eq!(last.multi_content.len(), 2);
    assert_eq!(last.multi_content[0].kind, Some(MessagePartType::Text));
    assert_eq!(last.multi_content[1].kind, Some(MessagePartType::ImageUrl));
    let img = last.multi_content[1].image_url.as_ref().expect("image url");
    assert_eq!(img.url, "https://example.com/x.png");
}

/// Go `TestBuildSession_PartsRouting`. Go iterates a map (random order);
/// the port uses a fixed list — order is not observable.
#[test]
fn test_build_session_parts_routing() {
    let cases = [
        ("", true),
        ("user", true),
        ("custom", true),
        ("assistant", false),
        ("system", false),
        ("tool", false),
    ];
    for (role, want_multi) in cases {
        let sess = build_session(
            &[
                ChatCompletionMessage {
                    role: role.to_string(),
                    content: "body".to_string(),
                    parts: vec![ContentPart {
                        kind: "text".to_string(),
                        text: "hi".to_string(),
                        image_url: None,
                    }],
                    ..Default::default()
                },
                ChatCompletionMessage {
                    role: "user".to_string(),
                    content: "prompt".to_string(),
                    ..Default::default()
                },
            ],
            "",
        )
        .expect("must build");
        let first = sess
            .get_all_messages()
            .into_iter()
            .next()
            .expect("messages")
            .message;
        assert_eq!(
            !first.multi_content.is_empty(),
            want_multi,
            "role {role:?}"
        );
    }
}

/// Go `TestCorsMiddlewareConfig` (11 subcases).
#[test]
fn test_cors_middleware_config() {
    let cases = [
        ("single literal", "https://app.example.com", false),
        (
            "comma list",
            "https://a.example.com, https://b.example.com",
            false,
        ),
        ("regex", r"~^https://[a-z]+\.example\.com$", false),
        ("wildcard", "*", false),
        ("mixed", r"https://a.example.com,~^https://b\.example\.com$", false),
        ("empty entries collapse", ", , https://x.com,,", false),
        ("missing scheme", "app.example.com", true),
        ("with path", "https://example.com/api", true),
        ("with query", "https://example.com?x=1", true),
        ("bad regex", "~[", true),
        ("all blanks", ", , ,", true),
    ];
    for (name, spec, want_err) in cases {
        let res = cors_middleware_config(spec);
        if want_err {
            assert!(res.is_err(), "{name}: must reject {spec:?}");
        } else {
            assert!(res.is_ok(), "{name}: {spec:?} must parse: {:?}", res.err());
        }
    }
}

/// OPTIONS preflight request with an Origin + request-method header.
fn cors_preflight(origin: &str) -> Request<Body> {
    Request::builder()
        .method("OPTIONS")
        .uri("/v1/models")
        .header("origin", origin)
        .header("access-control-request-method", "GET")
        .body(Body::empty())
        .expect("valid request")
}

/// The `Access-Control-Allow-Origin` response header (`""` when absent),
/// mirroring Go's `rec.Header().Get`.
fn allow_origin_header(res: &axum::response::Response) -> String {
    res.headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// Go `TestNewRouter_CORSAllowsConfiguredOrigin`.
#[tokio::test]
async fn test_new_router_cors_allows_configured_origin() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            cors_origin: "https://example.com".to_string(),
            ..Default::default()
        },
    );
    let res = router
        .oneshot(cors_preflight("https://example.com"))
        .await
        .expect("router is infallible");
    assert_eq!(
        allow_origin_header(&res),
        "https://example.com",
        "configured origin must be allowed"
    );
}

/// Go `TestNewRouter_CORSAllowList` (3 subcases).
#[tokio::test]
async fn test_new_router_cors_allow_list() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            cors_origin: "https://a.example.com,https://b.example.com".to_string(),
            ..Default::default()
        },
    );
    let cases = [
        ("https://a.example.com", "https://a.example.com"),
        ("https://b.example.com", "https://b.example.com"),
        ("https://evil.example.com", ""),
    ];
    for (origin, want) in cases {
        let res = router
            .clone()
            .oneshot(cors_preflight(origin))
            .await
            .expect("router is infallible");
        assert_eq!(allow_origin_header(&res), want, "origin {origin}");
    }
}

/// Go `TestNewRouter_CORSRegex` (2 subcases).
#[tokio::test]
async fn test_new_router_cors_regex() {
    let server = new_test_server(&["root"]);
    let router = new_router(
        server,
        &Options {
            cors_origin: r"~^https://[a-z]+\.example\.com$".to_string(),
            ..Default::default()
        },
    );
    let res = router
        .clone()
        .oneshot(cors_preflight("https://staging.example.com"))
        .await
        .expect("router is infallible");
    assert_eq!(
        allow_origin_header(&res),
        "https://staging.example.com",
        "regex-matched origin must be allowed"
    );

    // A non-matching origin must not get the header.
    let res = router
        .oneshot(cors_preflight("https://evil.attacker.com"))
        .await
        .expect("router is infallible");
    assert_eq!(allow_origin_header(&res), "", "non-matching origin");
}
