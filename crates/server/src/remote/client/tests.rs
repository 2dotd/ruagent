//! Port of docker-agent `pkg/runtime/remote/client_test.go` (12 tests,
//! 1:1 in Go order). Deviations:
//!
//! - Go's `httptest.Server` becomes an axum server on an ephemeral port;
//!   Go's per-test private `http.Transport` has no reqwest equivalent
//!   (clients are independent by construction), so test 1 ports only the
//!   portable assertions.
//! - Go asserts inside request handlers (`require`/`assert`); Rust records
//!   handler-side violations in a shared vector and asserts them empty
//!   after the stream ends (a handler panic would abort the connection).
//! - Rust's `mpsc::Receiver` has no `len()`, so test 7's
//!   `Eventually(len(stream) == capacity)` becomes: wait for the server's
//!   written-all flag, settle, cancel, assert the stream drains closed.
//! - Go's test-level `ctx` timeouts become bounded per-`recv` waits
//!   (`drain_until_closed`), so a bug fails instead of hanging.
//! - `Event::SessionTitle` requires `session_id` on the Rust wire, so the
//!   Go wires for that variant carry `"session_id":""` where Go relied on
//!   the zero value (tests 5, 8, 9).

use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use futures::StreamExt;
use ruagent_core::Context;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::Event;
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;

use crate::remote::DEFAULT_EVENT_CHANNEL_CAPACITY;
use super::*;

/// Go `newTestClient`: options applied over the client defaults. Go
/// prepends a private-transport `http.Client` with a 30s timeout; Rust's
/// `new_client` already defaults to a 30s deadline and reqwest has no
/// injectable transport (deviation: ledger §5).
fn new_test_client(base_url: &str, opts: impl IntoIterator<Item = ClientOption>) -> Client {
    new_client(base_url, opts).unwrap()
}

/// Go `httptest.Server`: axum on an ephemeral port. `Drop` aborts the
/// serve task (Go: `srv.Close`).
struct TestServer {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start<F, Fut>(handler: F) -> TestServer
    where
        F: Fn(Request) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(handler);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        TestServer { url, task }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn frame(data: &str) -> Vec<u8> {
    format!("data: {data}\n\n").into_bytes()
}

fn id_frame(id: u64, data: &str) -> Vec<u8> {
    format!("id: {id}\ndata: {data}\n\n").into_bytes()
}

/// SSE response that ends (EOF) after `frames` — the Go handlers that
/// simply return.
fn sse_response(frames: Vec<Vec<u8>>) -> Response {
    let stream = futures::stream::iter(frames).map(Ok::<_, Infallible>);
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// SSE response that holds the connection open after `frames` (Go: the
/// handler blocks on the request context).
fn sse_response_hold(frames: Vec<Vec<u8>>) -> Response {
    let stream = futures::stream::iter(frames)
        .map(Ok::<_, Infallible>)
        .chain(futures::stream::pending::<Result<Vec<u8>, Infallible>>());
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// Go `awaitEvent`: bounded wait for the next event; fail if the channel
/// closes first. Go filters by type; the Rust callers match the variant.
/// (tokio 1.55: `Receiver::recv` yields `None` once closed.)
async fn next_event(rx: &mut mpsc::Receiver<Event>, what: &str) -> Event {
    match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        Ok(Some(ev)) => ev,
        Ok(None) => panic!("event channel closed while waiting for {what}"),
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

/// Drain the stream until it closes, with a per-`recv` bound (Go: the
/// test's `ctx` timeout closes the stream; the Rust bound fails instead
/// of hanging).
async fn drain_until_closed(rx: &mut mpsc::Receiver<Event>, what: &str) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Some(ev)) => events.push(ev),
            Ok(None) => break,
            Err(_) => panic!("stream did not close within 5s (draining {what})"),
        }
    }
    events
}

/// Go `drainEvents` (events_test.go): non-blocking drain.
#[allow(dead_code)] // consumed by the remote_runtime slice's tests
fn drain_events(rx: &mut mpsc::Receiver<Event>) -> Vec<Event> {
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    events
}

/// Record a handler-side assertion violation (Go asserts in-handler; a
/// panic there would abort the connection instead of failing the test).
fn violation(violations: &Mutex<Vec<String>>, msg: String) {
    violations.lock().unwrap().push(msg);
}

