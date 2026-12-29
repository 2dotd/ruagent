//! Key paths of `pkg/telemetry/genai` (genai_test.go): the chat span over a
//! wrapped stream, content capture gating, nesting, embeddings and error
//! classification.

use std::sync::Arc;

use futures::StreamExt;
use opentelemetry::trace::{SpanKind, Status};
use opentelemetry::Value;
use ruagent_core::chat::{
    FinishReason, Message, MessageDelta, MessageStreamChoice, MessageStreamResponse, Usage,
};
use ruagent_core::{Context, Error};

use super::testing::install;
use super::*;

fn chunk(
    content: &str,
    finish: Option<FinishReason>,
    usage: Option<Usage>,
) -> MessageStreamResponse {
    MessageStreamResponse {
        id: "resp-1".into(),
        model: "claude-served".into(),
        choices: vec![MessageStreamChoice {
            index: 0,
            delta: MessageDelta {
                content: content.into(),
                ..Default::default()
            },
            finish_reason: finish,
        }],
        usage,
        ..Default::default()
    }
}

fn int(v: Option<Value>) -> i64 {
    match v {
        Some(Value::I64(n)) => n,
        other => panic!("not an int: {other:?}"),
    }
}

async fn drain(stream: ruagent_core::provider::MessageStream) {
    let mut stream = stream;
    while stream.next().await.is_some() {}
}

#[tokio::test]
async fn chat_span_records_the_stream() {
    let _lock = crate::test_lock::lock().await;
    std::env::remove_var(ENV_CAPTURE_MESSAGE_CONTENT);
    let rec = install();
    let ctx = with_conversation_id(&Context::background(), "conv-1");
    let req = ChatRequest {
        provider: PROVIDER_ANTHROPIC.into(),
        model: "claude-x".into(),
        stream: true,
        max_tokens: 64,
        temperature: Some(0.5),
        ..Default::default()
    };
    let (_ctx, span) = start_chat(&ctx, &req);
    let usage = Usage {
        input_tokens: 10,
        output_tokens: 5,
        cached_input_tokens: 3,
        cache_write_tokens: 2,
        ..Default::default()
    };
    let inner = futures::stream::iter(vec![
        Ok(chunk("he", None, None)),
        Ok(chunk("llo", Some(FinishReason::Stop), Some(usage))),
    ]);
    drain(wrap_stream(Arc::new(span), Box::pin(inner))).await;

    let s = rec.span("chat claude-x");
    assert_eq!(s.kind, SpanKind::Client);
    assert_eq!(s.ended, 1, "ended once, though the stream also dropped");
    assert_eq!(s.attr(ATTR_PROVIDER_NAME).unwrap().as_str(), "anthropic");
    assert_eq!(s.attr(ATTR_CONVERSATION_ID).unwrap().as_str(), "conv-1");
    assert_eq!(s.attr(ATTR_REQUEST_TEMPERATURE), Some(Value::F64(0.5)));
    assert_eq!(
        s.attr(ATTR_RESPONSE_MODEL).unwrap().as_str(),
        "claude-served"
    );
    assert_eq!(s.attr(ATTR_RESPONSE_ID).unwrap().as_str(), "resp-1");
    assert!(s.attr(ATTR_RESPONSE_TIME_TO_FIRST_CHUNK).is_some());
    assert_eq!(
        int(s.attr(ATTR_USAGE_INPUT_TOKENS)),
        15,
        "Anthropic input includes cached tokens"
    );
    assert_eq!(int(s.attr(ATTR_USAGE_CACHE_READ_INPUT_TOKENS)), 3);
    assert_eq!(
        s.attr(ATTR_RESPONSE_FINISH_REASONS).unwrap().to_string(),
        "[\"stop\"]"
    );
    assert!(
        s.attr(ATTR_OUTPUT_MESSAGES).is_none(),
        "content capture is opt-in"
    );
}

