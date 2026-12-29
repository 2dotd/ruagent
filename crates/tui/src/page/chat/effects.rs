//! Port of `docker-agent/pkg/tui/page/chat/effects.go`.

use std::sync::Arc;

use crate::messages::RouteScope;
use crate::tea::{batch, Cmd, Msg};

use super::app::ChatApp;

/// Splits update commands by tab-host ownership (`Effects`).
#[derive(Default)]
pub struct Effects {
    pub immediate: Cmd,
    pub local: Cmd,
    pub visible: Cmd,
    pub global: Cmd,
}

impl Effects {
    /// Combines the effect slots for callers that execute commands
    /// unconditionally (`Cmd(dispatchHidden)`).
    pub fn cmd(self, dispatch_hidden: bool) -> Cmd {
        if dispatch_hidden {
            return batch(vec![self.immediate, self.local, self.visible, self.global]);
        }
        batch(vec![self.immediate, self.local, self.global])
    }
}

/// Identifies a tab-independent command emitted by a background tab (`GlobalMsg`).
pub struct GlobalMsg {
    pub tab_id: String,
    pub origin: Option<Arc<RouteScope>>,
    pub application: Option<Arc<dyn ChatApp>>,
    pub inner: Msg,
}

pub(crate) fn append_cmd(slot: &mut Cmd, cmd: Cmd) {
    if cmd.is_none() {
        return;
    }
    let prev = std::mem::take(slot);
    if prev.is_none() {
        *slot = cmd;
    } else {
        *slot = batch(vec![prev, cmd]);
    }
}
