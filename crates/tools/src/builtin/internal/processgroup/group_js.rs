//! Port of `group_js.go`: js/wasm has no process groups.

use std::io;

use tokio::process::{Child, Command};

#[derive(Debug, Default)]
pub struct Group;

/// Go returns a nil `SysProcAttr` on js/wasm.
pub fn configure(_cmd: &mut Command) {}

pub(super) fn attach(_child: &Child) -> io::Result<Group> {
    Ok(Group)
}

pub fn terminate(_pid: u32, _group: Option<&Group>, _force: bool) -> io::Result<()> {
    Err(io::Error::other(
        "process termination not supported on js/wasm",
    ))
}

impl Group {
    pub fn release(&self) {}

    pub fn close(&self) -> bool {
        false
    }
}
