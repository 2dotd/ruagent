//! Port of docker-agent `pkg/acp/tool_lifecycle.go` (pure state/helpers of
//! the `toolCallTracker`): the per-run tool-call ID allocation/scoping, the
//! rejected-call suppression rule, the completion ID/name mapping with its
//! delete-before-send rule, result retention, and the interrupt action list.
//!
//! The wire half stays pending on the unported layers: `report`/`complete`/
//! `interrupt` in Go build `SessionUpdateToolCall`/`SessionToolCallUpdate`
//! payloads via `buildToolCallUpdate`/`buildToolCallStart`/
//! `buildToolCallComplete`/`determineToolKind` (toolcall.go, pending) and
//! send them through `Agent.sendUpdate` with the session workspace snapshot
//! and the 2s completion-send budget. Here each method returns the state
//! decision plus everything the pending wire layer needs; the tracker owns
//! only the state transitions.
//!
//! Deviations:
//! - Go mutates the incoming `call.ID` / copies the event (`mappedEvent`) so
//!   runtime IDs never reach the wire; the port takes IDs by `&str` and
//!   returns the mapped values, so the no-mutation property is structural.
//! - Go's `interrupt` interleaves send+delete per entry and stops at the
//!   first send error; the port removes every entry up front (runAgent calls
//!   interrupt once during teardown, so no retry path exists in practice)
//!   and returns a deterministic action list sorted by (agent, call id) —
//!   Go's map iteration order is random and unobserved by its tests.
//! - Go's `state.rejected = rejected` (agent.go:945) mutates through the
//!   returned pointer; the port exposes `mark_rejected` by key (equivalent:
//!   the returned state is always the tracked one when the caller sets it).

use std::collections::HashMap;

use ruagent_runtime::runtime::event::Event;

use crate::sdk::types_gen::{ToolCallId, ToolCallStatus};

/// Go `errors.New("tool call ID is required")` (tool_lifecycle.go:33, 70).
pub const TOOL_CALL_ID_REQUIRED: &str = "tool call ID is required";
/// Go's interrupt close-out content (tool_lifecycle.go:124).
pub const INTERRUPTED_BEFORE_RESULT: &str =
    "Tool call interrupted before a result was available; side effects may have occurred.";
/// Go's last-resort title for a completion with no tracked state
/// (tool_lifecycle.go:90).
pub const FALLBACK_TOOL_CALL_TITLE: &str = "Tool call";

/// Go `toolCallKey` (tool_lifecycle.go:15-18) — a call is scoped per agent,
/// so two agents reporting the same runtime ID get independent tracker IDs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ToolCallKey {
    agent: String,
    id: String,
}

/// Go `toolCallState` (tool_lifecycle.go:20-25). No `PartialEq`: the
/// retained `result` is a runtime `Event`, which has none.
#[derive(Debug, Clone)]
pub struct ToolCallState {
    /// Go `id acp.ToolCallId` — the tracker-allocated wire ID (uuid v4 in
    /// Go, as in Rust); every wire tool call for this key carries it.
    pub id: ToolCallId,
    /// Go `name` — the first reported function name; it overrides the
    /// runtime event's name on completion (tool_lifecycle.go:79-81).
    pub name: String,
    /// Go `rejected` — set by the caller after a permission rejection
    /// (agent.go:945).
    pub rejected: bool,
    /// Go `result *runtime.ToolCallResponseEvent` — the retained completion
    /// event (always the `ToolCallResponse` variant when present).
    pub result: Option<Event>,
}

/// Go's `report` return (tool_lifecycle.go:31-66): which wire shape the
/// pending layer emits for this report. In every variant `state.id` is the
/// wire tool call ID (Go rewrites `call.ID = string(state.id)`). No
/// `PartialEq`: [`ToolCallState`] has none.
#[derive(Debug, Clone)]
pub enum Report {
    /// Go tool_lifecycle.go:37-40 — a rejected state reporting
    /// `InProgress`: out-of-band rejections can synthesize a start without
    /// executing anything; reuse the state, emit no update, no ID rewrite.
    ReuseRejected(ToolCallState),
    /// Go tool_lifecycle.go:50-56 — existing state: emit a
    /// `SessionToolCallUpdate`, then [`ToolCallTracker::commit`] it.
    Update(ToolCallState),
    /// Go tool_lifecycle.go:41-46, 57-60 — fresh state (new tracker ID):
    /// emit a start, then [`ToolCallTracker::commit`]. Go inserts the state
    /// only after a successful `sendUpdate`, so a failed wire start leaves
    /// it untracked — skip `commit` on failure and the next report for the
    /// key allocates a fresh ID.
    Start(ToolCallState),
}

