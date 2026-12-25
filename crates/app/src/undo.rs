//! Port of docker-agent `pkg/app/undo.go` (/undo, /snapshots, /reset).
//!
//! This module keeps the pure error/result plumbing so it compiles and
//! tests independently of the App type. The App-facing surface
//! (`SnapshotsEnabled`, `UndoLastSnapshot`, `ListSnapshots`,
//! `ResetSnapshot`, `snapshotCwd`) lands as `impl App` blocks in `app.rs`
//! once the App type exists (ledger: docs/port/app.md; the Go test cases
//! live in `app_test.go`).

use std::sync::Arc;

use anyhow::{anyhow, Result};
use ruagent_hooks::builtins::SnapshotController;

/// Go `ErrNothingToUndo`.
pub const ERR_NOTHING_TO_UNDO: &str = "nothing to undo";

/// Go `UndoSnapshotResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UndoSnapshotResult {
    pub restored_files: usize,
}

/// Go `snapshotResult`: adapts the `(files, ok, err)` tuple into the
/// UndoSnapshotResult / ErrNothingToUndo shape callers expect.
pub fn snapshot_result(result: Result<(usize, bool)>) -> Result<UndoSnapshotResult> {
    let (files, ok) = result.map_err(|e| anyhow!("restoring snapshot: {e}"))?;
    if !ok {
        return Err(anyhow!(ERR_NOTHING_TO_UNDO));
    }
    Ok(UndoSnapshotResult {
        restored_files: files,
    })
}

/// Test seam: keep the Arc type name visible for mock controllers.
pub type SharedSnapshotController = Arc<dyn SnapshotController>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_result_ok_reports_file_count() {
        let result = snapshot_result(Ok((3, true))).unwrap();
        assert_eq!(result.restored_files, 3);
    }

    #[test]
    fn snapshot_result_not_ok_is_nothing_to_undo() {
        let err = snapshot_result(Ok((0, false))).unwrap_err();
        assert_eq!(err.to_string(), ERR_NOTHING_TO_UNDO);
    }

    #[test]
    fn snapshot_result_error_is_wrapped() {
        let err = snapshot_result(Err(anyhow!("disk on fire"))).unwrap_err();
        assert_eq!(err.to_string(), "restoring snapshot: disk on fire");
    }
}