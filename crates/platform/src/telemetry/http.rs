//! Port of docker-agent `pkg/telemetry/http.go`: event construction
//! (`createEvent`/`printEvent`, http.go:17-60) and the send side
//! (`sendEvent`/`performHTTPRequest`, http.go:63-180).
//!
//! Deviations (docs/port/platform.md):
//! - Go's `sendEvent`/`performHTTPRequest` are `Client` methods reading
//!   `tc` fields under `tc.mu`; a Rust `&self` cannot cross the detached
//!   spawn boundary, so `track_impl` snapshots the fields they read into a
//!   [`SendState`] and the free functions below consume it. Go reads
//!   `endpoint`/`apiKey`/`enabled` at send time; the port captures them at
//!   dispatch time (no test mutates them in between).
//! - Go's `sendEvent` holds `tc.mu` across the whole HTTP send (serializing
//!   sends against `Record*` bookkeeping); the port holds no lock across
//!   the send — the split locks in `types.rs` protect disjoint state and
//!   the snapshotted fields are immutable for the send's lifetime.
//! - Go threads `ctx` through for request cancellation + `logger.Enabled`;
//!   the detached spawn already drops caller cancellation (Go:
//!   `context.WithoutCancel`) and reqwest requests carry no context, so the
//!   send's only bound is the 10s deadline applied via
//!   `tokio::time::timeout`.

use std::time::Duration;

use anyhow::{anyhow, Context as _};
use serde_json::{json, Map, Value};
use tracing::Level;

use crate::telemetry::client::TelemetryLogger;
use crate::telemetry::types::{Client, EventPayload, EventType};
use crate::telemetry::utils::get_system_info;

/// Snapshot of the `Client` fields Go's `sendEvent`/`performHTTPRequest`
/// read (http.go:63-180): endpoint, credentials, version, logger, and the
/// HTTP client. Built by [`Client::send_state`] at dispatch time; the
/// clones are cheap (`TelemetryLogger` is Arc-backed, `reqwest::Client`
/// clones an Arc'd pool).
pub(crate) struct SendState {
    logger: TelemetryLogger,
    endpoint: String,
    api_key: String,
    header: String,
    version: String,
    enabled: bool,
    http_client: Option<reqwest::Client>,
}

impl Client {
    /// Dispatch-time snapshot for the detached send (see module doc). Go's
    /// `sendEvent` reads these fields itself — plus `getVersion` before its
    /// lock (http.go:65); the port captures them once, here.
    pub(crate) fn send_state(&self) -> SendState {
        SendState {
            logger: self.logger.clone(),
            endpoint: self.endpoint.clone(),
            api_key: self.api_key.clone(),
            header: self.header.clone(),
            version: self.get_version(),
            enabled: self.enabled,
            http_client: self.http_client.clone(),
        }
    }

    /// Go `createEvent` (http.go:17): builds an `EventPayload` from the
    /// event name and properties, layering user properties, then
    /// `TELEMETRY_TAGS` env tags, then system metadata — the order matters:
    /// tags CAN overwrite user properties (the environment operator, e.g.
    /// CI, has priority), system metadata CANNOT be overwritten by tags.
    pub(crate) fn create_event(
        &self,
        event_name: &str,
        properties: Map<String, Value>,
    ) -> EventPayload {
        let (os_info, _os_version, os_language) = get_system_info();

        // Start from the user-provided properties and layer on top.
        let mut all_properties = properties;

        // Allow callers to attach custom metadata to telemetry events
        let tags = std::env::var("TELEMETRY_TAGS").unwrap_or_default();
        if !tags.is_empty() {
            for pair in tags.split(',') {
                // Go: strings.Cut splits on the FIRST "=", so "k=v=ue"
                // keeps "v=ue"; pairs without "=" or with an empty key are
                // silently skipped.
                if let Some((key, value)) = pair.split_once('=') {
                    let key = key.trim();
                    if !key.is_empty() {
                        all_properties
                            .insert(key.to_string(), Value::String(value.trim().to_string()));
                    }
                }
            }
        }

        // Add system metadata AFTER tags so they cannot be overwritten
        all_properties.insert("user_uuid".to_string(), json!(self.user_uuid));
        all_properties.insert("desktop_uuid".to_string(), json!(self.desktop_uuid));
        all_properties.insert("version".to_string(), json!(self.get_version()));
        all_properties.insert("os".to_string(), json!(os_info));
        all_properties.insert("os_language".to_string(), json!(os_language));

        EventPayload {
            event: EventType(event_name.to_string()),
            event_timestamp: chrono::Utc::now().timestamp_millis(),
            source: "cagent".to_string(),
            properties: all_properties,
        }
    }

