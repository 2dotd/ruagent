//! Port of `group_unix.go`.

use std::io;

use tokio::process::{Child, Command};

/// Unix process groups need no per-child state (`Group`).
#[derive(Debug, Default)]
pub struct Group;

/// Puts the child in its own process group so the whole tree can be
/// signalled (`SysProcAttr`: `Setpgid: true`).
pub fn configure(cmd: &mut Command) {
    cmd.process_group(0);
}

pub(super) fn attach(_child: &Child) -> io::Result<Group> {
    Ok(Group)
}

/// Sends SIGTERM (or SIGKILL when `force`) to the process group led by `pid`
/// (`Terminate`).
pub fn terminate(pid: u32, _group: Option<&Group>, force: bool) -> io::Result<()> {
    let signal = if force { "-KILL" } else { "-TERM" };
    let target = format!("-{pid}");
    let status = std::process::Command::new("kill")
        .args([signal, &target])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "kill {signal} {target}: {status}"
        )))
    }
}

impl Group {
    /// No-op on Unix (`Release`).
    pub fn release(&self) {}

    /// No-op on Unix; reports whether a retained job was closed (`Close`).
    pub fn close(&self) -> bool {
        false
    }
}
