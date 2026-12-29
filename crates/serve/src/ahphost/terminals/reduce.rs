//! Port of the AHP Go client's terminal reducer (`ahp/reducers.go`
//! `ApplyActionToTerminal` + `appendTerminalData`, agent-host-protocol
//! v1.1.0). It lives here until the `reduce/` slice ports the SDK's
//! reducers; that slice should take it over unchanged.

use crate::ahphost::protocol::ReduceOutcome;
use crate::ahphost::types::{
    StateAction, TerminalCommandPart, TerminalContentPart, TerminalExitedLifecycleState,
    TerminalLifecycleState, TerminalLifecycleStatus, TerminalState, TerminalUnclassifiedPart,
};

/// Go `ahp.ApplyActionToTerminal`: applies action to state in place.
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
                if let TerminalContentPart::Command(c) = part {
                    if c.command_id == a.command_id {
                        c.is_complete = true;
                        c.exit_code = a.exit_code;
                        c.duration_ms = a.duration_ms;
                        return ReduceOutcome::Applied;
                    }
                }
            }
            ReduceOutcome::NoOp
        }
        _ => ReduceOutcome::OutOfScope,
    }
}

/// Go `appendTerminalData`: output continues the running command, or the
/// trailing unclassified part, else starts a new one.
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
