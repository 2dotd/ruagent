//! Port of `docker-agent/pkg/tui/dialog/internal/testutil/commands.go`.

use crate::tea::{BatchMsg, Cmd, Msg, SequenceMsg};

/// Runs a command to completion (Go's calling the `tea.Cmd` function).
pub fn run_cmd(cmd: Cmd) -> Option<Msg> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(cmd.run())
}

/// Runs a command and recursively expands batch and sequence messages.
pub fn collect_msgs(cmd: Cmd) -> Vec<Msg> {
    if cmd.is_none() {
        return Vec::new();
    }
    let Some(msg) = run_cmd(cmd) else {
        return Vec::new();
    };
    if msg.is::<BatchMsg>() {
        let batch = msg.downcast::<BatchMsg>().unwrap();
        let mut out = Vec::new();
        for inner in batch.0 {
            out.extend(collect_msgs(inner));
        }
        return out;
    }
    if msg.is::<SequenceMsg>() {
        let seq = msg.downcast::<SequenceMsg>().unwrap();
        let mut out = Vec::new();
        for inner in seq.0 {
            out.extend(collect_msgs(inner));
        }
        return out;
    }
    vec![msg]
}

pub fn find_msg<T: Clone + 'static>(msgs: &[Msg]) -> Option<T> {
    msgs.iter().find_map(|m| m.downcast_ref::<T>().cloned())
}

pub fn has_msg<T: 'static>(msgs: &[Msg]) -> bool {
    msgs.iter().any(|m| m.is::<T>())
}

/// Runs the outer command and returns the unrun commands of its sequence.
pub fn sequence_commands(cmd: Cmd) -> Vec<Cmd> {
    assert!(!cmd.is_none(), "expected a sequence, got nil command");
    let msg = run_cmd(cmd).expect("expected a sequence, got no message");
    assert!(msg.is::<SequenceMsg>(), "expected tea.Sequence");
    let seq = msg.downcast::<SequenceMsg>().unwrap();
    seq.0
}
