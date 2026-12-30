//! Port of docker-agent `pkg/telemetry/client.go`: the telemetry logger
//! wrapper and the `Client` constructor.
//!
//! Go keeps `sanitizeLogValue`/`sanitizeLogArgs` in this file; slice 1 moved
//! them to `utils.rs` (the `sanitize_test.go` ledger targets them and they
//! had no other home until now) — this file reuses them, no duplication.

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ruagent_core::Context;
use serde_json::{json, Value};
use tracing::Level;

use crate::telemetry::types::{Client, SessionState};
use crate::telemetry::utils::{get_user_uuid, sanitize_log_args, sanitize_log_value};

/// Log destination for [`TelemetryLogger`]. Go's `telemetryLogger` wraps a
/// `*slog.Logger` and forwards to it; ruagent logs through `tracing`, which
/// has no logger object, so the wrapper hands the sanitized, rendered line
/// to a sink instead. [`TracingSink`] is the production default (Go:
/// `slog.Default()`, wired by the root command); tests may install
/// capturing sinks.
pub trait TelemetrySink: Send + Sync {
    /// Emit `msg` (already rendered + sanitized) at `level`.
    fn log(&self, level: Level, msg: &str);

    /// Go `(*telemetryLogger).Enabled` (client.go:89): whether `level`
    /// would be emitted. Default: the tracing subscriber's filter.
    fn enabled(&self, level: Level) -> bool {
        // `tracing::enabled!` builds a callsite per expansion, so the level
        // must be a const expression — one arm per variant.
        match level {
            Level::ERROR => tracing::enabled!(target: "telemetry", Level::ERROR),
            Level::WARN => tracing::enabled!(target: "telemetry", Level::WARN),
            Level::INFO => tracing::enabled!(target: "telemetry", Level::INFO),
            Level::DEBUG => tracing::enabled!(target: "telemetry", Level::DEBUG),
            Level::TRACE => tracing::enabled!(target: "telemetry", Level::TRACE),
        }
    }
}

/// Default [`TelemetrySink`]: emits through `tracing` under the
/// "telemetry" target.
#[derive(Debug, Default, Clone, Copy)]
pub struct TracingSink;

impl TelemetrySink for TracingSink {
    fn log(&self, level: Level, msg: &str) {
        match level {
            Level::ERROR => tracing::error!(target: "telemetry", "{msg}"),
            Level::WARN => tracing::warn!(target: "telemetry", "{msg}"),
            Level::INFO => tracing::info!(target: "telemetry", "{msg}"),
            Level::DEBUG => tracing::debug!(target: "telemetry", "{msg}"),
            Level::TRACE => tracing::trace!(target: "telemetry", "{msg}"),
        }
    }
}

/// Go `telemetryLogger` (client.go:15): a thin wrapper that stamps
/// "[Telemetry]" on every line and pushes every value through the
/// `sanitizeLogValue`/`sanitizeLogArgs` barrier before it reaches the sink
/// (client.go:24-44 — the CodeQL-recognized log-injection sanitizer).
///
/// Deviation: Go forwards structured key-value pairs to `slog`; the port
/// flattens the sanitized pairs into the rendered message string, because
/// `tracing` macros cannot take dynamic keys with JSON values. Every value
/// still crosses the same ReplaceAll barrier.
#[derive(Clone)]
pub struct TelemetryLogger {
    sink: Arc<dyn TelemetrySink>,
}

impl TelemetryLogger {
    /// Go `NewTelemetryLogger` (client.go:20).
    pub fn new(sink: Arc<dyn TelemetrySink>) -> Self {
        Self { sink }
    }

    /// Go `(*telemetryLogger).Debug` (client.go:69).
    pub fn debug(&self, msg: &str, args: Vec<Value>) {
        self.emit(Level::DEBUG, msg, args);
    }

    /// Go `(*telemetryLogger).Info` (client.go:74).
    pub fn info(&self, msg: &str, args: Vec<Value>) {
        self.emit(Level::INFO, msg, args);
    }

    /// Go `(*telemetryLogger).Warn` (client.go:79).
    pub fn warn(&self, msg: &str, args: Vec<Value>) {
        self.emit(Level::WARN, msg, args);
    }

    /// Go `(*telemetryLogger).Error` (client.go:84).
    pub fn error(&self, msg: &str, args: Vec<Value>) {
        self.emit(Level::ERROR, msg, args);
    }

    /// Go `(*telemetryLogger).Enabled` (client.go:89).
    pub fn enabled(&self, level: Level) -> bool {
        self.sink.enabled(level)
    }

    /// The shared body of the four level methods: Go appends
    /// `"telemetry_msg", sanitizeLogValue(msg)` ahead of `sanitizeLogArgs`
    /// and lets the handler decide what to emit.
    fn emit(&self, level: Level, msg: &str, args: Vec<Value>) {
        let mut line = format!("[Telemetry] telemetry_msg={}", sanitize_log_value(msg));
        for arg in sanitize_log_args(args) {
            line.push(' ');
            line.push_str(&arg.to_string());
        }
        self.sink.log(level, &line);
    }
}

impl Default for TelemetryLogger {
    /// Go's zero-value `Client` carries a nil `*telemetryLogger` (method
    /// calls on it would panic); the port's `Client::default()` gets the
    /// production sink instead — same construction path, no panic path.
    fn default() -> Self {
        Self::new(Arc::new(TracingSink))
    }
}

