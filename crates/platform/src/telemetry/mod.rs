//! Port of docker-agent `pkg/telemetry` — slice 1.
//!
//! Slice 1 lands the type surface (`types.go`), the helper layer
//! (`utils.go` plus the sanitize helpers Go keeps in client.go) and the
//! context seam (`context.go`, which depends on the `Client.Record*`
//! bookkeeping from events.go). Deferred to later slices: client
//! construction + logger (client.go), the track/send machinery (events.go
//! `Track`/`track`, http.go `createEvent`/`sendEvent`/`printEvent`), the
//! global convenience layer (global.go), and the `genai/`, `mcp/`
//! subtrees.
//!
//! Test ledger + deviations: docs/port/platform.md.

pub mod context;
pub mod types;
pub mod utils;

// Re-export Go's package-level API.
pub use context::{
    from_context, record_error, record_session_end, record_session_start, record_token_usage,
    record_tool_call, with_client,
};
pub use types::{
    Client, CommandEvent, CommandPayload, EventPayload, EventType, SessionEndEvent,
    SessionEndPayload, SessionStartEvent, SessionStartPayload, SessionState, SessionTokenUsage,
    StructuredEvent, TokenEvent, TokenPayload, ToolEvent, ToolPayload,
};
pub use utils::{telemetry_enabled, CommandInfo};