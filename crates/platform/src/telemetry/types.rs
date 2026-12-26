//! Port of docker-agent `pkg/telemetry/types.go` (types.go:1-289), plus the
//! `Client.Record*` bookkeeping from events.go that `context.go` depends on.
//!
//! Slice 1 lands the type surface before its consumers: `Track`/`track` and
//! the send machinery (events.go + http.go + client.go) land in slice 2, so
//! the file carries the same `allow(dead_code)` convention hubauth's
//! exchange.rs/token.rs used — the attribute comes off when `track` wires
//! the helpers in. See docs/port/platform.md.

// Slice 1: event/payload structs and the deferred-send Client fields are not
// read yet; the allow comes off when slice 2 (client.go/http.go) lands.
#![allow(dead_code)]

use std::sync::{Mutex, RwLock};

use chrono::{DateTime, Utc};
use ruagent_core::Context;
use serde::Serialize;
use serde_json::{Map, Value};

// EVENTS BASE

/// Go `StructuredEvent` (types.go:12): a type-safe telemetry event with
/// structured properties.
///
/// Go's `ToStructuredProperties() any` is JSON-marshaled by `track`
/// (structToMap); the port returns the payload as a `Value` directly, so
/// the marshaling step collapses into the conversion. Go's methods live on
/// pointer receivers; Rust uses `&self` (the trait object is `&dyn`).
pub trait StructuredEvent {
    /// Go `GetEventType`.
    fn get_event_type(&self) -> EventType;

    /// Go `ToStructuredProperties`.
    fn to_structured_properties(&self) -> Value;
}

/// Go `EventType` (types.go:20): a string newtype; the event system keeps
/// the type in `EventPayload.event`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct EventType(pub String);

impl EventType {
    // Go declares the four event types as `const` values; a Rust `String`
    // is not const-constructible, so they become cheap fns.

    /// Go `EventTypeCommand`.
    pub fn command() -> Self {
        Self("command".to_string())
    }

    /// Go `EventTypeSession`.
    pub fn session() -> Self {
        Self("session".to_string())
    }

    /// Go `EventTypeToken`.
    pub fn token() -> Self {
        Self("token".to_string())
    }

    /// Go `EventTypeTool`.
    pub fn tool() -> Self {
        Self("tool".to_string())
    }
}

/// Go `EventPayload` (types.go:30): a structured telemetry event wire shape.
#[derive(Debug, Clone, Serialize)]
pub struct EventPayload {
    pub event: EventType,
    pub event_timestamp: i64,
    pub source: String,

    /// Go `json:"properties,omitempty"`: omitted when nil/empty (Rust has
    /// no nil map — `skip_serializing_if` on empty covers both).
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub properties: Map<String, Value>,
}

// COMMAND EVENTS

/// Go `CommandEvent` (types.go:41): command execution events.
#[derive(Debug, Clone, Serialize)]
pub struct CommandEvent {
    pub action: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    pub success: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Go `CommandPayload` (types.go:49): the HTTP payload structure for
/// command events.
#[derive(Debug, Clone, Serialize)]
pub struct CommandPayload {
    pub action: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    pub is_success: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

impl StructuredEvent for CommandEvent {
    fn get_event_type(&self) -> EventType {
        EventType::command()
    }

    fn to_structured_properties(&self) -> Value {
        serde_json::to_value(CommandPayload {
            action: self.action.clone(),
            args: self.args.clone(),
            is_success: self.success,
            error: self.error.clone(),
        })
        .expect("payload structs are plain data; serialization cannot fail")
    }
}

// TOOL EVENTS

/// Go `ToolEvent` (types.go:72): tool call events.
#[derive(Debug, Clone, Serialize)]
pub struct ToolEvent {
    pub action: String,
    pub tool_name: String,
    pub session_id: String,
    pub agent_name: String,
    #[serde(rename = "duration_ms")]
    pub duration: i64,
    pub success: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Go `ToolPayload` (types.go:83): the HTTP payload structure for tool
/// events.
#[derive(Debug, Clone, Serialize)]
pub struct ToolPayload {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub duration_ms: i64,
    pub is_success: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

impl StructuredEvent for ToolEvent {
    fn get_event_type(&self) -> EventType {
        EventType::tool()
    }

