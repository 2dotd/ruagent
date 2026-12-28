//! Tests for `tool_lifecycle.rs` — the pure state halves of docker-agent
//! `pkg/acp/tool_lifecycle_test.go` plus edge cases for the tracker
//! transitions (see docs/port/acp.md ledger).
//!
//! The wire halves stay pending with the Agent/session/toolcall layers:
//! `runAgent` fixtures, permission flows, `buildToolCallUpdate`/
//! `buildToolCallStart`/`buildToolCallComplete`/`determineToolKind`
//! (toolcall.go), `sendUpdate` + captureWriter assertions, the 2s detached
//! completion budget, `sessionUpdates` status/kind/RawInput/Locations
//! assertions, and resume requests. Noted per test below.

use pretty_assertions::assert_eq;
use ruagent_core::tools::Tool;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use super::*;
use crate::sdk::types_gen::ToolCallStatus;

fn response_event(agent: &str, call_id: &str, name: &str) -> Event {
    Event::ToolCallResponse {
        ctx: AgentContext::new(agent),
        tool_call_id: call_id.to_string(),
        tool_definition: Tool {
            name: name.to_string(),
            ..Default::default()
        },
        response: "done".to_string(),
        result: None,
    }
}

fn start(tracker: &mut ToolCallTracker, agent: &str, call_id: &str, name: &str) -> ToolCallState {
    let Report::Start(state) = tracker
        .report(agent, call_id, name, &ToolCallStatus::in_progress())
        .expect("non-empty call id")
    else {
        panic!("fresh tracker reports Start");
    };
    tracker.commit(agent, call_id, state.clone());
    state
}

// --- ports of the pure halves of tool_lifecycle_test.go ---

#[test]
fn pending_running_completion_share_one_id() {
    // Go TestToolLifecyclePendingRunningCompletion (34-72): the confirmation
    // (Pending), start (InProgress), and completion share one tracker ID.
    // Pending wire: statuses/kind/RawInput/Locations on the updates, the
    // permission request, locations joining the workspace dir.
    let mut tracker = ToolCallTracker::new();
    let Report::Start(state) = tracker
        .report(
            "root",
            "runtime-id",
            "edit_file",
            &ToolCallStatus::pending(),
        )
        .unwrap()
    else {
        panic!("fresh tracker reports Start");
    };
    assert_eq!(state.name, "edit_file");
    assert!(!state.id.is_empty());
    tracker.commit("root", "runtime-id", state.clone());

    let Report::Update(again) = tracker
        .report(
            "root",
            "runtime-id",
            "edit_file",
            &ToolCallStatus::in_progress(),
        )
        .unwrap()
    else {
        panic!("tracked key reports Update");
    };
    assert_eq!(again.id, state.id);

    let complete = tracker
        .complete("root", "runtime-id", "edit_file", "Edit")
        .unwrap();
    assert_eq!(complete.tool_call_id, state.id);
    assert_eq!(complete.tool_name, "edit_file");
    assert!(complete.start.is_none());
    assert!(tracker.active.is_empty());
}

#[test]
fn rejected_state_suppresses_synthetic_start() {
    // Go TestToolLifecycleSuppressesRejectedSyntheticStart (74-102): after a
    // rejection, an InProgress report reuses the state instead of emitting a
    // start (both "reject" and "cancelled" outcomes land here). Pending
    // wire: the permission round-trip, resume requests, failed-close update.
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "nested", "shell");
    tracker.mark_rejected("root", "nested", true);

    let Report::ReuseRejected(reused) = tracker
        .report("root", "nested", "shell", &ToolCallStatus::in_progress())
        .unwrap()
    else {
        panic!("rejected InProgress reuses the state");
    };
    assert_eq!(reused.id, state.id);
    assert!(reused.rejected);
    // Only InProgress is suppressed; other statuses still update.
    assert!(matches!(
        tracker
            .report("root", "nested", "shell", &ToolCallStatus::pending())
            .unwrap(),
        Report::Update(_)
    ));
    tracker.mark_rejected("root", "nested", false);
    assert!(matches!(
        tracker
            .report("root", "nested", "shell", &ToolCallStatus::in_progress())
            .unwrap(),
        Report::Update(_)
    ));
}

#[test]
fn scopes_and_reuses_runtime_ids() {
    // Go TestToolLifecycleScopesAndReusesRuntimeIDs (104-131): tracker IDs
    // are scoped per (agent, runtime id); completions free the key so a
    // later start allocates fresh; a live key reuses its ID.
    let mut tracker = ToolCallTracker::new();
    let root = start(&mut tracker, "root", "same", "shell");
    let worker = start(&mut tracker, "worker", "same", "shell");
    assert_ne!(root.id, worker.id);

    let worker_done = tracker.complete("worker", "same", "shell", "").unwrap();
    assert_eq!(worker_done.tool_call_id, worker.id);
    assert!(worker_done.start.is_none());
    let root_done = tracker.complete("root", "same", "shell", "").unwrap();
    assert_eq!(root_done.tool_call_id, root.id);

    // The completed key is free again: a fresh run of the same runtime ID
    // gets a new tracker ID (Go updates[4] "reused" ≠ updates[0] "root").
    let reused = start(&mut tracker, "root", "same", "shell");
    assert_ne!(root.id, reused.id);
    assert_ne!(worker.id, reused.id);

    // A live key reuses its ID (Go updates[5] == updates[4]).
    let Report::Update(live) = tracker
        .report("root", "same", "shell", &ToolCallStatus::in_progress())
        .unwrap()
    else {
        panic!("live key reports Update");
    };
    assert_eq!(live.id, reused.id);
}

