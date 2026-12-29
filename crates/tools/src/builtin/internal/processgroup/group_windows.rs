//! Port of `group_windows.go`. Job objects are not ported (see the module
//! docs); termination ends the process tree with `taskkill`.

use std::io;

use tokio::process::{Child, Command};

#[derive(Debug, Default)]
pub struct Group;

/// Go returns a nil `SysProcAttr` on Windows.
pub fn configure(_cmd: &mut Command) {}

pub(super) fn attach(_child: &Child) -> io::Result<Group> {
    Ok(Group)
}

/// Ends the process tree rooted at `pid` (`Terminate`).
pub fn terminate(pid: u32, _group: Option<&Group>, _force: bool) -> io::Result<()> {
    std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|_| ())
}

impl Group {
    /// Go lets detached descendants survive by clearing the job limits.
    pub fn release(&self) {}

    /// Go closes the retained job handle, killing remaining members.
    pub fn close(&self) -> bool {
        false
    }
}
