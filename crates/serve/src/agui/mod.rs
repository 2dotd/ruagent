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
//! - [`elicitationform`] (`pkg/elicitationform`): the flat-form schema check
//!   of elicitation requests and answers (`agui/elicitation.go` depends on
//!   it).
//! - [`elicitation`] (`agui/elicitation.go`): the elicitation interrupts —
//!   the queue, the pending-elicitation checks and the runner seam; the
//!   server sinks land with `server.rs`.
//! - [`approval`] (`agui/approval.go`): the tool-approval interrupts —
//!   the pause gate, the resume errors and the pending approval; the run
//!   registry lands with `server.rs`.
//! - [`input`]: full `RunAgentInput` decoding, including messages, frontend
//!   tools, state, context and resume entries.
//! - [`translator`] (`agui/translator.go`): the runtime-event to AG-UI-event
//!   translation of a run — the wire IDs, the paused/abandoned calls and the
//!   terminal events.
//! - [`frontend_tools`] (`agui/frontend_tools.go`): the streamed-call records
//!   and the pending frontend-call matching, at unit level; the server half
//!   (`matchToolResults`) lands with `input.rs`.
//! - [`content`] (`agui/content.go`): the validated content parts — decode,
//!   bound and materialize through `ruagent_platform::promptattach`.
//! - [`sse`]: the SDK SSE writer (`pkg/encoding/sse`), framing the run
//!   events; [`server`] lands the run registry and the endpoint.
//! - [`server`]: core HTTP handler, runtime lifecycle, SSE streaming and
//!   shutdown; interrupt integrations live in `server/*`.

pub mod approval;
pub mod content;
pub mod context;
pub mod elicitation;
pub mod elicitationform;
pub mod events;
pub mod frontend_tools;
pub mod input;
pub mod jsonpatch;
pub mod server;
pub mod sse;
pub mod state;
pub mod transforms;
pub mod translator;
pub mod usage;
pub mod version;