#[tokio::test]
async fn content_capture_is_opt_in_and_can_be_forced_off() {
    let _lock = crate::test_lock::lock().await;
    std::env::set_var(ENV_CAPTURE_MESSAGE_CONTENT, "true");
    let rec = install();
    let messages = [Message::system("be terse"), Message::user("hi")];
    let req = ChatRequest {
        provider: "openai".into(),
        model: "on".into(),
        ..Default::default()
    };
    let (_c, span) = start_chat(&Context::background(), &req);
    set_input_messages(&span, &messages);
    drain(wrap_stream(
        Arc::new(span),
        Box::pin(futures::stream::iter(vec![Ok(chunk("ok", None, None))])),
    ))
    .await;
    let off = without_content_capture(&Context::background());
    let (_c, span) = start_chat(
        &off,
        &ChatRequest {
            model: "off".into(),
            ..req
        },
    );
    set_input_messages(&span, &messages);
    span.record_error(&Error::Provider("secret prompt text".into()), "");
    span.end();
    std::env::remove_var(ENV_CAPTURE_MESSAGE_CONTENT);

    let on = rec.span("chat on");
    assert_eq!(
        on.attr(ATTR_SYSTEM_INSTRUCTIONS).unwrap().as_str(),
        r#"[{"role":"system","parts":[{"type":"text","content":"be terse"}]}]"#
    );
    assert_eq!(
        on.attr(ATTR_INPUT_MESSAGES).unwrap().as_str(),
        r#"[{"role":"user","parts":[{"type":"text","content":"hi"}]}]"#
    );
    assert_eq!(
        on.attr(ATTR_OUTPUT_MESSAGES).unwrap().as_str(),
        r#"[{"role":"assistant","parts":[{"type":"text","content":"ok"}]}]"#
    );
    let off = rec.span("chat off");
    assert!(off.attr(ATTR_INPUT_MESSAGES).is_none());
    assert_eq!(
        off.status,
        Status::error(ERROR_TYPE_OTHER),
        "only the class"
    );
    assert!(off.errors.is_empty(), "the error text stays off the span");
}

#[tokio::test]
async fn spans_nest_and_errors_end_the_stream_span() {
    let _lock = crate::test_lock::lock().await;
    let rec = install();
    let (ctx, fallback) = start_fallback(&Context::background(), "root", "m1", false);
    let (_c, span) = start_chat(&ctx, &ChatRequest::default());
    let inner = futures::stream::iter(vec![Err(Error::Status {
        status: 429,
        retry_after: None,
        message: "slow down".into(),
    })]);
    drain(wrap_stream(Arc::new(span), Box::pin(inner))).await;
    fallback.increment_attempt();
    fallback.end();

    let parent = rec.span("runtime.fallback");
    let chat = rec.span("chat");
    assert_eq!(chat.parent_span_id, parent.span_id);
    assert_eq!(chat.attr("error.type").unwrap().as_str(), "rate_limit");
    assert_eq!(int(parent.attr(ATTR_FALLBACK_ATTEMPTS)), 1);
}

#[tokio::test]
async fn embedding_span_records_usage() {
    let _lock = crate::test_lock::lock().await;
    let rec = install();
    let req = EmbeddingRequest {
        provider: "openai".into(),
        model: "text-embedding-3-small".into(),
        batch_size: 3,
        ..Default::default()
    };
    let (_c, span) = start_embedding(&Context::background(), &req);
    span.set_input_tokens(12);
    span.set_dimensions(1536);
    span.end();
    span.end();
    let s = rec.span("embeddings text-embedding-3-small");
    assert_eq!(s.ended, 1);
    assert_eq!(int(s.attr(ATTR_USAGE_INPUT_TOKENS)), 12);
    assert_eq!(int(s.attr(ATTR_EMBEDDINGS_DIMENSION_COUNT)), 1536);
    assert_eq!(int(s.attr("cagent.embeddings.batch_size")), 3);
}

#[test]
fn classify_error_rows() {
    let status = |status| Error::Status {
        status,
        retry_after: None,
        message: "x".into(),
    };
    for (err, want) in [
        (Error::Cancelled, "context_canceled"),
        (status(401), "auth"),
        (status(403), "forbidden"),
        (status(429), "rate_limit"),
        (
            Error::Provider("maximum context length exceeded".into()),
            "context_length_exceeded",
        ),
        (
            Error::Provider("blocked by content filter".into()),
            "content_policy",
        ),
        (Error::Provider("boom".into()), ERROR_TYPE_OTHER),
    ] {
        assert_eq!(classify_error(&err), want, "{err}");
    }
    assert_eq!(
        provider_name_for_config("amazon-bedrock"),
        PROVIDER_AWS_BEDROCK
    );
    assert_eq!(
        server_address_from_url("https://api.x.com:8443/v1"),
        ("api.x.com".into(), 8443)
    );
}
