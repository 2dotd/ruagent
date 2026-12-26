//! Port of docker-agent `pkg/fake/proxy_test.go`.
//!
//! Two Go tests already have Rust counterparts as in-crate unit tests and
//! are ledger-only here (see `docs/port/fake.md`):
//! `TestDefaultMatcherNormalizesPromptFilePaths` → `matcher::tests::
//! normalizes_prompt_file_paths` and `TestEvaluatorMatcherPreservesEvidence`
//! → `matcher::tests::evaluator_matcher_preserves_evidence`.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, Method, StatusCode};
use tokio::sync::{mpsc, oneshot};

use ruagent_fake::proxy::{
    api_key_header_updater_with, gated_stream_copy as gated_stream_copy_fn,
    is_stream_response as is_stream_response_fn, simulated_stream_copy, stream_copy,
    target_url_for_host as target_url_for_host_fn, GateFuture, StreamEventGate, Writer,
};
use ruagent_fake::transport::{full_body, Body, ProxyRequest, ProxyResponse};

mod common;
use common::{drain, env_map};

/// Builds a `Body` that yields what `rx` receives and then blocks while the
/// sender stays alive (Go: `slowReader` / `io.Pipe` left open). When the
/// sender drops, the stream ends with EOF (Go: `slowReader.Close`).
fn slow_body(rx: mpsc::Receiver<io::Result<Bytes>>) -> Body {
    Box::pin(futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }))
}

// Go: TestAPIKeyHeaderUpdater
#[test]
fn api_key_header_updater() {
    let cases = [
        (
            "OpenAI",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
            "test-openai-key",
            "authorization",
            "Bearer test-openai-key",
        ),
        (
            "Anthropic",
            "https://api.anthropic.com",
            "ANTHROPIC_API_KEY",
            "test-anthropic-key",
            "x-api-key",
            "test-anthropic-key",
        ),
        (
            "Google",
            "https://generativelanguage.googleapis.com",
            "GOOGLE_API_KEY",
            "test-google-key",
            "x-goog-api-key",
            "test-google-key",
        ),
        (
            "Mistral",
            "https://api.mistral.ai/v1",
            "MISTRAL_API_KEY",
            "test-mistral-key",
            "authorization",
            "Bearer test-mistral-key",
        ),
        (
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            "OPENROUTER_API_KEY",
            "test-openrouter-key",
            "authorization",
            "Bearer test-openrouter-key",
        ),
    ];
    for (name, host, env_key, env_value, header, want) in cases {
        // Go: t.Setenv(envKey, envValue) + APIKeyHeaderUpdater; the `_with`
        // seam injects the env without touching the process environment.
        let env = env_map(vec![(env_key, env_value)]);
        let mut req = ProxyRequest::new(Method::POST, "https://example.com");
        api_key_header_updater_with(&env, host, &mut req);
        assert_eq!(req.header(header), want, "{name}: {host}");
    }
}

// Go: TestAPIKeyHeaderUpdater_UnknownHost
#[test]
fn api_key_header_updater_unknown_host() {
    let env = env_map(vec![]);
    let mut req = ProxyRequest::new(Method::POST, "https://example.com");
    api_key_header_updater_with(&env, "https://unknown.host.com", &mut req);
    assert_eq!(req.header("authorization"), "");
    assert_eq!(req.header("x-api-key"), "");
}

// Go: TestTargetURLForHost
#[test]
fn target_url_for_host() {
    for (host, known) in [
        ("https://api.openai.com/v1", true),
        ("https://api.anthropic.com", true),
        ("https://generativelanguage.googleapis.com", true),
        ("https://api.mistral.ai/v1", true),
        ("https://openrouter.ai/api/v1", true),
        ("https://unknown.host.com", false),
    ] {
        assert_eq!(
            target_url_for_host_fn(host, "/v1").is_some(),
            known,
            "{host}"
        );
    }
}