#[test]
fn completion_maps_ids_and_empties_tracker() {
    // Go TestToolCompletionSurvivesCancellationBeforeSend (230-248): the
    // completion maps to the tracked ID and the entry is deleted before the
    // wire send. Pending wire: the cancelled ctx + 2s detached budget and
    // the completed-status update on the wire.
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "call", "shell");
    let complete = tracker.complete("root", "call", "shell", "").unwrap();
    assert_eq!(complete.tool_call_id, state.id);
    assert!(tracker.active.is_empty());
}

#[test]
fn failed_terminal_write_is_not_retried() {
    // Go TestToolCompletionWriteFailureIsNotRetried (250-270): a failed
    // terminal write leaves the entry deleted, so interrupt has nothing to
    // close. Pending wire: the failing captureWriter and write count.
    let mut tracker = ToolCallTracker::new();
    start(&mut tracker, "root", "call", "shell");
    // In Go the sendUpdate here fails; the state is already gone.
    let _ = tracker.complete("root", "call", "shell", "").unwrap();
    assert!(tracker.interrupt().is_empty());
}

#[test]
fn interrupted_tool_without_result_fails_call() {
    // Go TestInterruptedToolWithoutResultClosesAfterDrain (296-339): an
    // interrupted call with no retained result closes as Fail. Pending
    // wire: the failed-status update carrying INTERRUPTED_BEFORE_RESULT
    // content (the constant is ported; the content block assembly is not).
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "call", "shell");
    let actions = tracker.interrupt();
    assert_eq!(actions.len(), 1);
    let Some(InterruptAction::Fail { id, name }) = actions.first() else {
        panic!("interrupt fails the call");
    };
    assert_eq!(id, &state.id);
    assert_eq!(name, "shell");
    assert!(tracker.active.is_empty());
    assert!(tracker.interrupt().is_empty());
}

#[test]
fn repeated_start_updates_existing_call() {
    // Go TestToolLifecycleRepeatedStartUpdatesExistingCall (357-378): the
    // second identical start updates the same wire ID; the completion maps
    // to it. Go also asserts the runtime events are not mutated — here that
    // is structural (IDs and names are `&str` inputs). Pending wire: the
    // InProgress/Completed updates and the raw-output redaction assertion.
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "call", "shell");
    let Report::Update(again) = tracker
        .report("root", "call", "shell", &ToolCallStatus::in_progress())
        .unwrap()
    else {
        panic!("second start updates the existing call");
    };
    assert_eq!(again.id, state.id);
    let complete = tracker.complete("root", "call", "shell", "").unwrap();
    assert_eq!(complete.tool_call_id, state.id);
    assert_eq!(complete.tool_name, "shell");
}

// --- additive edge cases ---

#[test]
fn empty_ids_are_rejected() {
    // Go errors.New("tool call ID is required") at tool_lifecycle.go:33, 70
    // (the zero-value event half of TestInterruptedToolWithoutResultCloses
    // AfterDrain, failure=true, surfaces through complete).
    let mut tracker = ToolCallTracker::new();
    assert_eq!(
        tracker
            .report("root", "", "shell", &ToolCallStatus::in_progress())
            .unwrap_err(),
        TOOL_CALL_ID_REQUIRED
    );
    assert_eq!(
        tracker.complete("root", "", "shell", "").unwrap_err(),
        TOOL_CALL_ID_REQUIRED
    );
}

#[test]
fn complete_unknown_key_title_fallback_chain() {
    // Go tool_lifecycle.go:83-96 — an untracked completion is wrapped in a
    // START titled annotations-title → name → "Tool call"; the runtime ID
    // never reaches the wire. Pending wire: kind + status/content/raw-output
    // from buildToolCallComplete.
    let mut tracker = ToolCallTracker::new();
    let done = tracker
        .complete("root", "untracked", "shell", "Edit")
        .unwrap();
    assert_eq!(
        done.start,
        Some(CompleteStart {
            title: "Edit".into()
        })
    );
    assert!(!done.tool_call_id.is_empty());
    assert_ne!(done.tool_call_id, "untracked");

    let done = tracker.complete("root", "untracked", "shell", "").unwrap();
    assert_eq!(
        done.start,
        Some(CompleteStart {
            title: "shell".into()
        })
    );

    let done = tracker.complete("root", "untracked", "", "").unwrap();
    assert_eq!(
        done.start,
        Some(CompleteStart {
            title: FALLBACK_TOOL_CALL_TITLE.into()
        })
    );
    assert_eq!(done.tool_name, "");
}

