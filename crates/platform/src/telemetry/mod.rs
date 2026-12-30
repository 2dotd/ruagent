//! Port of docker-agent `pkg/telemetry` — slices 1-3.
//!
//! Slice 1: the type surface (`types.go`), the helper layer (`utils.go`
//! plus the sanitize helpers Go keeps in client.go) and the context seam
//! (`context.go`, which depends on the `Client.Record*` bookkeeping from
//! events.go). Slice 2: the logger wrapper + client constructor
//! (`client.go`) and the process-wide convenience layer (`global.go`).
//! Slice 3: the track/send machinery — `events.go` (`Track`/`TrackSynchronous`/
//! `track`) and `http.go` (`createEvent`/`printEvent`/`sendEvent`/
//! `performHTTPRequest`). The `Client.Record*` bookkeeping Go keeps in
//! events.go stays in `types.rs` (slice-1 placement — `context.rs` reaches
//! it). `genai/` is ported (kr-5); still deferred: `mcp/`.
//!
//! Test ledger + deviations: docs/port/platform.md.

pub mod client;
pub mod context;
pub mod events;
pub mod genai;
pub mod global;
pub mod http;
pub mod mcp;
pub mod types;
pub mod utils;

#[cfg(test)]
mod testing;

// Re-export Go's package-level API. (`newClient` is package-private in Go;
// the port keeps it `pub(crate)` in `client` — not re-exported.)
pub use client::{TelemetryLogger, TelemetrySink, TracingSink};
pub use context::{
    from_context, record_error, record_session_end, record_session_start, record_token_usage,
    record_tool_call, with_client,
};
pub use global::{
    ensure_global_telemetry_initialized, get_global_telemetry_client,
    set_global_telemetry_debug_mode, set_global_telemetry_version, track_command,
    track_command_error,
};
pub use types::{
    Client, CommandEvent, CommandPayload, EventPayload, EventType, SessionEndEvent,
    SessionEndPayload, SessionStartEvent, SessionStartPayload, SessionState, SessionTokenUsage,
    StructuredEvent, TokenEvent, TokenPayload, ToolEvent, ToolPayload,
};
pub use utils::{telemetry_enabled, CommandInfo};