    /// Go `printEvent` (http.go:53): prints the event in debug mode.
    pub(crate) fn print_event(&self, event: &EventPayload) {
        match serde_json::to_string_pretty(event) {
            Ok(output) => self
                .logger
                .info("event", vec![json!("event"), json!(output)]),
            Err(err) => {
                self.logger.error(
                    "Failed to marshal telemetry event",
                    vec![json!(err.to_string())],
                );
            }
        }
    }
}

/// Go `sendEvent` (http.go:63): sends a single event to the Docker events
/// API and handles logging. Takes the dispatch-time snapshot in place of
/// `tc` (see module doc).
pub(crate) async fn send_event(state: SendState, event: EventPayload) {
    // Send to Docker events API if conditions are met
    if !state.api_key.is_empty() && !state.endpoint.is_empty() && state.enabled {
        state.logger.debug(
            "Sending telemetry event via HTTP",
            vec![
                json!("event_type"),
                json!(event.event),
                json!("endpoint"),
                json!(state.endpoint),
            ],
        );

        // Perform HTTP request inline
        if let Err(err) = perform_http_request(&state, &event, &state.version).await {
            state.logger.debug(
                "Failed to send telemetry event to Docker API",
                vec![
                    json!("error"),
                    json!(err.to_string()),
                    json!("event_type"),
                    json!(event.event),
                ],
            );
        } else {
            state.logger.debug(
                "Successfully sent telemetry event via HTTP",
                vec![json!("event_type"), json!(event.event)],
            );
        }
    } else {
        state.logger.debug(
            "Skipping HTTP telemetry event - missing endpoint or API key or disabled",
            vec![
                json!("event_type"),
                json!(event.event),
                json!("has_endpoint"),
                json!(!state.endpoint.is_empty()),
                json!("has_api_key"),
                json!(!state.api_key.is_empty()),
                json!("enabled"),
                json!(state.enabled),
            ],
        );
    }

    // Log the event
    let mut log_args = vec![
        json!("event"),
        json!(event.event),
        json!("event_timestamp"),
        json!(event.event_timestamp),
        json!("source"),
        json!(event.source),
    ];

    // Add key properties to log
    if let Some(user_uuid) = event.properties.get("user_uuid").and_then(Value::as_str) {
        log_args.push(json!("user_uuid"));
        log_args.push(json!(user_uuid));
    }
    if let Some(session_id) = event.properties.get("session_id").and_then(Value::as_str) {
        log_args.push(json!("session_id"));
        log_args.push(json!(session_id));
    }

    state.logger.debug("Event recorded", log_args);

    // Enhanced debug logging with full event structure
    if state.logger.enabled(Level::DEBUG) {
        if let Ok(json_data) = serde_json::to_string(&event) {
            state.logger.debug(
                "Full telemetry event JSON",
                vec![json!("json"), json!(json_data)],
            );
        }
    }
}