/// Go's `complete` state decision (tool_lifecycle.go:68-103).
#[derive(Debug, Clone, PartialEq)]
pub struct Complete {
    /// Go `mappedEvent.ToolCallID = string(state.id)` — the tracker ID (or
    /// a freshly allocated one when the key was unknown).
    pub tool_call_id: ToolCallId,
    /// Go `mappedEvent.ToolDefinition.Name` — the tracked name when
    /// non-empty, else the event's name (tool_lifecycle.go:79-81).
    pub tool_name: String,
    /// Go tool_lifecycle.go:83-96 — `Some` only when the tracker had no
    /// state for the key: the pending layer must emit a START (not an
    /// update) wrapping the completion, titled per the fallback chain
    /// (`annotation_title` → `tool_name` → `FALLBACK_TOOL_CALL_TITLE`), with
    /// `toolNameMeta(tool_name)` as Meta, `determineToolKind` as Kind, and
    /// the pending `buildToolCallComplete` fields (status/content/raw
    /// output) inside.
    pub start: Option<CompleteStart>,
}

/// The title of a [`Complete::start`] wrapper (the rest of Go's
/// `StartToolCall` arguments come from the pending toolcall.go builders).
#[derive(Debug, Clone, PartialEq)]
pub struct CompleteStart {
    pub title: String,
}

/// One entry of Go's `interrupt` loop (tool_lifecycle.go:113-132). No
/// `PartialEq`: the retained `Event` has none.
#[derive(Debug, Clone)]
pub enum InterruptAction {
    /// Go tool_lifecycle.go:115-120 — a retained result: the pending layer
    /// completes it (extracting the `Event::ToolCallResponse` fields and
    /// running the tracker's `complete` + wire send). Go's `interrupt`
    /// propagates `complete`'s error — e.g. a retained zero-value event
    /// fails with `TOOL_CALL_ID_REQUIRED`. Boxed: `Event` is large
    /// (clippy::large_enum_variant).
    Complete(Box<Event>),
    /// Go tool_lifecycle.go:121-128 — no result: close the call as
    /// `Failed` with `INTERRUPTED_BEFORE_RESULT` as its single text content
    /// block and `toolNameMeta(name)` as Meta.
    Fail { id: ToolCallId, name: String },
}

/// Go `toolCallTracker` (tool_lifecycle.go:27-29). Per `runAgent` (Go: one
/// tracker per prompt run, agent.go:889); not synchronized — the pending
/// layer owns concurrency.
#[derive(Debug, Clone, Default)]
pub struct ToolCallTracker {
    active: HashMap<ToolCallKey, ToolCallState>,
}

impl ToolCallTracker {
    /// Go `var toolCallTracker toolCallTracker` (zero value; Go lazily
    /// makes the map at tool_lifecycle.go:43-45 — unobservable here).
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `report` (tool_lifecycle.go:31-66), state decisions only. The
    /// pending wire layer supplies the status it observed (`Pending` for
    /// confirmations, `InProgress` for starts, agent.go:940, 951) and, after
    /// a successful send, [`commit`]s the returned state.
    pub fn report(
        &mut self,
        agent_name: &str,
        call_id: &str,
        call_name: &str,
        status: &ToolCallStatus,
    ) -> Result<Report, String> {
        if call_id.is_empty() {
            return Err(TOOL_CALL_ID_REQUIRED.to_string());
        }
        let key = ToolCallKey {
            agent: agent_name.to_string(),
            id: call_id.to_string(),
        };
        if let Some(state) = self.active.get(&key) {
            if state.rejected && *status == ToolCallStatus::in_progress() {
                // Out-of-band rejections can synthesize a start without executing anything.
                return Ok(Report::ReuseRejected(state.clone()));
            }
            return Ok(Report::Update(state.clone()));
        }
        Ok(Report::Start(ToolCallState {
            id: uuid::Uuid::new_v4().to_string(),
            name: call_name.to_string(),
            rejected: false,
            result: None,
        }))
    }