    fn to_structured_properties(&self) -> Value {
        serde_json::to_value(ToolPayload {
            action: self.action.clone(),
            session_id: self.session_id.clone(),
            agent_name: self.agent_name.clone(),
            tool_name: self.tool_name.clone(),
            duration_ms: self.duration,
            is_success: self.success,
            error: self.error.clone(),
        })
        .expect("payload structs are plain data; serialization cannot fail")
    }
}

// TOKEN EVENTS

/// Go `TokenEvent` (types.go:112): token usage events.
#[derive(Debug, Clone, Serialize)]
pub struct TokenEvent {
    pub action: String,
    pub model_name: String,
    pub session_id: String,
    pub agent_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

/// Go `TokenPayload` (types.go:124): the HTTP payload structure for token
/// events.
#[derive(Debug, Clone, Serialize)]
pub struct TokenPayload {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
    pub model_name: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
}

impl StructuredEvent for TokenEvent {
    fn get_event_type(&self) -> EventType {
        EventType::token()
    }

    fn to_structured_properties(&self) -> Value {
        serde_json::to_value(TokenPayload {
            action: self.action.clone(),
            session_id: self.session_id.clone(),
            agent_name: self.agent_name.clone(),
            model_name: self.model_name.clone(),
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            total_tokens: self.total_tokens,
            cost: self.cost,
        })
        .expect("payload structs are plain data; serialization cannot fail")
    }
}

// SESSION EVENTS

/// Go `SessionTokenUsage` (types.go:155): tracks token consumption.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionTokenUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost: f64,
}

/// Go `SessionState` (types.go:162): consolidates all session-related
/// tracking. Go's fields are exported; the port keeps them `pub` (Go's
/// zero `time.Time` maps to chrono's `DateTime::<Utc>::MIN_UTC` — never
/// observable: every `Record*` guard rejects an empty id/agent_name before
/// start_time is read).
#[derive(Debug, Clone)]
pub struct SessionState {
    pub id: String,
    pub agent_name: String,
    pub start_time: DateTime<Utc>,
    pub tool_calls: i64,
    pub token_usage: SessionTokenUsage,
    pub error_count: i64,
    pub error: Vec<String>,
    pub session_ended: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            id: String::new(),
            agent_name: String::new(),
            start_time: DateTime::<Utc>::MIN_UTC,
            tool_calls: 0,
            token_usage: SessionTokenUsage::default(),
            error_count: 0,
            error: Vec::new(),
            session_ended: false,
        }
    }
}

/// Go `SessionStartEvent` (types.go:174): represents session events.
#[derive(Debug, Clone, Serialize)]
pub struct SessionStartEvent {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
}

/// Go `SessionStartPayload` (types.go:181): the HTTP payload structure for
/// session events.
#[derive(Debug, Clone, Serialize)]
pub struct SessionStartPayload {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
}

impl StructuredEvent for SessionStartEvent {
    fn get_event_type(&self) -> EventType {
        EventType::session()
    }