/// Go `performHTTPRequest` (http.go:114): the actual HTTP request to the
/// telemetry API.
async fn perform_http_request(
    state: &SendState,
    event: &EventPayload,
    version: &str,
) -> anyhow::Result<()> {
    // Wrap event in records array to match MarlinRequest format
    let event_value = serde_json::to_value(event).context("failed to marshal request to JSON")?;
    let request_body = json!({ "records": [event_value] });

    // Serialize request to JSON
    let json_data =
        serde_json::to_vec(&request_body).context("failed to marshal request to JSON")?;
    let payload_size = json_data.len();
    let payload_log = String::from_utf8_lossy(&json_data).into_owned();

    // Go's httpClient is an interface — nil panics on Do; the port's None
    // is unreachable (the enabled gate plus new_client always set Some),
    // and expect! mirrors the panic.
    let client = state
        .http_client
        .as_ref()
        .expect("enabled clients always carry an HTTP client");

    let mut builder = client
        .post(&state.endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::USER_AGENT, format!("cagent/{version}"));

    // Set headers: the custom API-key header when both pieces are present
    let mut header_value = String::new();
    if !state.api_key.is_empty() && !state.header.is_empty() {
        let name = reqwest::header::HeaderName::from_bytes(state.header.as_bytes())
            .map_err(|err| anyhow!("failed to create HTTP request: {err}"))?;
        let value = reqwest::header::HeaderValue::from_str(&state.api_key)
            .map_err(|err| anyhow!("failed to create HTTP request: {err}"))?;
        header_value = state.api_key.clone();
        builder = builder.header(name, value);
    }

    let request = builder
        .body(json_data)
        .build()
        .map_err(|err| anyhow!("failed to create HTTP request: {err}"))?;

    // Debug: log request details
    state.logger.debug(
        "HTTP request details",
        vec![
            json!("method"),
            json!("POST"),
            json!("url"),
            json!(state.endpoint),
            json!("content_type"),
            json!("application/json"),
            json!("user_agent"),
            json!(format!("cagent/{version}")),
            json!("has_header"),
            json!(!header_value.is_empty()),
            json!("header_length"),
            json!(header_value.len()),
            json!("payload_size"),
            json!(payload_size),
            json!("payload"),
            json!(payload_log),
        ],
    );

    // Send with the 10s deadline (Go: context.WithTimeout on a
    // WithoutCancel ctx — the deadline is the only bound).
    let response =
        match tokio::time::timeout(Duration::from_secs(10), client.execute(request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(err)) => return Err(anyhow!("HTTP request failed: {err}")),
            Err(_elapsed) => return Err(anyhow!("HTTP request failed: deadline exceeded")),
        };

    // Check response status
    let status = response.status();
    if status.as_u16() < 200 || status.as_u16() >= 300 {
        // Read the headers before the body consumes the response.
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let content_length = response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();

        // Read up to 1KB of the error response (Go: one 1024-byte Read,
        // which may return less; the port truncates after collecting).
        let body = response.bytes().await.unwrap_or_default();
        let truncated: Vec<u8> = body.into_iter().take(1024).collect();
        let body_log = String::from_utf8_lossy(&truncated).into_owned();

        // Enhanced error logging with response details
        state.logger.debug(
            "HTTP error response details",
            vec![
                json!("status_code"),
                json!(status.as_u16()),
                json!("status_text"),
                json!(status.canonical_reason().unwrap_or_default()),
                json!("content_type"),
                json!(content_type),
                json!("content_length"),
                json!(content_length),
                json!("response_body"),
                json!(body_log),
            ],
        );

        return Err(anyhow!(
            "HTTP request failed with status {}: {body_log}",
            status.as_u16()
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use ruagent_core::Context;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::telemetry::testing::{
        drain_telemetry_sends, enabled_client, spawn_capture_server, EnvGuard,
    };
    use crate::telemetry::types::CommandEvent;

    use super::*;

    /// Builds the `map[string]any` Go tests pass to `createEvent`.
    fn props(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), json!(*value)))
            .collect()
    }

    /// Go `TestHTTPRequestVerification` (telemetry_test.go:458): the HTTP
    /// request is formed correctly when telemetry is enabled — method, URL,
    /// headers, and the `{"records":[…]}` body.
    ///
    /// Deviations: Go resets the mock and reassigns `client.httpClient`
    /// per subtest for a clean capture; the port spins a fresh wiremock
    /// server (its recording is per-server) and the concrete reqwest
    /// client needs no reassignment. Go's fake-URL assertion becomes a
    /// path assertion — wiremock records HTTP/1 origin-form requests
    /// without the dial authority (see events.rs test doc).
    #[tokio::test]
    async fn test_http_request_verification() {
        let _lock = crate::test_lock::lock().await;
        let server = spawn_capture_server().await;
        let mut client = enabled_client("test-version").await;

        let endpoint = format!("{}/events", server.uri().trim_end_matches('/'));
        client.endpoint = endpoint.clone();
        client.api_key = "test-api-key".to_string();
        client.header = "test-header".to_string();

        let ctx = Context::background();

        // CommandEventHTTPRequest subtest
        let event = CommandEvent {
            action: "run".to_string(),
            args: vec!["config.yaml".to_string()],
            success: true,
            error: String::new(),
        };

        assert!(!client.endpoint.is_empty(), "client endpoint should be set");
        assert!(!client.api_key.is_empty(), "client API key should be set");
        assert!(client.enabled, "client should be enabled for this test");

        client.track(&ctx, &event);

        // Go: `require.Eventually(... GetRequestCount() > 0)` — the drain
        // barrier makes the capture final; one event was dispatched.
        drain_telemetry_sends("event verification sends").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(!requests.is_empty(), "Expected HTTP request to be made");
        let req = &requests[0];

        assert_eq!("POST", req.method.as_str(), "expected POST request");
        assert_eq!(
            "/events",
            req.url.path(),
            "expected the client endpoint path"
        );
        assert_eq!(
            Some("application/json"),
            req.headers
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            "expected Content-Type application/json"
        );
        assert_eq!(
            Some("cagent/test-version"),
            req.headers.get("user-agent").and_then(|v| v.to_str().ok()),
            "expected User-Agent cagent/test-version"
        );
        assert_eq!(
            Some("test-api-key"),
            req.headers.get("test-header").and_then(|v| v.to_str().ok()),
            "expected test-header to carry test-api-key"
        );

        let body: Value =
            serde_json::from_slice(&req.body).expect("failed to unmarshal request body");
        let records = body["records"]
            .as_array()
            .expect("expected 'records' array in request body");
        assert_eq!(1, records.len(), "expected 1 record");

        let record = &records[0];
        assert_eq!(
            Some("command"),
            record["event"].as_str(),
            "expected event type 'command'"
        );
        let properties = &record["properties"];
        assert!(
            properties.is_object(),
            "expected properties object in event"
        );
        assert_eq!(
            Some("run"),
            properties["action"].as_str(),
            "expected action 'run'"
        );
        assert_eq!(
            Some(true),
            properties["is_success"].as_bool(),
            "expected is_success true"
        );
    }

    /// Go `TestCreateEventTelemetryTags` (telemetry_test.go:561): the
    /// `TELEMETRY_TAGS` env var support in `createEvent` — parsing
    /// (trim, first-`=` split, malformed skip) and the precedence rules
    /// (tags overwrite user properties; system metadata beats tags).
    ///
    /// Deviations: Go's per-subtest `t.Setenv` maps to sequential
    /// [`EnvGuard`] blocks under the crate test lock (env is
    /// process-global; the lock also serializes the config-dir override
    /// `enabled_client` performs). Go's anonymous-struct assertions on
    /// `event.Properties` compare the same JSON values.
    #[tokio::test]
    async fn test_create_event_telemetry_tags() {
        let _lock = crate::test_lock::lock().await;
        let mut client = enabled_client("test-version").await;
        client.user_uuid = "test-uuid".to_string();

        {
            // NoTagsSet
            let _tags = EnvGuard::set("TELEMETRY_TAGS", "");
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(Some(&json!("run")), event.properties.get("action"));
            assert_eq!(
                Some(&json!("test-version")),
                event.properties.get("version")
            );
            assert_eq!(Some(&json!("test-uuid")), event.properties.get("user_uuid"));
            // Ensure no unexpected tag keys leaked in
            assert!(
                event.properties.get("source_system").is_none(),
                "expected no source_system property when TELEMETRY_TAGS is empty"
            );
        }

        {
            // SingleTag
            let _tags = EnvGuard::set("TELEMETRY_TAGS", "source_system=github-actions");
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(
                Some(&json!("github-actions")),
                event.properties.get("source_system")
            );
            assert_eq!(Some(&json!("run")), event.properties.get("action"));
        }

        {
            // MultipleTags
            let _tags = EnvGuard::set(
                "TELEMETRY_TAGS",
                "source_system=github-actions,repo=docker/cagent,workflow=pr-review",
            );
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(
                Some(&json!("github-actions")),
                event.properties.get("source_system")
            );
            assert_eq!(Some(&json!("docker/cagent")), event.properties.get("repo"));
            assert_eq!(Some(&json!("pr-review")), event.properties.get("workflow"));
        }

        {
            // TagsWithWhitespace
            let _tags = EnvGuard::set(
                "TELEMETRY_TAGS",
                " source_system = github-actions , repo = docker/docker-agent",
            );
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(
                Some(&json!("github-actions")),
                event.properties.get("source_system")
            );
            assert_eq!(
                Some(&json!("docker/docker-agent")),
                event.properties.get("repo")
            );
        }

        {
            // MalformedTagsIgnored: tags without "=" are silently ignored
            let _tags = EnvGuard::set(
                "TELEMETRY_TAGS",
                "valid_key=valid_value,malformed_no_equals,=empty_key,another=good",
            );
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(
                Some(&json!("valid_value")),
                event.properties.get("valid_key")
            );
            assert_eq!(Some(&json!("good")), event.properties.get("another"));
            assert!(event.properties.get("malformed_no_equals").is_none());
            assert!(event.properties.get("").is_none());
        }

        {
            // SystemMetadataCannotBeOverwritten: the critical security
            // case — TELEMETRY_TAGS must NOT overwrite system metadata.
            let _tags = EnvGuard::set(
                "TELEMETRY_TAGS",
                "user_uuid=attacker,version=fake,os=spoofed,os_language=xx",
            );
            let event = client.create_event("test_event", props(&[("action", "run")]));

            assert_eq!(
                Some(&json!("test-uuid")),
                event.properties.get("user_uuid"),
                "user_uuid must not be overwritable via TELEMETRY_TAGS"
            );
            assert_eq!(
                Some(&json!("test-version")),
                event.properties.get("version"),
                "version must not be overwritable via TELEMETRY_TAGS"
            );
            assert_ne!(
                Some("spoofed"),
                event.properties.get("os").and_then(Value::as_str),
                "os must not be overwritable via TELEMETRY_TAGS"
            );
            assert_ne!(
                Some("xx"),
                event.properties.get("os_language").and_then(Value::as_str),
                "os_language must not be overwritable via TELEMETRY_TAGS"
            );
        }

        {
            // TagsDoNotOverwriteUserProperties: tags are applied after
            // user properties, so tags CAN overwrite them — by design, the
            // environment operator (e.g. CI) has priority.
            let _tags = EnvGuard::set("TELEMETRY_TAGS", "action=overridden");
            let event = client.create_event("test_event", props(&[("action", "original")]));

            assert_eq!(
                Some(&json!("overridden")),
                event.properties.get("action"),
                "TELEMETRY_TAGS should override user-provided properties (environment operator has priority)"
            );
        }

        {
            // EmptyValueTag
            let _tags = EnvGuard::set("TELEMETRY_TAGS", "empty_val=");
            let event = client.create_event("test_event", props(&[]));

            assert_eq!(Some(&json!("")), event.properties.get("empty_val"));
        }

        {
            // TagWithEqualsInValue: strings.Cut splits on the first "=",
            // so "key=val=ue" → key: "val=ue".
            let _tags = EnvGuard::set("TELEMETRY_TAGS", "equation=a=b");
            let event = client.create_event("test_event", props(&[]));

            assert_eq!(
                Some(&json!("a=b")),
                event.properties.get("equation"),
                "values containing = should be preserved"
            );
        }
    }

    /// Go `TestTelemetryTagsIncludedInRequest` (telemetry_test.go:664):
    /// the tags reach the wire inside the request body.
    ///
    /// Deviations: Go's `synctest.Test` + `require.Len(bodies, 1)`
    /// deterministically drains the bubble; the port tracks once and
    /// drains (`drain_telemetry_sends`) — one track dispatches exactly
    /// one send, so once drained the count is final. Go unmarshals into a
    /// typed `EventPayload`; the port asserts the same JSON values out of
    /// a generic `Value` (the port's `EventPayload` is Serialize-only — no
    /// Deserialize surface added for the test).
    #[tokio::test]
    async fn test_telemetry_tags_included_in_request() {
        let _lock = crate::test_lock::lock().await;
        let _tags = EnvGuard::set("TELEMETRY_TAGS", "ci=github-actions,workflow=PR Review");
        let server = spawn_capture_server().await;
        let mut client = enabled_client("test-version").await;
        // Go sets only the endpoint; apiKey stays the newClient debug-mode
        // staging key (non-empty), so the send proceeds.
        client.endpoint = server.uri();

        client.track(
            &Context::background(),
            &CommandEvent {
                action: "test".to_string(),
                args: Vec::new(),
                success: true,
                error: String::new(),
            },
        );

        drain_telemetry_sends("tagged event send").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert_eq!(1, requests.len(), "expected exactly one request");
        let body: Value =
            serde_json::from_slice(&requests[0].body).expect("failed to unmarshal request body");
        let records = body["records"]
            .as_array()
            .expect("expected 'records' array in request body");
        assert_eq!(1, records.len());
        let properties = &records[0]["properties"];
        assert_eq!(Some(&json!("github-actions")), properties.get("ci"));
        assert_eq!(Some(&json!("PR Review")), properties.get("workflow"));
    }

    /// Go `TestNon2xxHTTPResponseHandling` (telemetry_test.go:689): 5xx and
    /// 4xx responses are handled gracefully — the request still goes out,
    /// the send logs the failure, and the next event still sends.
    ///
    /// Deviation: Go flips the mock's response mid-test (`SetResponse`);
    /// wiremock mocks are static per mount, so the port mounts one 500 and
    /// one 404 path on a single server and points the client at each in
    /// turn. (The dispatch-time snapshot makes the endpoint reassignment
    /// race-free, unlike Go's send-time field reads.)
    #[tokio::test]
    async fn test_non_2xx_http_response_handling() {
        let _lock = crate::test_lock::lock().await;

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/500"))
            .respond_with(ResponseTemplate::new(500).set_body_string("internal error"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/404"))
            .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
            .mount(&server)
            .await;

        let mut client = enabled_client("test-version").await;
        client.api_key = "error-key".to_string();
        client.header = "test-header".to_string();

        // Configure mock to return 500
        client.endpoint = format!("{}/500", server.uri());
        client.track(
            &Context::background(),
            &CommandEvent {
                action: "error-test".to_string(),
                args: Vec::new(),
                success: true,
                error: String::new(),
            },
        );

        drain_telemetry_sends("500-response send").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(
            !requests.is_empty(),
            "Expected HTTP request to be made despite error response"
        );

        // 404 next
        client.endpoint = format!("{}/404", server.uri());
        client.track(
            &Context::background(),
            &CommandEvent {
                action: "not-found-test".to_string(),
                args: Vec::new(),
                success: true,
                error: String::new(),
            },
        );

        drain_telemetry_sends("404-response send").await;
        let requests = server.received_requests().await.unwrap_or_default();
        assert!(
            requests.len() >= 2,
            "expected at least 2 HTTP requests (500 + 404), saw {}",
            requests.len()
        );
    }
}
