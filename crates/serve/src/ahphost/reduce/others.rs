//! Root, canvas, terminal, changeset, annotations, resource-watch,
//! automation and automation-run reducers (Go `reducers.go`).

use super::ReduceOutcome;
use crate::ahphost::types::{
    AnnotationsState, AutomationRunState, AutomationState, CanvasState, ChangesetOperationStatus,
    ChangesetState, ChangesetStatus, ResourceWatchState, RootState, StateAction,
    TerminalCommandPart, TerminalContentPart, TerminalExitedLifecycleState, TerminalLifecycleState,
    TerminalLifecycleStatus, TerminalState, TerminalUnclassifiedPart,
};

// ─── Root Reducer ──────────────────────────────────────────────────────

/// Go `ApplyActionToRoot`: applies `action` to the root state in place.
/// Returns [`ReduceOutcome::OutOfScope`] for actions that target a
/// different state tree.
pub fn apply_action_to_root(state: &mut RootState, action: &StateAction) -> ReduceOutcome {
    match action {
        StateAction::RootAgentsChanged(a) => {
            state.agents = a.agents.clone();
            ReduceOutcome::Applied
        }
        StateAction::RootActiveSessionsChanged(a) => {
            state.active_sessions = Some(a.active_sessions);
            ReduceOutcome::Applied
        }
        StateAction::RootTerminalsChanged(a) => {
            state.terminals = a.terminals.clone();
            ReduceOutcome::Applied
        }
        StateAction::RootConfigChanged(a) => {
            let Some(config) = state.config.as_mut() else {
                return ReduceOutcome::NoOp;
            };
            if a.replace == Some(true) {
                config.values.clear();
            }
            for (k, v) in &a.config {
                config.values.insert(k.clone(), v.clone());
            }
            ReduceOutcome::Applied
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

// ─── Canvas Reducer ────────────────────────────────────────────────────

/// Go `ApplyActionToCanvas`: replaces the live canvas state.
pub fn apply_action_to_canvas(state: &mut CanvasState, action: &StateAction) -> ReduceOutcome {
    let StateAction::CanvasStateChanged(a) = action else {
        return ReduceOutcome::OutOfScope;
    };
    *state = a.canvas.clone();
    ReduceOutcome::Applied
}

// ─── Terminal Reducer ──────────────────────────────────────────────────

/// Go `ApplyActionToTerminal`: applies `action` to the terminal state in
/// place. Returns [`ReduceOutcome::OutOfScope`] for actions that target a
/// different state tree.
pub fn apply_action_to_terminal(state: &mut TerminalState, action: &StateAction) -> ReduceOutcome {
    match action {
        StateAction::TerminalData(a) => {
            append_terminal_data(state, &a.data);
            ReduceOutcome::Applied
        }
        StateAction::TerminalInput(_) => ReduceOutcome::NoOp,
        StateAction::TerminalResized(a) => {
            state.cols = Some(a.cols);
            state.rows = Some(a.rows);
            ReduceOutcome::Applied
        }
        StateAction::TerminalClaimed(a) => {
            state.claim = a.claim.clone();
            ReduceOutcome::Applied
        }
        StateAction::TerminalTitleChanged(a) => {
            state.title = a.title.clone();
            ReduceOutcome::Applied
        }
        StateAction::TerminalCwdChanged(a) => {
            state.cwd = Some(a.cwd.clone());
            ReduceOutcome::Applied
        }
        StateAction::TerminalExited(a) => {
            state.lifecycle = TerminalLifecycleState::Exited(TerminalExitedLifecycleState {
                status: TerminalLifecycleStatus::Exited,
                exit_code: a.exit_code,
            });
            ReduceOutcome::Applied
        }
        StateAction::TerminalCleared(_) => {
            state.content = Vec::new();
            ReduceOutcome::Applied
        }
        StateAction::TerminalCommandDetectionAvailable(_) => {
            state.supports_command_detection = Some(true);
            ReduceOutcome::Applied
        }
        StateAction::TerminalCommandExecuted(a) => {
            state
                .content
                .push(TerminalContentPart::Command(TerminalCommandPart {
                    r#type: "command".to_string(),
                    command_id: a.command_id.clone(),
                    command_line: a.command_line.clone(),
                    timestamp: a.timestamp,
                    is_complete: false,
                    ..Default::default()
                }));
            state.supports_command_detection = Some(true);
            ReduceOutcome::Applied
        }
        StateAction::TerminalCommandFinished(a) => {
            for part in &mut state.content {
                let TerminalContentPart::Command(c) = part else {
                    continue;
                };
                if c.command_id == a.command_id {
                    c.is_complete = true;
                    c.exit_code = a.exit_code;
                    c.duration_ms = a.duration_ms;
                    return ReduceOutcome::Applied;
                }
            }
            ReduceOutcome::NoOp
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

/// Go `appendTerminalData`: extends a running command or unclassified tail,
/// otherwise starts a new unclassified part.
fn append_terminal_data(state: &mut TerminalState, data: &str) {
    match state.content.last_mut() {
        Some(TerminalContentPart::Command(tail)) if !tail.is_complete => {
            tail.output.push_str(data);
            return;
        }
        Some(TerminalContentPart::Unclassified(tail)) => {
            tail.value.push_str(data);
            return;
        }
        _ => {}
    }
    state.content.push(TerminalContentPart::Unclassified(
        TerminalUnclassifiedPart {
            r#type: "unclassified".to_string(),
            value: data.to_string(),
        },
    ));
}

// ─── Changeset Reducer ─────────────────────────────────────────────────

/// Go `ApplyActionToChangeset`: applies `action` to the changeset state in
/// place. Returns [`ReduceOutcome::OutOfScope`] for actions that target a
/// different state tree.
pub fn apply_action_to_changeset(
    state: &mut ChangesetState,
    action: &StateAction,
) -> ReduceOutcome {
    match action {
        StateAction::ChangesetStatusChanged(a) => {
            state.status = a.status.clone();
            state.error = if a.status == ChangesetStatus::Error {
                a.error.clone()
            } else {
                None
            };
            ReduceOutcome::Applied
        }
        StateAction::ChangesetFileSet(a) => {
            if let Some(slot) = state.files.iter_mut().find(|f| f.id == a.file.id) {
                *slot = a.file.clone();
                return ReduceOutcome::Applied;
            }
            state.files.push(a.file.clone());
            ReduceOutcome::Applied
        }
        StateAction::ChangesetFileRemoved(a) => {
            match state.files.iter().position(|f| f.id == a.file_id) {
                Some(i) => {
                    state.files.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::ChangesetFilesReviewChanged(a) => {
            let mut changed = false;
            for file in &mut state.files {
                if !a.files.contains(&file.id) || file.reviewed == Some(a.reviewed) {
                    continue;
                }
                file.reviewed = Some(a.reviewed);
                changed = true;
            }
            if changed {
                ReduceOutcome::Applied
            } else {
                ReduceOutcome::NoOp
            }
        }
        StateAction::ChangesetContentChanged(a) => {
            state.files = a.files.clone();
            // Go: `Operations != nil`; an empty list is indistinguishable here.
            if !a.operations.is_empty() {
                state.operations = a.operations.clone();
            }
            ReduceOutcome::Applied
        }
        StateAction::ChangesetOperationsChanged(a) => {
            state.operations = a.operations.clone();
            ReduceOutcome::Applied
        }
        StateAction::ChangesetOperationStatusChanged(a) => {
            let Some(op) = state
                .operations
                .iter_mut()
                .find(|op| op.id == a.operation_id)
            else {
                return ReduceOutcome::NoOp;
            };
            op.status = a.status.clone();
            op.error = if a.status == ChangesetOperationStatus::Error {
                a.error.clone()
            } else {
                None
            };
            ReduceOutcome::Applied
        }
        StateAction::ChangesetCleared(_) => {
            if state.files.is_empty() {
                return ReduceOutcome::NoOp;
            }
            state.files = Vec::new();
            ReduceOutcome::Applied
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

// ─── Annotations Reducer ──────────────────────────────────────────────

/// Go `ApplyActionToAnnotations`: applies `action` to the annotations state
/// in place. Returns [`ReduceOutcome::OutOfScope`] for actions that target
/// a different state tree.
pub fn apply_action_to_annotations(
    state: &mut AnnotationsState,
    action: &StateAction,
) -> ReduceOutcome {
    match action {
        StateAction::AnnotationsSet(a) => {
            if let Some(slot) = state
                .annotations
                .iter_mut()
                .find(|x| x.id == a.annotation.id)
            {
                *slot = a.annotation.clone();
                return ReduceOutcome::Applied;
            }
            state.annotations.push(a.annotation.clone());
            ReduceOutcome::Applied
        }
        StateAction::AnnotationsUpdated(a) => {
            let Some(ann) = state
                .annotations
                .iter_mut()
                .find(|x| x.id == a.annotation_id)
            else {
                return ReduceOutcome::NoOp;
            };
            if let Some(origin) = &a.origin {
                ann.origin = origin.clone();
            }
            if let Some(resource) = &a.resource {
                ann.resource = resource.clone();
            }
            if a.range.is_some() {
                ann.range = a.range.clone();
            }
            if let Some(resolved) = a.resolved {
                ann.resolved = resolved;
            }
            ReduceOutcome::Applied
        }
        StateAction::AnnotationsRemoved(a) => {
            match state
                .annotations
                .iter()
                .position(|x| x.id == a.annotation_id)
            {
                Some(i) => {
                    state.annotations.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        StateAction::AnnotationsEntrySet(a) => {
            let Some(ann) = state
                .annotations
                .iter_mut()
                .find(|x| x.id == a.annotation_id)
            else {
                return ReduceOutcome::NoOp;
            };
            if let Some(slot) = ann.entries.iter_mut().find(|e| e.id == a.entry.id) {
                *slot = a.entry.clone();
                return ReduceOutcome::Applied;
            }
            ann.entries.push(a.entry.clone());
            ReduceOutcome::Applied
        }
        StateAction::AnnotationsEntryRemoved(a) => {
            let Some(ann) = state
                .annotations
                .iter_mut()
                .find(|x| x.id == a.annotation_id)
            else {
                return ReduceOutcome::NoOp;
            };
            match ann.entries.iter().position(|e| e.id == a.entry_id) {
                Some(j) => {
                    ann.entries.remove(j);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

// ─── Resource-Watch Reducer ────────────────────────────────────────────

/// Go `ApplyActionToResourceWatch`: the state is only the watch descriptor
/// set at subscription time; change events pass through unchanged.
pub fn apply_action_to_resource_watch(
    _state: &mut ResourceWatchState,
    action: &StateAction,
) -> ReduceOutcome {
    match action {
        StateAction::ResourceWatchChanged(_) => ReduceOutcome::NoOp,
        _ => ReduceOutcome::OutOfScope,
    }
}

// ─── Automation Reducers ───────────────────────────────────────────────

/// Go `ApplyActionToAutomation`: applies an action to automation catalogue
/// state.
pub fn apply_action_to_automation(
    state: &mut AutomationState,
    action: &StateAction,
) -> ReduceOutcome {
    match action {
        StateAction::AutomationCreateRequested(_) | StateAction::AutomationUpdateRequested(_) => {
            ReduceOutcome::NoOp
        }
        StateAction::AutomationSet(a) => {
            if let Some(slot) = state
                .entries
                .iter_mut()
                .find(|e| e.resource == a.automation.resource)
            {
                *slot = a.automation.clone();
                return ReduceOutcome::Applied;
            }
            state.entries.push(a.automation.clone());
            ReduceOutcome::Applied
        }
        StateAction::AutomationRemoved(a) => {
            match state.entries.iter().position(|e| e.resource == a.resource) {
                Some(i) => {
                    state.entries.remove(i);
                    ReduceOutcome::Applied
                }
                None => ReduceOutcome::NoOp,
            }
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

/// Go `ApplyActionToAutomationRun`: applies an action to automation-run
/// state.
pub fn apply_action_to_automation_run(
    state: &mut AutomationRunState,
    action: &StateAction,
) -> ReduceOutcome {
    match action {
        StateAction::AutomationRunLifecycleChanged(a) => {
            state.lifecycle = a.lifecycle.clone();
            ReduceOutcome::Applied
        }
        StateAction::AutomationRunSessionSet(a) => {
            if state.sessions.contains(&a.session) {
                return ReduceOutcome::NoOp;
            }
            state.sessions.push(a.session.clone());
            ReduceOutcome::Applied
        }
        StateAction::AutomationRunSessionRemoved(a) => {
            let Some(i) = state.sessions.iter().position(|s| *s == a.session) else {
                return ReduceOutcome::NoOp;
            };
            state.sessions.remove(i);
            if state.primary_session.as_ref() == Some(&a.session) {
                state.primary_session = None;
            }
            ReduceOutcome::Applied
        }
        StateAction::AutomationRunPrimarySessionChanged(a) => {
            state.primary_session = a.primary_session.clone();
            ReduceOutcome::Applied
        }
        StateAction::AutomationRunCancelRequested(_) => ReduceOutcome::NoOp,
        _ => ReduceOutcome::OutOfScope,
    }
}