    fn to_structured_properties(&self) -> Value {
        // Go hardcodes Action: "start" in the payload regardless of the
        // event's own action field (types.go:193) — preserved.
        serde_json::to_value(SessionStartPayload {
            action: "start".to_string(),
            session_id: self.session_id.clone(),
            agent_name: self.agent_name.clone(),
        })
        .expect("payload structs are plain data; serialization cannot fail")
    }
}

/// Go `SessionEndEvent` (types.go:200): represents session events.
#[derive(Debug, Clone, Serialize)]
pub struct SessionEndEvent {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
    #[serde(rename = "duration_ms")]
    pub duration: i64,
    pub tool_calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub error_count: i64,
    pub cost: f64,
    pub is_success: bool,
    /// Go `json:"error"` has no omitempty: always present on the wire.
    pub error: Vec<String>,
}

/// Go `SessionEndPayload` (types.go:216): the HTTP payload structure for
/// session events. Field order mirrors the Go struct (wire key order).
#[derive(Debug, Clone, Serialize)]
pub struct SessionEndPayload {
    pub action: String,
    pub session_id: String,
    pub agent_name: String,
    pub duration_ms: i64,
    pub tool_calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub cost: f64,
    pub error_count: i64,
    pub is_success: bool,
    pub error: Vec<String>,
}

impl StructuredEvent for SessionEndEvent {
    fn get_event_type(&self) -> EventType {
        EventType::session()
    }

    fn to_structured_properties(&self) -> Value {
        // Go hardcodes Action: "end" in the payload regardless of the
        // event's own action field (types.go:237) — preserved.
        serde_json::to_value(SessionEndPayload {
            action: "end".to_string(),
            session_id: self.session_id.clone(),
            agent_name: self.agent_name.clone(),
            duration_ms: self.duration,
            tool_calls: self.tool_calls,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            total_tokens: self.total_tokens,
            cost: self.cost,
            error_count: self.error_count,
            is_success: self.is_success,
            error: self.error.clone(),
        })
        .expect("payload structs are plain data; serialization cannot fail")
    }
}

// TELEMETRY CLIENT

/// Go `Client` (types.go:260): provides simplified telemetry functionality.
///
/// Slice 1 ports the session-tracking surface (`context.go` depends on the
/// `Record*` methods, which live in events.go). Go's `logger`
/// (`*telemetryLogger`) and `httpClient` fields, and the `newClient`
/// constructor, live in client.go and land in slice 2 — the fields below
/// that only the deferred send path reads are kept so the struct matches
/// types.go 1:1.
///
/// `Default` mirrors Go's `new(Client)` zero value (telemetry_test.go:162).
#[derive(Default)]
pub struct Client {
    // Go: logger *telemetryLogger — slice 2 (client.go).
    user_uuid: String,
    desktop_uuid: String,
    enabled: bool,
    debug_mode: bool, // Print to stdout instead of sending
    // Go: httpClient HTTPClient — slice 2 (client.go).
    endpoint: String, // Docker events API endpoint
    api_key: String,  // Docker events API key for authentication
    header: String,   // Authorization header for remote telemetry
    version: RwLock<String>, // App version for User-Agent and events
    // Go: mu sync.RWMutex guards version + session with one lock; the port
    // splits them because they protect disjoint state and no Go critical
    // section spans both (Record* lock the session, set/getVersion lock the
    // version, Track runs outside both).
    session: Mutex<SessionState>,
}

impl Client {
    /// Go `setVersion` (types.go:278): safely sets the version with proper
    /// locking. Go's method is package-private; `pub(crate)` matches.
    pub(crate) fn set_version(&self, version: &str) {
        let mut guard = self.version.write().unwrap_or_else(|e| e.into_inner());
        *guard = version.to_string();
    }

    /// Go `getVersion` (types.go:285): safely gets the version with proper
    /// locking.
    pub(crate) fn get_version(&self) -> String {
        self.version
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Go `RecordSessionStart` (events.go:53): initializes session tracking
    /// and returns the session ID.
    pub fn record_session_start(&self, ctx: &Context, agent_name: &str, session_id: &str) -> String {
        {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            *session = SessionState {
                id: session_id.to_string(),
                agent_name: agent_name.to_string(),
                start_time: Utc::now(),
                tool_calls: 0,
                token_usage: SessionTokenUsage::default(),
                error_count: 0,
                error: Vec::new(), // Go: []string{} — empty non-nil
                session_ended: false,
            };
        }

        if self.enabled {
            let session_event = SessionStartEvent {
                action: "start".to_string(),
                session_id: session_id.to_string(),
                agent_name: agent_name.to_string(),
            };
            self.track(ctx, &session_event);
        }

        session_id.to_string()
    }

    /// Go `RecordError` (events.go:80): records a general session error.
    /// Go ignores the context (`_ context.Context`).
    pub fn record_error(&self, _ctx: &Context, error_msg: &str) {
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());

        if session.session_ended || session.agent_name.is_empty() || session.id.is_empty() {
            return;
        }

        session.error_count += 1;
        session.error.push(error_msg.to_string());
    }