/// Go `newClient` (client.go:93): builds a `Client`. Package-private in Go
/// (lowercase); `pub(crate)` matches — outside code reaches a client via
/// [`crate::telemetry::global`] or the context seam.
///
/// `custom_http_client` mirrors Go's `customHTTPClient ...*http.Client`
/// variadic (tests inject a mock; production passes `None`). Deviation:
/// Go's `HTTPClient` field is an interface (types.go:255) and Go tests swap
/// in a mock transport; the port stores a concrete `reqwest::Client`, and
/// mock-server tests go through `wiremock` (already a dev-dependency) —
/// no real network traffic in tests either way.
pub(crate) fn new_client(
    ctx: &Context,
    sink: Arc<dyn TelemetrySink>,
    enabled: bool,
    debug_mode: bool,
    version: &str,
    custom_http_client: Option<reqwest::Client>,
) -> Client {
    let logger = TelemetryLogger::new(sink);

    if !enabled {
        // Go: `&Client{logger, enabled: false, debugMode, version}` — a
        // struct literal, the rest zero-valued.
        return Client {
            logger,
            debug_mode,
            version: RwLock::new(version.to_string()),
            ..Client::default()
        };
    }

    let header = "x-api-key";

    let mut endpoint = "https://api.docker.com/events/v1/track".to_string();
    let mut api_key = "Gxw1IjiDEP29dWm9DanuE2XhIKKzqDEY4iGlW1P0".to_string();

    // Use staging configuration in debug mode
    if debug_mode {
        endpoint = "https://api-stage.docker.com/events/v1/track".to_string();
        api_key = "z4sTQ8eDid2nJ53md8ptCaZlVxvIlhvf4AGR7oi5".to_string();
    }

    // Go: a custom client wins; otherwise a plain 30s-timeout client
    // (client.go:120 — telemetry sends to a controlled endpoint; an OTel
    // transport would create trace loops). reqwest's builder only fails on
    // a misconfigured TLS backend, which the crate pins.
    let http_client = match custom_http_client {
        Some(client) => client,
        None => reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client builds with the crate's rustls backend"),
    };

    let client = Client {
        // Go's `logger` local and `Client.logger` are the same pointer; the
        // Arc-based clone gives the same sharing.
        logger: logger.clone(),
        user_uuid: get_user_uuid(),
        desktop_uuid: crate::useragent::desktop_uuid(ctx),
        enabled,
        debug_mode,
        http_client: Some(http_client),
        endpoint,
        api_key,
        header: header.to_string(),
        version: RwLock::new(version.to_string()),
        session: Mutex::new(SessionState::default()),
    };

    logger.debug("Enabled:", vec![json!(enabled)]);

    client
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::types::CommandEvent;

    /// Go `TestNewClient` (telemetry_test.go:100): telemetry disabled →
    /// Track + Record* must not panic. Go's logger writes to `t.Output()`;
    /// nothing asserts on log output, so the port uses the production
    /// sink. Slice 3 replaced the old `track` stub with the real machinery;
    /// the disabled client returns before dispatch, so the panic check is
    /// unaffected — Go's disabled client likewise does nothing observable.
    /// Replaces slice 1's partial port in types.rs.
    #[test]
    fn test_new_client() {
        let ctx = Context::background();
        // Note: debug mode does NOT disable HTTP calls - it only adds extra
        // logging (Go comment) — but disabled does, and nothing here sends.
        let client = new_client(
            &ctx,
            Arc::new(TracingSink),
            false,
            false,
            "test-version",
            None,
        );

        // This should not panic
        let command_event = CommandEvent {
            action: "test-command".to_string(),
            args: Vec::new(),
            success: true,
            error: String::new(),
        };
        // Go: client.Track(ctx, commandEvent)
        client.track(&ctx, &command_event);
        client.record_tool_call(
            &ctx,
            "test-tool",
            "session-id",
            "agent-name",
            Duration::from_millis(1),
            None,
        );
        client.record_token_usage(&ctx, "test-model", 100, 50, 0.5);

        // Bonus: bookkeeping runs even when disabled (Go's Record* mutate
        // session state before the `enabled` gate).
        let state = client.session_state();
        assert_eq!(1, state.tool_calls);
        assert_eq!(100, state.token_usage.input_tokens);
        assert_eq!(50, state.token_usage.output_tokens);
        assert_eq!(0.5, state.token_usage.cost);
    }

    /// Bonus: the wrapper stamps "[Telemetry]", sanitizes the message and
    /// every arg value before the sink sees them (client.go:69-86). Go has
    /// no direct test for the wrapper; the sanitize_test.go ledger covers
    /// the helpers it delegates to.
    #[test]
    fn telemetry_logger_prefixes_and_sanitizes() {
        #[derive(Default)]
        struct CapturingSink {
            lines: Mutex<Vec<(Level, String)>>,
        }
        impl TelemetrySink for CapturingSink {
            fn log(&self, level: Level, msg: &str) {
                self.lines
                    .lock()
                    .expect("sink lock")
                    .push((level, msg.to_string()));
            }
        }

        let sink = Arc::new(CapturingSink::default());
        let logger = TelemetryLogger::new(sink.clone());
        logger.info(
            "auto\ninitialized",
            vec![json!("enabled"), json!(true), json!("note"), json!("x\ry")],
        );

        let lines = sink.lines.lock().expect("sink lock");
        assert_eq!(1, lines.len());
        let (level, msg) = &lines[0];
        assert!(matches!(*level, Level::INFO), "level routed to info");
        assert!(
            msg.starts_with("[Telemetry] telemetry_msg=auto initialized"),
            "{msg}"
        );
        assert!(msg.contains("true"), "bool passthrough: {msg}");
        assert!(msg.contains("x y"), "CR sanitized: {msg}");
    }
}
