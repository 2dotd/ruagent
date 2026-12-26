//! Partial port of Go `pkg/agui/input.go`.
//!
//! Only the resume types the approval and elicitation slices need are here
//! so far. The full module — `runInput` validation, `contentPart`,
//! `toolMessage` and the input decoding — lands with the content port, once
//! `platform::promptattach` (qw-d3) provides the attachment seam; see
//! `docs/port/serve-agui.md`.

use crate::agui::elicitation::ElicitationAnswer;

/// Go `resumeEntry`: a validated answer to an interrupt — a cancellation, a
/// tool approval decision, or an elicitation answer.
#[derive(Debug, Clone)]
pub struct ResumeEntry {
    pub interrupt_id: String,
    pub cancelled: bool,
    /// The approval decision ("approve", "approve-in-context", "reject");
    /// empty for non-approval interrupts.
    pub decision: String,
    /// The rejection reason; empty when absent.
    pub reason: String,
    /// Go `grant *string`: nil when the payload has none.
    pub grant: Option<String>,
    /// Set by a payload with an action.
    pub elicitation: Option<ElicitationAnswer>,
}
