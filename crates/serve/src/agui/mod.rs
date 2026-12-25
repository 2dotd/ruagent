//! Port of docker-agent `pkg/agui`: serves an agent over the AG-UI protocol —
//! an HTTP endpoint takes a RunAgentInput and streams the run back as AG-UI
//! events over SSE.
//!
//! Go source: `docker-agent/pkg/agui/`. Progress, seams and the test ledger
//! are in `docs/port/serve-agui.md`.
//!
//! Module map (Go source in parentheses):
//! - [`jsonpatch`] (`pkg/jsonpatch`, applied by `state.go`): RFC 6902 JSON
//!   Patch on values that keep key order and the exact text of numbers.
//! - events, wire types, version, usage, context, content, input,
//!   frontend_tools, state, approval, elicitation, translator, server: in
//!   progress.

pub mod jsonpatch;
pub mod events;
pub mod usage;
pub mod version;
