//! Port of `docker-agent/pkg/tui/dispatch.go`.

use crate::messages::{RoutedMsg, TabsUpdatedMsg};
use crate::page::chat::{Effects, GlobalMsg};
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

impl AppModel {
    pub(crate) fn handle_routed_msg(&mut self, routed: RoutedMsg) -> Cmd {
        if let Some(valid) = &routed.valid {
            if !valid() {
                return Cmd::none();
            }
        }
        let target_id = routed.session_id.clone();
        if target_id == self.active_tab_id {
            return self.update_active_tab(routed.inner);
        }
        self.update_hidden_tab(&target_id, routed.inner)
    }

    pub(crate) fn update_active_tab(&mut self, msg: Msg) -> Cmd {
        if let Some(tab) = self.tabs.get(&self.active_tab_id) {
            if let Some(st) = &tab.state {
                let _ = st.apply(&msg, true);
            }
        }
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        let effects = tab.chat_page.update_effects(msg);
        let cmd = self.dispatch_effects(effects, true);
        self.sync_context_bar();
        cmd
    }

    pub(crate) fn update_hidden_tab(&mut self, tab_id: &str, msg: Msg) -> Cmd {
        if let Some(tab) = self.tabs.get(tab_id) {
            if let Some(st) = &tab.state {
                let _ = st.apply(&msg, false);
            }
        }
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Cmd::none();
        };
        let effects = tab.chat_page.update_effects(msg);
        self.dispatch_effects(effects, false)
    }

    /// Go `updateAllChatsCmd`: delivers a fresh `make()` message to every
    /// tab's chat page; only the active tab's visible effects run.
    pub(crate) fn update_all_chats_cmd(&mut self, make: impl Fn() -> Msg) -> Cmd {
        let ids: Vec<String> = self.tabs.keys().cloned().collect();
        let mut cmds = Vec::with_capacity(ids.len());
        for id in ids {
            let visible = id == self.active_tab_id;
            let Some(tab) = self.tabs.get_mut(&id) else {
                continue;
            };
            let effects = tab.chat_page.update_effects(make());
            cmds.push(self.dispatch_effects(effects, visible));
        }
        tea::batch(cmds)
    }

    pub(crate) fn dispatch_effects(&mut self, effects: Effects, is_visible: bool) -> Cmd {
        let mut cmds = Vec::new();
        if !effects.immediate.is_none() {
            if let Some(fut) = effects.immediate.0 {
                // Execute synchronous immediate action if ready, or run as cmd.
                cmds.push(Cmd(Some(fut)));
            }
        }
        if !effects.local.is_none() {
            cmds.push(effects.local);
        }
        if is_visible && !effects.visible.is_none() {
            cmds.push(effects.visible);
        }
        if !effects.global.is_none() {
            cmds.push(effects.global);
        }
        tea::batch(cmds)
    }

    pub(crate) fn handle_global_msg(&mut self, g: GlobalMsg) -> Cmd {
        let is_active = g.tab_id == self.active_tab_id;
        if is_active {
            return self.update_active_tab(g.inner);
        }
        self.update_hidden_tab(&g.tab_id, g.inner)
    }

    pub(crate) fn handle_tabs_updated(&mut self, msg: TabsUpdatedMsg) -> Cmd {
        self.tab_bar.set_tabs(msg.tabs, msg.active_idx);
        Cmd::none()
    }
}
