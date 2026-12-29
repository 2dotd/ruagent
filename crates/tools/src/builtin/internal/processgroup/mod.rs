//! Port of `docker-agent/pkg/tools/builtin/internal/processgroup`
//! (`group.go`, `group_unix.go`, `group_windows.go`): manages subprocesses
//! for the shell and background job tools.
//!
//! Deviations from Go:
//! - signals are sent by shelling out to `kill`/`taskkill` (as the shell and
//!   background job ports already do) instead of raw syscalls, so the crate
//!   needs no `libc`/`windows-sys` dependency
//! - Windows job objects are not ported: [`Group::release`] and
//!   [`Group::close`] are no-ops and termination uses `taskkill /T /F`, so the
//!   two Windows-only Go tests have no counterpart

#[cfg(unix)]
#[path = "group_unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "group_windows.rs"]
mod platform;

pub use platform::{configure, terminate, Group};

use std::io;
use std::time::Duration;

use tokio::process::Child;

/// Takes ownership of a started child, reaping it if setup fails (`Attach`).
/// Release a finished shell or close a background job at shutdown.
pub async fn attach(child: &mut Child) -> io::Result<Group> {
    match platform::attach(child) {
        Ok(group) => Ok(group),
        Err(e) => {
            reap_spawned_child(child).await;
            Err(e)
        }
    }
}

/// Go `reapSpawnedChild`: terminate the group, then wait up to 2s before
/// force-killing so a failed setup never leaves a zombie behind.
async fn reap_spawned_child(child: &mut Child) {
    let Some(pid) = child.id() else {
        // Already reaped.
        return;
    };
    let _ = terminate(pid, None, false);

    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

#[cfg(test)]
#[path = "group_test.rs"]
mod group_test;