// Go: TestTargetURLForHost_RewritesRequestURL
#[test]
fn target_url_for_host_rewrites_request_url() {
    for (name, host, path, want) in [
        (
            "OpenAI",
            "https://api.openai.com/v1",
            "/v1/chat/completions?stream=true",
            "https://api.openai.com/v1/chat/completions?stream=true",
        ),
        (
            "OpenRouter preserves API prefix",
            "https://openrouter.ai/api/v1",
            "/v1/chat/completions?stream=true",
            "https://openrouter.ai/api/v1/chat/completions?stream=true",
        ),
    ] {
        let got = target_url_for_host_fn(host, path);
        assert_eq!(got.as_deref(), Some(want), "{name}");
    }
}

// Go: TestIsStreamResponse
#[tokio::test]
async fn is_stream_response() {
    let cases = [
        ("SSE content type", "text/event-stream", "data: hello", true),
        (
            "No headers but SSE data body",
            "",
            "data: {\"chunk\": 1}\n",
            true,
        ),
        (
            "No headers but SSE event body (Anthropic format)",
            "",
            "event: message_start\ndata: {\"type\":\"message_start\"}\n",
            true,
        ),
        (
            "JSON response",
            "application/json",
            r#"{"result": "ok"}"#,
            false,
        ),
        ("No headers, non-SSE body", "", r#"{"result": "ok"}"#, false),
        (
            "NDJSON content type",
            "application/x-ndjson",
            r#"{"line":1}"#,
            true,
        ),
    ];
    for (name, content_type, body, want) in cases {
        let mut headers = HeaderMap::new();
        if !content_type.is_empty() {
            headers.insert("content-type", content_type.parse().unwrap());
        }
        let mut resp = ProxyResponse {
            status: StatusCode::OK,
            headers,
            body: full_body(body),
        };
        assert_eq!(is_stream_response_fn(&mut resp).await, want, "{name}");
        // The peeked first chunk must be restored to the body.
        let read = resp.collect().await.unwrap();
        assert_eq!(&read[..], body.as_bytes(), "{name}");
    }
}

// Go: TestStreamCopy_ContextCancellation
#[tokio::test]
async fn stream_copy_context_cancellation() {
    let (btx, brx) = mpsc::channel(4);
    let body = slow_body(brx);

    let (tx, _rx) = mpsc::channel(16);
    let w = Writer::new(tx);
    let task = tokio::spawn({
        let w = w.clone();
        async move { stream_copy(&w, body).await }
    });

    // Write some data to ensure stream_copy is actively reading before we
    // cancel (Go's comment verbatim).
    btx.send(Ok(Bytes::from_static(b"initial"))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Cancel — stream_copy should return promptly.
    w.cancel_token().cancel();
    let r = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("stream_copy did not return after context cancellation")
        .unwrap();
    assert!(r.is_ok());
}

// Go: TestStreamCopy_NormalCompletion
#[tokio::test]
async fn stream_copy_normal_completion() {
    let (tx, mut rx) = mpsc::channel(16);
    let w = Writer::new(tx);
    stream_copy(&w, full_body("test data")).await.unwrap();
    assert_eq!(drain(&mut rx), b"test data");
}

// Go: TestSimulatedStreamCopy_SSEEvents
#[tokio::test]
async fn simulated_stream_copy_sse_events() {
    let sse_data = "data: {\"chunk\": 1}\n\ndata: {\"chunk\": 2}\n\ndata: [DONE]\n\n";
    let (tx, mut rx) = mpsc::channel(64);
    let w = Writer::new(tx);
    let chunk_delay = Duration::from_millis(10);

    let start = Instant::now();
    simulated_stream_copy(&w, full_body(sse_data), chunk_delay)
        .await
        .unwrap();
    let elapsed = start.elapsed();

    let written = String::from_utf8(drain(&mut rx)).unwrap();
    assert!(written.contains("data: {\"chunk\": 1}"), "{written}");
    assert!(written.contains("data: {\"chunk\": 2}"), "{written}");
    assert!(written.contains("data: [DONE]"), "{written}");

    // Go asserts the delay under synctest's fake clock; the real tokio timer
    // also never fires before its deadline, so 3 data lines take ≥ 3×10ms.
    assert!(
        elapsed >= 3 * chunk_delay,
        "should have delays between data chunks, elapsed {elapsed:?}"
    );
}

// Go: TestSimulatedStreamCopy_ContextCancellation
#[tokio::test]
async fn simulated_stream_copy_context_cancellation() {
    let (btx, brx) = mpsc::channel(4);
    let body = slow_body(brx);
    // Write the first chunk then leave the stream open (Go: io.Pipe left
    // unclosed, simulating a slow stream).
    btx.send(Ok(Bytes::from_static(b"data: first\n")))
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::channel(64);
    let w = Writer::new(tx);
    let task = tokio::spawn({
        let w = w.clone();
        async move { simulated_stream_copy(&w, body, Duration::from_millis(10)).await }
    });

    // Wait until the first chunk has been written to the client side (Go:
    // notifyWriter's first-write signal).
    let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for first chunk to be written")
        .unwrap()
        .unwrap();
    assert_eq!(&first[..], b"data: first\n");

    // Cancel the client side and close the body (Go: cancel + pipe close).
    w.cancel_token().cancel();
    drop(btx);
    let r = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("simulated_stream_copy did not return after context cancellation");
    // Go tolerates an error here ("may return an error due to pipe closed");
    // the Rust copy returns Ok once the writer reports done.
    let _ = r.unwrap();
}

// Go: TestGatedStreamCopy
#[tokio::test]
async fn gated_stream_copy() {
    for newline in ["\n", "\r\n"] {
        for cancel_stream in [false, true] {
            let first =
                format!("event: delta{newline}data: first{newline}data: second{newline}{newline}");
            let rest = format!("data: last{newline}{newline}data: unterminated");

            let (tx, mut rx) = mpsc::channel(64);
            let w = Writer::new(tx);
            let body = full_body(format!("{first}{rest}"));

            // The gate records every event; on the first one it signals the
            // test and parks until released (Go: the `resume` channel).
            let (notify_tx, mut notify_rx) = mpsc::unbounded_channel();
            let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let resume_slot: Arc<Mutex<Option<oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
            let gate: StreamEventGate = {
                let (events, notify_tx, resume_slot, first) = (
                    events.clone(),
                    notify_tx,
                    resume_slot.clone(),
                    first.clone(),
                );
                Arc::new(move |event: &[u8]| -> Option<GateFuture> {
                    let s = String::from_utf8_lossy(event).into_owned();
                    events.lock().unwrap().push(s.clone());
                    if s == first {
                        let _ = notify_tx.send(());
                        let (resume_tx, resume_rx) = oneshot::channel();
                        *resume_slot.lock().unwrap() = Some(resume_tx);
                        Some(Box::pin(async move {
                            let _ = resume_rx.await;
                        }))
                    } else {
                        None
                    }
                })
            };

            let task = tokio::spawn({
                let w = w.clone();
                async move { gated_stream_copy_fn(&w, body, &gate).await }
            });

            // The gate fires only after the complete first event is flushed.
            tokio::time::timeout(Duration::from_secs(2), notify_rx.recv())
                .await
                .expect("gate never saw the first event")
                .unwrap();
            assert!(
                !task.is_finished(),
                "stream finished before the gate was released"
            );
            let flushed = String::from_utf8(drain(&mut rx)).unwrap();
            assert_eq!(flushed, first, "flush the complete event before waiting");
            assert_eq!(*events.lock().unwrap(), vec![first.clone()]);

            if cancel_stream {
                w.cancel_token().cancel();
            } else {
                resume_slot
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
            }
            task.await.unwrap().unwrap();

            let mut written = flushed.into_bytes();
            written.extend_from_slice(&drain(&mut rx));
            let written = String::from_utf8(written).unwrap();
            let events = events.lock().unwrap().clone();
            if cancel_stream {
                assert_eq!(written, first);
                assert_eq!(events, vec![first]);
            } else {
                assert_eq!(written, format!("{first}{rest}"));
                assert_eq!(
                    events,
                    vec![
                        first,
                        format!("data: last{newline}{newline}"),
                        "data: unterminated".to_string(),
                    ]
                );
            }
        }
    }
}