#[test]
fn complete_known_key_has_no_start_wrapper() {
    // Go tool_lifecycle.go:83 — only untracked completions get the START
    // wrapper; a tracked one is a plain update regardless of the title.
    let mut tracker = ToolCallTracker::new();
    start(&mut tracker, "root", "call", "shell");
    let done = tracker.complete("root", "call", "shell", "Edit").unwrap();
    assert!(done.start.is_none());
}

#[test]
fn complete_maps_tracked_name_over_event_name() {
    // Go tool_lifecycle.go:79-81 — the tracked (first reported) name wins
    // over the completion event's name.
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "call", "edit_file");
    let done = tracker.complete("root", "call", "shell", "").unwrap();
    assert_eq!(done.tool_name, "edit_file");
    assert_eq!(done.tool_call_id, state.id);
}

#[test]
fn retain_result_matches_key_only() {
    // Go tool_lifecycle.go:105-111 — only a ToolCallResponse event whose
    // (agent, id) key is tracked is retained; everything else is ignored.
    let mut tracker = ToolCallTracker::new();
    let state = start(&mut tracker, "root", "call", "shell");

    tracker.retain_result(&response_event("worker", "call", "shell")); // wrong agent
    tracker.retain_result(&response_event("root", "other", "shell")); // wrong id
    tracker.retain_result(&Event::ToolCall {
        ctx: AgentContext::new("root"),
        tool_call: Default::default(),
        tool_definition: Tool::default(),
    }); // wrong event kind
    let actions = tracker.interrupt();
    assert_eq!(actions.len(), 1);
    let Some(InterruptAction::Fail { id, name }) = actions.first() else {
        panic!("unmatched keys stay Fail");
    };
    assert_eq!(id, &state.id);
    assert_eq!(name, "shell");

    let mut tracker = ToolCallTracker::new();
    start(&mut tracker, "root", "call", "shell");
    tracker.retain_result(&response_event("root", "call", "shell"));
    let actions = tracker.interrupt();
    assert_eq!(actions.len(), 1);
    assert!(
        matches!(&actions[0], InterruptAction::Complete(event)
            if matches!(&**event, Event::ToolCallResponse { tool_call_id, .. } if tool_call_id == "call")),
        "retained response event: {actions:?}"
    );
}

#[test]
fn interrupt_orders_actions_and_drains() {
    // Deterministic (agent, id) order — Go's map iteration is random; both
    // action kinds drain the tracker in one pass.
    let mut tracker = ToolCallTracker::new();
    let root = start(&mut tracker, "root", "b-call", "shell");
    start(&mut tracker, "worker", "a-call", "shell");
    tracker.retain_result(&response_event("worker", "a-call", "shell"));

    let actions = tracker.interrupt();
    assert_eq!(actions.len(), 2);
    match &actions[0] {
        InterruptAction::Fail { id, name } => {
            assert_eq!(id, &root.id);
            assert_eq!(name, "shell");
        }
        other => panic!("root call fails: {other:?}"),
    }
    match &actions[1] {
        InterruptAction::Complete(event) => assert!(
            matches!(
                &**event,
                Event::ToolCallResponse { ctx, tool_call_id, .. }
                    if ctx.agent_name == "worker" && tool_call_id == "a-call"
            ),
            "worker call completes: {event:?}"
        ),
        other => panic!("worker call completes: {other:?}"),
    }
    assert!(tracker.active.is_empty());
}

#[test]
fn uncommitted_start_is_not_tracked() {
    // Go inserts the state only after a successful sendUpdate
    // (tool_lifecycle.go:61-64): a failed wire start leaves it untracked,
    // so the next completion for the key takes the untracked START path
    // with a freshly allocated ID.
    let mut tracker = ToolCallTracker::new();
    let state = {
        let Report::Start(state) = tracker
            .report("root", "call", "shell", &ToolCallStatus::in_progress())
            .unwrap()
        else {
            panic!("fresh tracker reports Start");
        };
        state
    };
    // commit skipped — the wire start "failed".
    let done = tracker.complete("root", "call", "shell", "").unwrap();
    assert!(done.start.is_some());
    assert_ne!(done.tool_call_id, state.id);
    assert!(tracker.active.is_empty());
}

#[test]
fn mark_rejected_unknown_key_is_noop() {
    // Go sets `rejected` through the report-returned pointer (agent.go:945),
    // which always addresses a tracked entry; the by-key setter is a no-op
    // otherwise.
    let mut tracker = ToolCallTracker::new();
    tracker.mark_rejected("root", "ghost", true);
    assert!(tracker.active.is_empty());
    assert!(matches!(
        tracker
            .report("root", "ghost", "shell", &ToolCallStatus::in_progress())
            .unwrap(),
        Report::Start(_)
    ));
}
