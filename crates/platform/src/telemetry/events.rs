//! Port of docker-agent `pkg/telemetry/events.go` (events.go:8-50):
//! `Track`/`TrackSynchronous` and the shared `track` impl that feeds the
//! send machinery in `http.rs` (http.go).
//!
//! Go also keeps the `Client.Record*` bookkeeping methods in this file;
//! slice 1 placed them in `types.rs` (where `context.rs` reaches them) and
//! they stay there — the Rust module tree stands in for Go's package, so
//! the split is organizational only.
//!
//! Deviation (docs/port/platform.md): Go dispatches with
//! `go tc.sendEvent(...)` — a goroutine independent of the caller. The
//! port spawns the detached send on a dedicated single-worker
//! [`TELEMETRY_RUNTIME`] instead of the caller's runtime: a caller that
//! shuts its runtime down mid-send must not cancel the event, and a
//! `current_thread` caller must not stall it. One worker suffices — tokio
//! async IO multiplexes many in-flight sends on a thread.

use std::sync::LazyLock;

use ruagent_core::Context;
use serde_json::json;

use crate::telemetry::http::{send_event, SendState};
use crate::telemetry::types::{Client, StructuredEvent};
use crate::telemetry::utils::struct_to_map;

/// Runtime for detached telemetry sends (see module doc).
static TELEMETRY_RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("telemetry runtime builds with the workspace's tokio features")
});