fn header(req: &Request, name: &str) -> String {
    req.headers()
        .get(name)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// Go `TestNewTestClientUsesPrivateTransport`. Rust has no injectable
/// transport (reqwest::Client is opaque), so the private-transport and
/// `streamingHTTPClient` assertions are not portable; the timeout
/// bookkeeping and option precedence are.
#[tokio::test]
async fn test_new_test_client_uses_private_transport() {
    let client = new_test_client("http://127.0.0.1:1", []);
    // Go: WithHTTPClient(&http.Client{Timeout: 30s}) is prepended by
    // newTestClient; the Rust default matches.
    assert_eq!(client.timeout, Duration::from_secs(30));

    let timed =
        new_test_client("http://127.0.0.1:1", [with_timeout(Duration::from_millis(100))]);
    assert_eq!(timed.timeout, Duration::from_millis(100));

    // Option precedence: later options win (Go applies opts in order).
    let both = new_test_client(
        "http://127.0.0.1:1",
        [
            with_timeout(Duration::from_millis(100)),
            with_timeout(Duration::from_secs(5)),
        ],
    );
    assert_eq!(both.timeout, Duration::from_secs(5));

    // Go: the streaming client zeroes Timeout but shares the transport.
    // Rust streaming applies no per-request timeout at all (see
    // run_agent / open_session_event_stream); the field is untouched.
    let _ = timed.http.clone();
}

/// Go `TestClient_StreamSessionEvents_DeliversMultipleEvents`: the SSE
/// stream stays open across multiple events instead of being torn down
/// when StreamSessionEvents returns (regression: a deferred cancel killed
/// the in-flight request).
#[tokio::test]
async fn test_stream_session_events_delivers_multiple_events() {
    // proceed gates each subsequent event on the client having consumed
    // the previous one, guaranteeing the events arrive in separate reads
    // without timing dependence.
    let (proceed_tx, proceed_rx) = mpsc::channel::<()>(3);
    let gate = Arc::new(tokio::sync::Mutex::new(Some(proceed_rx)));
    let srv = TestServer::start(move |_req: Request| {
        let gate = Arc::clone(&gate);
        async move {
            let rx = gate.lock().await.take();
            let stream = futures::stream::unfold((0u8, rx), |(step, mut rx)| async move {
                // Go: for i := 1..=3 { if i > 1 { <-proceed }; write t_i }
                // then the handler returns (EOF) — the EOF check must come
                // before the next gate wait.
                let next = step + 1;
                if next > 3 {
                    return None;
                }
                if step > 0 {
                    match rx.as_mut() {
                        Some(rx) => {
                            rx.recv().await?;
                        }
                        None => return None,
                    }
                }
                let payload =
                    format!(r#"{{"type":"session_title","session_id":"s","title":"t{next}"}}"#);
                Some((
                    Ok::<_, Infallible>(frame(&payload)),
                    (next, rx),
                ))
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let mut stream = client.stream_session_events(&ctx, "s").await.unwrap();

    let mut titles: Vec<String> = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), stream.recv()).await {
            Ok(Some(ev)) => {
                // Go skips non-SessionTitle events.
                if let Event::SessionTitle { title, .. } = ev {
                    titles.push(title);
                    if titles.len() < 3 {
                        proceed_tx.send(()).await.unwrap();
                    }
                }
            }
            Ok(None) => break,
            Err(_) => panic!("stream did not close within 5s"),
        }
    }
    assert_eq!(titles, vec!["t1", "t2", "t3"]);
}

/// Go `TestClient_StreamSessionEvents_StopsWhenContextCancelled`:
/// cancelling the caller's context tears down the stream and closes the
/// returned channel.
#[tokio::test]
async fn test_stream_session_events_stops_when_context_cancelled() {
    let srv = TestServer::start(|_req: Request| async {
        // Ticker: one frame per 20ms until the client goes away (Go:
        // time.Ticker + r.Context().Done()).
        let stream = futures::stream::unfold(
            tokio::time::interval(Duration::from_millis(20)),
            |mut interval| async move {
                interval.tick().await;
                Some((
                    Ok::<_, Infallible>(
                        frame(r#"{"type":"session_title","session_id":"s","title":"x"}"#),
                    ),
                    interval,
                ))
            },
        );
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap()
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let ctx = ctx.child();
    let mut stream = client.stream_session_events(&ctx, "s").await.unwrap();

    // Drain at least one event to confirm the stream is live.
    match tokio::time::timeout(Duration::from_secs(2), stream.recv()).await {
        Ok(Some(_ev)) => {}
        _ => panic!("no events received before cancel"),
    }

    ctx.cancel.cancel();

    // Channel must close in a bounded time after cancel.
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while stream.recv().await.is_some() {}
    })
    .await;
    assert!(
        closed.is_ok(),
        "channel was not closed after context cancel"
    );
}

/// Go `TestClient_RunAgentIgnoresTotalHTTPTimeout`: a streaming run is not
/// cut off by the configured total HTTP timeout, and the supplied client
/// is not mutated.
#[tokio::test]
async fn test_run_agent_ignores_total_http_timeout() {
    let (proceed_tx, proceed_rx) = mpsc::channel::<()>(1);
    let gate = Arc::new(tokio::sync::Mutex::new(Some(proceed_rx)));
    let srv = TestServer::start(move |_req: Request| {
        let gate = Arc::clone(&gate);
        async move {
            let rx = gate.lock().await.take();
            // Frame 1 now; after proceed, "last" + stream_stopped in one
            // write (Go's single Fprintf), then EOF.
            let stream = futures::stream::unfold((0u8, rx), |(phase, mut rx)| async move {
                match phase {
                    0 => Some((
                        Ok::<_, Infallible>(
                            frame(r#"{"type":"warning","message":"first"}"#),
                        ),
                        (1, rx),
                    )),
                    1 => {
                        let proceed = match rx.as_mut() {
                            Some(rx) => rx.recv().await.is_some(),
                            None => false,
                        };
                        if !proceed {
                            return None;
                        }
                        let mut tail = frame(r#"{"type":"warning","message":"last"}"#);
                        tail.extend_from_slice(&frame(r#"{"type":"stream_stopped"}"#));
                        Some((Ok::<_, Infallible>(tail), (2, rx)))
                    }
                    _ => None,
                }
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
    })
    .await;

    let client =
        new_test_client(&srv.url, [with_timeout(Duration::from_millis(100))]);
    let ctx = Context::background();
    let mut stream = client
        .run_agent(&ctx, "s", "agent.yaml", &[], "")
        .await
        .unwrap();
    let first = next_event(&mut stream, "first event").await;
    match first {
        Event::Warning { message, .. } => assert_eq!(message, "first"),
        other => panic!("got {other:?}"),
    }
    // Let the configured total timeout expire while the stream is healthy.
    tokio::time::sleep(Duration::from_millis(200)).await;
    proceed_tx.send(()).await.unwrap();
    let got = drain_until_closed(&mut stream, "test 4").await;
    assert_eq!(got.len(), 2);
    assert!(matches!(got[1], Event::StreamStopped { .. }));
    match &got[0] {
        Event::Warning { message, .. } => assert_eq!(message, "last"),
        other => panic!("got {other:?}"),
    }
    assert_eq!(
        client.timeout,
        Duration::from_millis(100),
        "do not mutate the supplied client"
    );
}

/// Go `TestClient_StreamSessionEventsReconnectsFromLastDeliveredID`:
/// reconnect resumes from the last delivered id; unknown events advance
/// the cursor too; stale ids are skipped; `session_exited` is terminal.
#[tokio::test]
async fn test_stream_session_events_reconnects_from_last_delivered_id() {
    let calls = Arc::new(AtomicI32::new(0));
    let violations = Arc::new(Mutex::new(Vec::new()));
    let (calls_h, violations_h) = (Arc::clone(&calls), Arc::clone(&violations));
    let srv = TestServer::start(move |req: Request| {
        let calls = Arc::clone(&calls_h);
        let violations = Arc::clone(&violations_h);
        async move {
            if header(&req, "authorization") != "Bearer secret" {
                violation(
                    &violations,
                    format!("authorization: {}", header(&req, "authorization")),
                );
            }
            let last_event = header(&req, "last-event-id");
            match calls.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    if !last_event.is_empty() {
                        violation(&violations, format!("last-event-id: {last_event}"));
                    }
                    // Wires carry "session_id":"" (Rust SessionTitle
                    // requires it; Go relied on the zero value).
                    sse_response(vec![
                        id_frame(1, r#"{"type":"session_title","session_id":"","title":"one"}"#),
                        id_frame(2, r#"{"type":"future_event"}"#),
                    ])
                }
                1 => {
                    if last_event != "2" {
                        violation(
                            &violations,
                            format!("last-event-id: {last_event} (unknown events advance the cursor too)"),
                        );
                    }
                    sse_response(vec![
                        id_frame(
                            2,
                            r#"{"type":"session_title","session_id":"","title":"duplicate"}"#,
                        ),
                        id_frame(
                            3,
                            r#"{"type":"session_title","session_id":"","title":"three"}"#,
                        ),
                        id_frame(4, r#"{"type":"session_exited"}"#),
                    ])
                }
                _ => {
                    violation(&violations, "reconnected after session_exited".into());
                    sse_response(vec![])
                }
            }
        }
    })
    .await;

    let client = new_test_client(&srv.url, [with_auth_token("secret")]);
    let ctx = Context::background();
    let mut stream = client.stream_session_events(&ctx, "s").await.unwrap();
    let events = drain_until_closed(&mut stream, "test 5").await;
    let titles: Vec<String> = events
        .iter()
        .map(|ev| match ev {
            Event::SessionTitle { title, .. } => title.clone(),
            other => panic!("got {other:?}"),
        })
        .collect();
    assert_eq!(titles, vec!["one".to_string(), "three".to_string()]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let violations = violations.lock().unwrap();
    assert!(violations.is_empty(), "{violations:?}");
}

/// Go `TestClient_StreamSessionEventsGapRequiresSnapshot`: a gap event is
/// terminal and demands a snapshot reload; the base URL's `since` query
/// must not override the explicit cursor.
#[tokio::test]
async fn test_stream_session_events_gap_requires_snapshot() {
    let calls = Arc::new(AtomicI32::new(0));
    let violations = Arc::new(Mutex::new(Vec::new()));
    let (calls_h, violations_h) = (Arc::clone(&calls), Arc::clone(&violations));
    let srv = TestServer::start(move |req: Request| {
        let calls = Arc::clone(&calls_h);
        let violations = Arc::clone(&violations_h);
        async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let last_event = header(&req, "last-event-id");
            if last_event != "7" {
                violation(&violations, format!("last-event-id: {last_event}"));
            }
            let query = req.uri().query().unwrap_or("");
            if query
                .split('&')
                .any(|pair| pair == "since" || pair.starts_with("since="))
            {
                violation(&violations, format!("since query: {query}"));
            }
            sse_response(vec![
                frame(r#"{"type":"gap"}"#),
                id_frame(99, r#"{"type":"session_title","title":"partial history"}"#),
            ])
        }
    })
    .await;

    let client = new_test_client(&format!("{}?since=1", srv.url), []);
    let ctx = Context::background();
    let mut stream = client
        .stream_session_events_since(&ctx, "s", 7)
        .await
        .unwrap();
    let events = drain_until_closed(&mut stream, "test 6").await;
    assert_eq!(events.len(), 1);
    match &events[0] {
        Event::Error { error, .. } => {
            assert!(error.contains("reload the session snapshot"), "{error}");
        }
        other => panic!("got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let violations = violations.lock().unwrap();
    assert!(violations.is_empty(), "{violations:?}");
}

/// Go `TestClient_SSECancelWithUnreadFullBuffer`: cancelling with a full
/// event buffer tears the stream down instead of leaving it open, for both
/// the session-event and run-agent paths.
#[tokio::test]
async fn test_sse_cancel_with_unread_full_buffer() {
    for run in [false, true] {
        run_sse_cancel_with_unread_full_buffer(run).await;
    }
}

async fn run_sse_cancel_with_unread_full_buffer(run: bool) {
    let written = Arc::new(AtomicBool::new(false));
    let written_h = Arc::clone(&written);
    let srv = TestServer::start(move |_req: Request| {
        let written = Arc::clone(&written_h);
        async move {
            let frames: Vec<Vec<u8>> = (1..=2 * DEFAULT_EVENT_CHANNEL_CAPACITY)
                .map(|i| id_frame(i as u64, r#"{"type":"warning","message":"x"}"#))
                .collect();
            // Set once the frames are queued (hyper flushes per chunk).
            written.store(true, Ordering::SeqCst);
            // Hold the connection open (Go: <-r.Context().Done()).
            sse_response_hold(frames)
        }
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let mut stream = if run {
        client
            .run_agent(&ctx, "s", "agent.yaml", &[], "")
            .await
            .unwrap()
    } else {
        client.stream_session_events(&ctx, "s").await.unwrap()
    };

    // Go: Eventually(len(stream) == capacity). Rust receivers have no
    // len(): wait for the server's written-all flag, settle so the client
    // buffers events, then cancel.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !written.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    ctx.cancel.cancel();

    // The stream must drain closed within 2s.
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while stream.recv().await.is_some() {}
    })
    .await;
    assert!(
        closed.is_ok(),
        "cancelled stream stayed open (run={run})"
    );
}

/// Go `TestClient_StreamSessionEventsReconnectsAfterEmptyConnection`: an
/// EOF with no data resumes from cursor zero instead of giving up.
#[tokio::test]
async fn test_stream_session_events_reconnects_after_empty_connection() {
    let calls = Arc::new(AtomicI32::new(0));
    let violations = Arc::new(Mutex::new(Vec::new()));
    let (calls_h, violations_h) = (Arc::clone(&calls), Arc::clone(&violations));
    let srv = TestServer::start(move |req: Request| {
        let calls = Arc::clone(&calls_h);
        let violations = Arc::clone(&violations_h);
        async move {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                // Comment-only connection: EOF with no data.
                sse_response(vec![b": ping\n\n".to_vec()])
            } else {
                let last_event = header(&req, "last-event-id");
                if last_event != "0" {
                    violation(&violations, format!("last-event-id: {last_event}"));
                }
                sse_response(vec![
                    id_frame(
                        1,
                        r#"{"type":"session_title","session_id":"","title":"recovered"}"#,
                    ),
                    id_frame(2, r#"{"type":"session_exited"}"#),
                ])
            }
        }
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let mut stream = client.stream_session_events(&ctx, "s").await.unwrap();
    let events = drain_until_closed(&mut stream, "test 8").await;
    assert_eq!(events.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let violations = violations.lock().unwrap();
    assert!(violations.is_empty(), "{violations:?}");
}

/// Go `TestClient_StreamSessionEventsIgnoresTotalHTTPTimeout`: the
/// configured total timeout does not cut off a healthy event stream.
#[tokio::test]
async fn test_stream_session_events_ignores_total_http_timeout() {
    let (proceed_tx, proceed_rx) = mpsc::channel::<()>(1);
    let gate = Arc::new(tokio::sync::Mutex::new(Some(proceed_rx)));
    let srv = TestServer::start(move |_req: Request| {
        let gate = Arc::clone(&gate);
        async move {
            let rx = gate.lock().await.take();
            // id: 1 now; after proceed, id: 2 + session_exited in one
            // write, then EOF.
            let stream = futures::stream::unfold((0u8, rx), |(phase, mut rx)| async move {
                match phase {
                    0 => Some((
                        Ok::<_, Infallible>(id_frame(
                            1,
                            r#"{"type":"session_title","session_id":"","title":"first"}"#,
                        )),
                        (1, rx),
                    )),
                    1 => {
                        let proceed = match rx.as_mut() {
                            Some(rx) => rx.recv().await.is_some(),
                            None => false,
                        };
                        if !proceed {
                            return None;
                        }
                        let mut tail = id_frame(
                            2,
                            r#"{"type":"session_title","session_id":"","title":"last"}"#,
                        );
                        tail.extend_from_slice(&id_frame(3, r#"{"type":"session_exited"}"#));
                        Some((Ok::<_, Infallible>(tail), (2, rx)))
                    }
                    _ => None,
                }
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }
    })
    .await;

    let client = new_test_client(&srv.url, [with_timeout(Duration::from_millis(100))]);
    let ctx = Context::background();
    let mut stream = client.stream_session_events(&ctx, "s").await.unwrap();
    let first = next_event(&mut stream, "first event").await;
    match first {
        Event::SessionTitle { title, .. } => assert_eq!(title, "first"),
        other => panic!("got {other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    proceed_tx.send(()).await.unwrap();
    let got = drain_until_closed(&mut stream, "test 9").await;
    assert_eq!(got.len(), 1);
    match &got[0] {
        Event::SessionTitle { title, .. } => assert_eq!(title, "last"),
        other => panic!("got {other:?}"),
    }
}

/// Go `TestClient_RunAgentIncompleteStreamIsAnError`: a run-agent stream
/// that ends without a root StreamStopped or Error is reported as
/// incomplete, and a truncated run is never resubmitted.
#[tokio::test]
async fn test_run_agent_incomplete_stream_is_an_error() {
    for (case, data) in [
        ("empty", ""),
        (
            "agent_choice",
            r#"{"type":"agent_choice","content":"partial"}"#,
        ),
        (
            "child stream_stopped",
            r#"{"type":"stream_stopped","session_id":"child"}"#,
        ),
        ("truncated", r#"{"type":"stream_stopped",""#),
    ] {
        let runs = Arc::new(AtomicI32::new(0));
        let runs_h = Arc::clone(&runs);
        let data = data.to_string();
        let srv = TestServer::start(move |_req: Request| {
            let runs = Arc::clone(&runs_h);
            let data = data.clone();
            async move {
                runs.fetch_add(1, Ordering::SeqCst);
                let mut frames = Vec::new();
                if !data.is_empty() {
                    frames.push(frame(&data));
                }
                sse_response(frames)
            }
        })
        .await;

        let client = new_test_client(&srv.url, []);
        let ctx = Context::background();
        let mut stream = client
            .run_agent(&ctx, "s", "agent.yaml", &[], "")
            .await
            .unwrap();
        let events = drain_until_closed(&mut stream, case).await;
        assert!(!events.is_empty(), "case {case}");
        assert!(
            matches!(events.last(), Some(Event::Error { .. })),
            "case {case}: last event was not an error: {events:?}"
        );
        assert_eq!(
            runs.load(Ordering::SeqCst),
            1,
            "never resubmit a truncated run (case {case})"
        );
    }
}

/// Go `TestClient_RunAgentToolCallsRetracted`.
#[tokio::test]
async fn test_run_agent_tool_calls_retracted() {
    let srv = TestServer::start(|_req: Request| async {
        sse_response(vec![
            frame(r#"{"type":"tool_calls_retracted","tool_call_ids":["declined-tool"]}"#),
            frame(r#"{"type":"stream_stopped"}"#),
        ])
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let mut stream = client
        .run_agent(&ctx, "s", "agent.yaml", &[], "")
        .await
        .unwrap();
    let events = drain_until_closed(&mut stream, "test 11").await;
    assert_eq!(events.len(), 2);
    match &events[0] {
        Event::ToolCallsRetracted { tool_call_ids, .. } => {
            assert_eq!(tool_call_ids, &["declined-tool".to_string()]);
        }
        other => panic!("got {other:?}"),
    }
    assert!(matches!(events[1], Event::StreamStopped { .. }));
}

/// Go `TestAgentChoiceReasoningResetWireIdentity`: the reasoning-reset
/// event's wire form is exactly {type, agent_name, session_id,
/// message_id} (+ timestamp), and it survives a round trip.
#[tokio::test]
async fn test_agent_choice_reasoning_reset_wire_identity() {
    let want = Event::AgentChoiceReasoningReset {
        ctx: AgentContext::new("root"),
        session_id: "session".to_string(),
        message_id: "message".to_string(),
    };
    let data = serde_json::to_vec(&want).unwrap();
    let mut wire: Map<String, Value> = serde_json::from_slice(&data).unwrap();
    wire.remove("timestamp");
    assert_eq!(
        Value::Object(wire),
        json!({
            "type": "agent_choice_reasoning_reset",
            "agent_name": "root",
            "session_id": "session",
            "message_id": "message",
        })
    );

    let payload = String::from_utf8(data).unwrap();
    let srv = TestServer::start(move |_req: Request| {
        let payload = payload.clone();
        async move {
            sse_response(vec![
                frame(&payload),
                frame(r#"{"type":"stream_stopped"}"#),
            ])
        }
    })
    .await;

    let client = new_test_client(&srv.url, []);
    let ctx = Context::background();
    let mut stream = client
        .run_agent(&ctx, "session", "agent.yaml", &[], "")
        .await
        .unwrap();
    let events = drain_until_closed(&mut stream, "test 12").await;
    assert_eq!(events.len(), 2);
    match &events[0] {
        Event::AgentChoiceReasoningReset {
            ctx,
            session_id,
            message_id,
        } => {
            assert_eq!(message_id, "message");
            assert_eq!(ctx.agent_name, "root");
            assert_eq!(session_id, "session");
        }
        other => panic!("got {other:?}"),
    }
    assert!(matches!(events[1], Event::StreamStopped { .. }));
}