    /// Go `RecordSessionEnd` (events.go:93): finalizes session tracking.
    ///
    /// Go leaves the event's `Cost`/`ErrorCount` fields unset (zero) even
    /// though the session tracked both (events.go:104-115) — preserved
    /// bug-for-bug so the slice-2 wire shape matches Go.
    pub fn record_session_end(&self, ctx: &Context) {
        let session_event = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());

            if session.session_ended || session.agent_name.is_empty() || session.id.is_empty() {
                return;
            }

            session.session_ended = true;

            SessionEndEvent {
                action: "end".to_string(),
                session_id: session.id.clone(),
                agent_name: session.agent_name.clone(),
                duration: (Utc::now() - session.start_time).num_milliseconds(),
                tool_calls: session.tool_calls,
                input_tokens: session.token_usage.input_tokens,
                output_tokens: session.token_usage.output_tokens,
                total_tokens: session.token_usage.input_tokens + session.token_usage.output_tokens,
                error_count: 0, // Go leaves this zero (see fn doc)
                cost: 0.0,      // Go leaves this zero (see fn doc)
                is_success: session.error_count == 0,
                error: session.error.clone(),
            }
        };

        if self.enabled {
            self.track(ctx, &session_event);
        }
    }

    /// Go `RecordToolCall` (events.go:125): records a tool call event.
    pub fn record_tool_call(
        &self,
        ctx: &Context,
        tool_name: &str,
        session_id: &str,
        agent_name: &str,
        duration: std::time::Duration,
        err: Option<&anyhow::Error>,
    ) {
        {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.tool_calls += 1;
            if err.is_some() {
                session.error_count += 1;
            }
        }

        if self.enabled {
            let error_msg = err.map(|e| e.to_string()).unwrap_or_default();

            let tool_event = ToolEvent {
                action: "call".to_string(),
                tool_name: tool_name.to_string(),
                session_id: session_id.to_string(),
                agent_name: agent_name.to_string(),
                duration: duration.as_millis() as i64,
                success: err.is_none(),
                error: error_msg,
            };
            self.track(ctx, &tool_event);
        }
    }

    /// Go `RecordTokenUsage` (events.go:153): records token usage metrics.
    pub fn record_token_usage(
        &self,
        ctx: &Context,
        model: &str,
        input_tokens: i64,
        output_tokens: i64,
        cost: f64,
    ) {
        let token_event = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.token_usage.input_tokens += input_tokens;
            session.token_usage.output_tokens += output_tokens;
            session.token_usage.cost += cost;

            TokenEvent {
                action: "usage".to_string(),
                model_name: model.to_string(),
                session_id: session.id.clone(),
                agent_name: session.agent_name.clone(),
                input_tokens,
                output_tokens,
                total_tokens: input_tokens + output_tokens,
                cost,
            }
        };