/// Detached sends in flight (test-only). `testing::drain_telemetry_sends`
/// waits for it to reach zero — the port's stand-in for Go's
/// `synctest.Wait()` (which drains the test bubble's goroutines before the
/// test asserts). Without the barrier, a finished test's sends outlive its
/// capture server, and stray requests can poison a later test's server
/// when it rebinds the released port.
#[cfg(test)]
pub(crate) static SENDS_IN_FLIGHT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl Client {
    /// Go `Client.Track` (events.go:14): "the only method for telemetry
    /// tracking, all event-specific methods are wrappers around this one" —
    /// the async wrapper around the shared `track` impl.
    ///
    /// `ctx` mirrors Go's signature; the detached spawn drops the
    /// caller's cancellation anyway (Go: `context.WithoutCancel`), and the
    /// send's only bound is the 10s deadline inside `perform_http_request`
    /// (reqwest requests carry no context).
    pub fn track(&self, ctx: &Context, event: &dyn StructuredEvent) {
        self.track_impl(ctx, event, true);
    }

    /// Go `Client.TrackSynchronous` (events.go:8): synchronous send — the
    /// error path uses it so the event reaches the backend before the
    /// process exits (`global.rs`'s `track_command_error`).
    pub fn track_synchronous(&self, ctx: &Context, event: &dyn StructuredEvent) {
        self.track_impl(ctx, event, false);
    }

    /// Go `track` (events.go:18, `async bool`): structToMap → createEvent
    /// → (debug) printEvent → sendEvent (detached when async).
    fn track_impl(&self, _ctx: &Context, event: &dyn StructuredEvent, is_async: bool) {
        let event_type = event.get_event_type();
        let structured_props = event.to_structured_properties();

        // Convert structured properties to a map using JSON marshaling —
        // this automatically handles all fields and respects json tags
        // (including omitempty).
        let properties = match struct_to_map(&structured_props) {
            Ok(map) => map,
            Err(err) => {
                self.logger.error(
                    "Failed to convert structured properties to map",
                    vec![
                        json!(err.to_string()),
                        json!("event_type"),
                        json!(event_type),
                    ],
                );
                return;
            }
        };

        // Debug logging to track event flow
        if self.debug_mode {
            self.logger.debug(
                "Processing telemetry event synchronously",
                vec![json!("event_type"), json!(event_type)],
            );
        }

        let event = self.create_event(&event_type.0, properties);

        if self.debug_mode {
            self.print_event(&event);
        }

        if !self.enabled {
            return;
        }

        let state = self.send_state();
        if is_async {
            #[cfg(test)]
            SENDS_IN_FLIGHT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            TELEMETRY_RUNTIME.handle().spawn(async move {
                send_event(state, event).await;
                #[cfg(test)]
                SENDS_IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        } else {
            block_on_send(state, event);
        }
    }
}

/// Go `tc.sendEvent(ctx, &event)` (events.go:48) — the synchronous branch:
/// the caller blocks until the send completes. Deviation: `block_on`
/// panics inside a runtime worker, so when the caller is already on a
/// runtime the send hops to a dedicated thread and is joined; off a
/// runtime, it blocks on [`TELEMETRY_RUNTIME`] directly.
fn block_on_send(state: SendState, event: crate::telemetry::types::EventPayload) {
    let future = send_event(state, event);
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(|| TELEMETRY_RUNTIME.block_on(future))
            .join()
            .expect("telemetry send thread completed without panicking");
    } else {
        TELEMETRY_RUNTIME.block_on(future);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use ruagent_core::Context;

    use crate::telemetry::client::{TelemetryLogger, TracingSink};
    use crate::telemetry::testing::{drain_telemetry_sends, enabled_client, spawn_capture_server};
    use crate::telemetry::types::{
        Client, CommandEvent, SessionEndEvent, SessionStartEvent, TokenEvent, ToolEvent,
    };

    /// Go `TestSessionTracking` (telemetry_test.go:119) — the HTTP-capture
    /// half; the bookkeeping half already lives in types.rs as
    /// `session_tracking_bookkeeping`. Mirrors the Go sequence: start →
    /// tool call + token usage → end (twice; multiple ends are safe).
    ///
    /// Deviations: Go's `MockHTTPClient` intercepts at the transport, so
    /// the endpoint stays a fake URL; the port points the endpoint at a
    /// wiremock capture server (reqwest dials real sockets — localhost
    /// only). Go's `require.Eventually` (1s, 5ms) maps to the
    /// `drain_telemetry_sends` barrier: Go's mock captures inside the
    /// test's goroutine bubble, the port's detached sends must be drained
    /// before the capture is read.
    #[tokio::test]
    async fn session_tracking_http() {
        let _lock = crate::test_lock::lock().await;
        let server = spawn_capture_server().await;
        let mut client = enabled_client("test-version").await;

        client.endpoint = server.uri();
        client.api_key = "test-session-key".to_string();
        client.header = "test-header".to_string();

        let ctx = Context::background();

        let session_id = client.record_session_start(&ctx, "test-agent", "test-session-id");
        assert!(!session_id.is_empty());

        // Record some activity
        client.record_tool_call(
            &ctx,
            "test-tool",
            "session-id",
            "agent-name",
            Duration::from_millis(1),
            None,
        );
        client.record_token_usage(&ctx, "test-model", 100, 50, 0.5);

        // End session
        client.record_session_end(&ctx);

        // Multiple ends should be safe
        client.record_session_end(&ctx);

        // Go: `require.Eventually(... GetRequestCount() > 0)`. The drain
        // barrier makes the capture final, so one read is the whole set.
        drain_telemetry_sends("session tracking sends").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(
            !requests.is_empty(),
            "Expected HTTP requests to be made for session tracking events"
        );

        for (i, req) in requests.iter().enumerate() {
            assert_eq!(
                "POST",
                req.method.as_str(),
                "request {i}: expected POST method"
            );
            assert_eq!(
                Some("test-session-key"),
                req.headers.get("test-header").and_then(|v| v.to_str().ok()),
                "request {i}: expected test-header to carry test-session-key"
            );
        }
    }

    /// Go `TestAllEventTypes` (telemetry_test.go:208): every event kind
    /// against the capture server. Go's `t.Run` subtests are organizational
    /// only — the port inlines the same sequences.
    ///
    /// Deviation: Go asserts the full request URL (its fake endpoint); the
    /// port asserts the recorded path — wiremock records HTTP/1 origin-form
    /// requests without the dial authority (`http://localhost<path>`), so
    /// full-URL equality cannot hold. Headers/body assertions are 1:1.
    #[tokio::test]
    async fn test_all_event_types() {
        let _lock = crate::test_lock::lock().await;
        let server = spawn_capture_server().await;
        let mut client = enabled_client("test-version").await;

        let endpoint = format!("{}/api", server.uri().trim_end_matches('/'));
        client.endpoint = endpoint.clone();
        client.api_key = "test-all-events-key".to_string();
        client.header = "test-header".to_string();

        let ctx = Context::background();
        let session_id = "test-session-123";
        let agent_name = "test-agent";

        // Start session to enable session-based events
        client.record_session_start(&ctx, agent_name, session_id);

        // CommandEvents
        let commands: [(&str, &[&str]); 14] = [
            ("run", &["config.yaml"]),
            ("api", &[]),
            ("mcp", &[]),
            ("tui", &["config.yaml"]),
            ("pull", &["user/agent:latest"]),
            ("push", &["user/agent:latest"]),
            ("catalog", &[]),
            ("new", &["my-agent"]),
            ("version", &[]),
            ("feedback", &[]),
            ("eval", &["expression"]),
            ("readme", &[]),
            ("gateway", &[]),
            ("debug", &[]),
        ];
        for (action, args) in commands {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            client.track(
                &ctx,
                &CommandEvent {
                    action: action.to_string(),
                    args: args.clone(),
                    success: true,
                    error: String::new(),
                },
            );
            client.track(
                &ctx,
                &CommandEvent {
                    action: action.to_string(),
                    args,
                    success: false,
                    error: "test error".to_string(),
                },
            );
        }

        // SessionEvents
        client.track(
            &ctx,
            &SessionStartEvent {
                action: "start".to_string(),
                session_id: session_id.to_string(),
                agent_name: agent_name.to_string(),
            },
        );
        client.track(
            &ctx,
            &SessionEndEvent {
                action: "end".to_string(),
                session_id: session_id.to_string(),
                agent_name: agent_name.to_string(),
                duration: 1000, // 1 second
                tool_calls: 5,
                input_tokens: 100,
                output_tokens: 200,
                total_tokens: 300,
                error_count: 0, // Go leaves this zero (types.rs quirk note)
                cost: 0.0,
                is_success: true,
                error: Vec::new(),
            },
        );
        client.track(
            &ctx,
            &SessionEndEvent {
                action: "end".to_string(),
                session_id: format!("{session_id}-error"),
                agent_name: agent_name.to_string(),
                duration: 500,
                tool_calls: 3,
                input_tokens: 50,
                output_tokens: 25,
                total_tokens: 75,
                error_count: 0,
                cost: 0.0,
                is_success: false,
                error: vec!["session failed".to_string()],
            },
        );

        // ToolEvents
        let tools: [(&str, bool, i64, &str); 8] = [
            ("think", true, 100, ""),
            ("todo", true, 50, ""),
            ("memory", true, 200, ""),
            ("transfer_task", true, 150, ""),
            ("filesystem", true, 75, ""),
            ("shell", true, 300, ""),
            ("mcp_tool", false, 500, "tool execution failed"),
            ("custom_tool", true, 125, ""),
        ];
        for (name, success, duration, error) in tools {
            client.track(
                &ctx,
                &ToolEvent {
                    action: "call".to_string(),
                    tool_name: name.to_string(),
                    session_id: session_id.to_string(),
                    agent_name: agent_name.to_string(),
                    duration,
                    success,
                    error: error.to_string(),
                },
            );

            // Also test RecordToolCall method
            let err = if error.is_empty() {
                None
            } else {
                Some(anyhow::anyhow!("test error"))
            };
            client.record_tool_call(
                &ctx,
                name,
                session_id,
                agent_name,
                Duration::from_millis(duration as u64),
                err.as_ref(),
            );
        }

        // TokenEvents
        let models: [(&str, i64, i64); 4] = [
            ("gpt-4", 150, 75),
            ("claude-3-sonnet", 200, 100),
            ("gemini-pro", 100, 50),
            ("local-model", 80, 40),
        ];
        for (name, input_tokens, output_tokens) in models {
            client.track(
                &ctx,
                &TokenEvent {
                    action: "usage".to_string(),
                    model_name: name.to_string(),
                    session_id: session_id.to_string(),
                    agent_name: agent_name.to_string(),
                    input_tokens,
                    output_tokens,
                    total_tokens: input_tokens + output_tokens,
                    cost: 0.0,
                },
            );

            // Also test RecordTokenUsage method
            client.record_token_usage(&ctx, name, input_tokens, output_tokens, 0.0);
        }

        client.track(
            &ctx,
            &TokenEvent {
                action: "usage".to_string(),
                model_name: "failing-model".to_string(),
                session_id: session_id.to_string(),
                agent_name: agent_name.to_string(),
                input_tokens: 50,
                output_tokens: 0,
                total_tokens: 50,
                cost: 0.0,
            },
        );

        // End session
        client.record_session_end(&ctx);

        drain_telemetry_sends("telemetry sends").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(
            !requests.is_empty(),
            "Expected HTTP requests to be made for telemetry events"
        );

        for (i, req) in requests.iter().enumerate() {
            assert_eq!(
                "POST",
                req.method.as_str(),
                "request {i}: expected POST method"
            );
            assert_eq!(
                "/api",
                req.url.path(),
                "request {i}: expected the client endpoint path"
            );
            assert_eq!(
                Some("application/json"),
                req.headers
                    .get("content-type")
                    .and_then(|v| v.to_str().ok()),
                "request {i}: expected Content-Type application/json"
            );
            assert_eq!(
                Some("cagent/test-version"),
                req.headers.get("user-agent").and_then(|v| v.to_str().ok()),
                "request {i}: expected User-Agent cagent/test-version"
            );
            assert_eq!(
                Some("test-all-events-key"),
                req.headers.get("test-header").and_then(|v| v.to_str().ok()),
                "request {i}: expected test-header to carry test-all-events-key"
            );

            let body: serde_json::Value = serde_json::from_slice(&req.body)
                .unwrap_or_else(|e| panic!("request {i}: failed to unmarshal request body: {e}"));
            let records = body["records"]
                .as_array()
                .unwrap_or_else(|| panic!("request {i}: expected 'records' array in request body"));
            assert_eq!(1, records.len(), "request {i}: expected 1 record");

            let record = &records[0];
            assert!(
                record["event"].as_str().is_some_and(|s| !s.is_empty()),
                "request {i}: expected non-empty event type"
            );
            assert!(
                record["properties"].is_object(),
                "request {i}: expected properties object in event"
            );
        }
    }

    /// Go `TestTrackSkipsHTTP` (telemetry_test.go:526): a client missing
    /// the endpoint, the API key, or enabled must not send.
    ///
    /// Deviations:
    /// - Go's `synctest.Wait()` deterministically drains the bubble's
    ///   goroutines before asserting zero requests; the port's detached
    ///   sends run on `TELEMETRY_RUNTIME` outside any bubble, so the
    ///   `drain_telemetry_sends` barrier (wait for every in-flight send
    ///   to complete) plays that role. The disabled case needs no wait:
    ///   the `!enabled` gate returns before dispatch, so no task exists.
    /// - Go's fake endpoint URL stays fake in spirit, but the port points
    ///   the endpoint-set case at a wiremock server so a hypothetical leak
    ///   lands on localhost, never the real network.
    #[tokio::test]
    async fn test_track_skips_http() {
        let _lock = crate::test_lock::lock().await;
        let server = spawn_capture_server().await;
        let endpoint = server.uri();

        struct Case {
            name: &'static str,
            endpoint: String,
            api_key: String,
            enabled: bool,
        }
        let cases = [
            Case {
                name: "no endpoint",
                endpoint: String::new(),
                api_key: "test-key".to_string(),
                enabled: true,
            },
            Case {
                name: "no API key",
                endpoint: endpoint.clone(),
                api_key: String::new(),
                enabled: true,
            },
            Case {
                name: "disabled",
                endpoint: endpoint.clone(),
                api_key: "test-key".to_string(),
                enabled: false,
            },
        ];

        for case in cases {
            // Go's struct literal: zero-value logger fields except the ones
            // the case sets; `Client::default()` mirrors Go's zero `Client`.
            // Go's `slog.DiscardHandler` maps to the port's `TracingSink`
            // (the test asserts on the wire, not on logs).
            let client = Client {
                logger: TelemetryLogger::new(Arc::new(TracingSink)),
                http_client: Some(reqwest::Client::new()), // Go: mockHTTP.Client
                endpoint: case.endpoint,
                api_key: case.api_key,
                enabled: case.enabled,
                ..Client::default()
            };

            client.track(
                &Context::background(),
                &CommandEvent {
                    action: "version".to_string(),
                    args: Vec::new(),
                    success: true,
                    error: String::new(),
                },
            );

            // Go: `synctest.Wait()` — every dispatched send has completed
            // (a no-op for the disabled case, which never dispatches).
            drain_telemetry_sends(&format!("{}: skip case", case.name)).await;

            let requests = server.received_requests().await.unwrap_or_default();
            assert!(
                requests.is_empty(),
                "{}: expected zero HTTP requests (saw {})",
                case.name,
                requests.len()
            );
        }
    }
}
