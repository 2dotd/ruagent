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
//! - [`events`]: the Go SDK wire types (`ag-ui/sdks/community/go/pkg/core/events`).
//! - [`version`] (`agui/version.go`): the AG-UI version check of the request.
//! - [`usage`] (`agui/usage.go`): per-provider/model token usage of a run.
//! - [`transforms`]: seam over Go `runtime.MessageTransform`
//!   (`pkg/runtime/transforms.go`) until the runtime ports the chain.
//! - [`context`] (`agui/context.go`): RunAgentInput.context.
//! - content, input, frontend_tools, state, approval, elicitation,
//!   translator, server: in progress.

pub mod jsonpatch;
pub mod events;
pub mod usage;
pub mod version;
pub mod transforms;
pub mod context;