        if self.enabled {
            self.track(ctx, &token_event);
        }
    }

    /// Go `Client.Track` (events.go:14): record → structToMap → createEvent
    /// → (debug) printEvent → sendEvent. The machinery lands in slice 2
    /// (events.go + http.go + client.go); slice 1 keeps the seam so the
    /// `Record*` bodies above mirror events.go 1:1 and the `enabled`
    /// gating stays at the call sites, exactly like Go.
    fn track(&self, _ctx: &Context, _event: &dyn StructuredEvent) {
        // Slice 2: structToMap(event.to_structured_properties()) →
        // createEvent → sendEvent (detached under WithoutCancel for
        // Track; synchronous for TrackSynchronous).
    }

    /// Test-only snapshot of the session state (Go tests read
    /// `client.session` directly; the field is private in the port).
    #[cfg(test)]
    pub(crate) fn session_state(&self) -> SessionState {
        self.session.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestNewClient` (telemetry_test.go:100) exercises the disabled
    /// client: Track + Record* must not panic. Slice 1's `track` is a stub,
    /// so the disabled path is what lands here; the full test ports with
    /// slice 2 (newClient + sendEvent).
    #[test]
    fn disabled_client_record_paths_do_not_panic() {
        let ctx = Context::background();
        let client = Client::default(); // enabled: false, like Go's disabled client

        let command_event = CommandEvent {
            action: "test-command".to_string(),
            args: Vec::new(),
            success: true,
            error: String::new(),
        };
        // Go: client.Track(ctx, commandEvent) — the stub drops it.
        client.track(&ctx, &command_event);
        client.record_tool_call(&ctx, "test-tool", "session-id", "agent-name", std::time::Duration::from_millis(1), None);
        client.record_token_usage(&ctx, "test-model", 100, 50, 0.5);

        // Bookkeeping runs even when disabled (Go: Record* mutate session
        // state before the `enabled` gate).
        let state = client.session_state();
        assert_eq!(1, state.tool_calls);
        assert_eq!(100, state.token_usage.input_tokens);
        assert_eq!(50, state.token_usage.output_tokens);
        assert_eq!(0.5, state.token_usage.cost);
    }

    /// Go `TestSessionTracking` (telemetry_test.go:119) — bookkeeping half
    /// (the HTTP-capture half ports with slice 2). Mirrors the Go sequence:
    /// start → tool call + token usage → end (twice; multiple ends are
    /// safe).
    #[test]
    fn session_tracking_bookkeeping() {
        let ctx = Context::background();
        let client = Client::default();

        let session_id = client.record_session_start(&ctx, "test-agent", "test-session-id");
        assert_eq!("test-session-id", session_id);

        client.record_tool_call(&ctx, "test-tool", "session-id", "agent-name", std::time::Duration::from_millis(1), None);
        client.record_token_usage(&ctx, "test-model", 100, 50, 0.5);

        client.record_session_end(&ctx);
        // Multiple ends should be safe (Go: RecordSessionEnd twice).
        client.record_session_end(&ctx);

        let state = client.session_state();
        assert!(state.session_ended);
        assert_eq!("test-session-id", state.id);
        assert_eq!("test-agent", state.agent_name);
        assert_eq!(1, state.tool_calls);
        assert_eq!(100, state.token_usage.input_tokens);
        assert_eq!(50, state.token_usage.output_tokens);
        assert_eq!(0.5, state.token_usage.cost);

        // Errors recorded after the session ended are dropped (Go guard).
        client.record_error(&ctx, "late boom");
        assert_eq!(0, client.session_state().error_count);
    }

    /// Go `RecordError` (events.go:80) guards: errors before a session
    /// starts, and after it ended, are dropped; errors mid-session count.
    #[test]
    fn record_error_guards() {
        let ctx = Context::background();
        let client = Client::default();

        // No session started (zero state: empty id/agent_name) → dropped.
        client.record_error(&ctx, "boom");
        assert_eq!(0, client.session_state().error_count);
        assert!(client.session_state().error.is_empty());

        client.record_session_start(&ctx, "agent-1", "s-1");
        client.record_error(&ctx, "boom");
        client.record_error(&ctx, "boom2");
        let state = client.session_state();
        assert_eq!(2, state.error_count);
        assert_eq!(vec!["boom".to_string(), "boom2".to_string()], state.error);

        client.record_session_end(&ctx);
        client.record_error(&ctx, "after end");
        assert_eq!(2, client.session_state().error_count);
    }

    /// `record_session_end` computes the event fields Go's Track would
    /// send: is_success mirrors error_count == 0, totals sum, and the Go
    /// quirk (Cost/ErrorCount left zero on the event) is preserved.
    #[test]
    fn session_end_event_fields_follow_go() {
        let ctx = Context::background();
        let client = Client::default();
        client.record_session_start(&ctx, "agent-1", "s-1");
        client.record_error(&ctx, "boom");
        client.record_token_usage(&ctx, "model", 100, 50, 0.5);

        // The disabled client never reaches track; assert the bookkeeping
        // through the session state, then pin the event wire shape.
        client.record_session_end(&ctx);
        let state = client.session_state();
        assert!(state.session_ended);
        assert!(!state.error.is_empty());

        // Wire shape of the end event, mirroring what Go's Track would
        // serialize (is_success false because one error was recorded;
        // cost/error_count zero per the Go events.go:104 quirk). Numeric
        // assertions go through as_i64/as_f64 so they are immune to
        // serde_json's integral-float normalization.
        let event = SessionEndEvent {
            action: "end".to_string(),
            session_id: "s-1".to_string(),
            agent_name: "agent-1".to_string(),
            duration: 1000,
            tool_calls: 5,
            input_tokens: 100,
            output_tokens: 200,
            total_tokens: 300,
            error_count: 0,
            cost: 0.0,
            is_success: false,
            error: vec!["boom".to_string()],
        };
        let props = event.to_structured_properties();
        assert_eq!(Value::from("end"), props["action"]);
        assert_eq!(Some(1000), props["duration_ms"].as_i64());
        assert_eq!(Some(false), props["is_success"].as_bool());
        assert_eq!(Some(0), props["error_count"].as_i64());
        assert_eq!(Some(0.0), props["cost"].as_f64());
        assert_eq!(serde_json::json!(["boom"]), props["error"]);
        // Go hardcodes Action: "end" in the payload regardless of the
        // event's action field (types.go:237).
        let renamed = SessionEndEvent {
            action: "something-else".to_string(),
            ..event.clone()
        };
        assert_eq!(
            Value::from("end"),
            renamed.to_structured_properties()["action"]
        );
    }

    /// The payload wire shapes: omitempty/skip rules match Go's json tags.
    #[test]
    fn payload_omitempty_matches_go_tags() {
        let empty = CommandEvent {
            action: "run".to_string(),
            args: Vec::new(),
            success: true,
            error: String::new(),
        };
        let props = empty.to_structured_properties();
        assert!(props.get("args").is_none(), "empty args omitted (Go omitempty)");
        assert!(props.get("error").is_none(), "empty error omitted (Go omitempty)");
        assert_eq!(Value::from(true), props["is_success"]);

        let full = CommandEvent {
            action: "run".to_string(),
            args: vec!["config.yaml".to_string()],
            success: false,
            error: "test error".to_string(),
        };
        let props = full.to_structured_properties();
        assert_eq!(serde_json::json!(["config.yaml"]), props["args"]);
        assert_eq!(Value::from("test error"), props["error"]);

        // SessionEndEvent.error has NO omitempty in Go: always present,
        // even when empty.
        let end = SessionEndEvent {
            action: "end".to_string(),
            session_id: "s".to_string(),
            agent_name: "a".to_string(),
            duration: 0,
            tool_calls: 0,
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            error_count: 0,
            cost: 0.0,
            is_success: true,
            error: Vec::new(),
        };
        let props = end.to_structured_properties();
        assert_eq!(serde_json::json!([]), props["error"]);
    }

    /// Go's `TestClientContext` zero-value seam: `Client::default()` is
    /// constructible and holds the zero session state.
    #[test]
    fn client_default_is_zero_value() {
        let client = Client::default();
        let state = client.session_state();
        assert!(state.id.is_empty());
        assert!(state.agent_name.is_empty());
        assert!(!state.session_ended);
        assert_eq!(0, state.tool_calls);
        assert_eq!(0, state.error_count);
    }
}