    /// Go `t.active[key] = state` (tool_lifecycle.go:64) — commit a report's
    /// state after its wire start/update send succeeded.
    pub fn commit(&mut self, agent_name: &str, call_id: &str, state: ToolCallState) {
        self.active.insert(
            ToolCallKey {
                agent: agent_name.to_string(),
                id: call_id.to_string(),
            },
            state,
        );
    }

    /// Go `state.rejected = rejected` (agent.go:945) — mark the tracked
    /// state after a permission outcome; a no-op when the key is untracked
    /// (Go's pointer always addresses the tracked entry when the caller
    /// sets it).
    pub fn mark_rejected(&mut self, agent_name: &str, call_id: &str, rejected: bool) {
        if let Some(state) = self
            .active
            .get_mut(&ToolCallKey {
                agent: agent_name.to_string(),
                id: call_id.to_string(),
            })
        {
            state.rejected = rejected;
        }
    }

    /// Go `complete` (tool_lifecycle.go:68-103), state decisions only: the
    /// entry is removed BEFORE the pending wire send ("Never retry a
    /// terminal write: a writer error can mean partial delivery",
    /// tool_lifecycle.go:98-99). The pending layer passes the
    /// `Event::ToolCallResponse` fields — `agent_name`, `tool_call_id`,
    /// `tool_definition.name`, `tool_definition.annotations.title` — and
    /// sends with Go's 2s detached budget (tool_lifecycle.go:100-102).
    pub fn complete(
        &mut self,
        agent_name: &str,
        tool_call_id: &str,
        tool_name: &str,
        annotation_title: &str,
    ) -> Result<Complete, String> {
        if tool_call_id.is_empty() {
            return Err(TOOL_CALL_ID_REQUIRED.to_string());
        }
        let key = ToolCallKey {
            agent: agent_name.to_string(),
            id: tool_call_id.to_string(),
        };
        // Go allocates an untracked state for unknown keys (tool_lifecycle.go:74-76).
        let (state, exists) = match self.active.remove(&key) {
            Some(state) => (state, true),
            None => (
                ToolCallState {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: tool_name.to_string(),
                    rejected: false,
                    result: None,
                },
                false,
            ),
        };
        let start = if exists {
            None
        } else {
            let mut title = annotation_title.to_string();
            if title.is_empty() {
                title = tool_name.to_string();
            }
            if title.is_empty() {
                title = FALLBACK_TOOL_CALL_TITLE.to_string();
            }
            Some(CompleteStart { title })
        };
        Ok(Complete {
            tool_call_id: state.id,
            tool_name: if state.name.is_empty() {
                tool_name.to_string()
            } else {
                state.name
            },
            start,
        })
    }

    /// Go `retainResult` (tool_lifecycle.go:105-111): a tool-call response
    /// event for a tracked key is stored for [`ToolCallTracker::interrupt`];
    /// other events (and unmatched keys) are ignored.
    pub fn retain_result(&mut self, event: &Event) {
        if let Event::ToolCallResponse {
            ctx,
            tool_call_id,
            ..
        } = event
        {
            if let Some(state) = self.active.get_mut(&ToolCallKey {
                agent: ctx.agent_name.clone(),
                id: tool_call_id.clone(),
            }) {
                state.result = Some(event.clone());
            }
        }
    }

    /// Go `interrupt` (tool_lifecycle.go:113-132): the action list the
    /// pending wire layer executes, every entry removed up front (module
    /// docs: deviation on Go's interleaved send+delete and random map
    /// order).
    pub fn interrupt(&mut self) -> Vec<InterruptAction> {
        let mut entries: Vec<(ToolCallKey, ToolCallState)> =
            std::mem::take(&mut self.active).into_iter().collect();
        entries.sort_by(|(a, _), (b, _)| (&a.agent, &a.id).cmp(&(&b.agent, &b.id)));
        entries
            .into_iter()
            .map(|(_, state)| match state.result {
                Some(event) => InterruptAction::Complete(Box::new(event)),
                None => InterruptAction::Fail {
                    id: state.id,
                    name: state.name,
                },
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "tool_lifecycle_tests.rs"]
mod tool_lifecycle_tests;
#[cfg(test)]
#[path = "tool_lifecycle_wire_tests.rs"]
mod tool_lifecycle_wire_tests;
