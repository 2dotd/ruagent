//! Port of `docker-agent/pkg/tui/dispatch.go` plus `handleRoutedMsg` of
//! `tui.go`.

use std::sync::Arc;

use ruagent_runtime::runtime::event::Event;

use crate::messages::{RestorePendingMessagesMsg, RoutedMsg};
use crate::page::chat::{Effects, GlobalMsg};
use crate::tea::{self, Cmd, Model as _, Msg};

use super::model::{apply_pause_event, AppModel};

impl AppModel {
    /// Go `handleRoutedMsg`: the active session goes through the full
    /// update; background sessions accumulate in their own page.
    pub(crate) fn handle_routed_msg(&mut self, routed: RoutedMsg) -> Cmd {
        if let Some(valid) = &routed.valid {
            if !valid() {
                return Cmd::none();
            }
        }
        let runner = self.supervisor.get_runner(&routed.session_id);
        if let Some(scope) = &routed.scope {
            let current = runner
                .as_ref()
                .map(|r| Arc::clone(&r.lock().unwrap().scope));
            if !current.is_some_and(|c| Arc::ptr_eq(&c, scope)) {
                return Cmd::none();
            }
        }
        if let Some(tab) = self.tabs.get(&routed.session_id) {
            if !tab.app.is_current_operation(&routed.inner) {
                return Cmd::none();
            }
        }
        if routed.session_id == self.supervisor.active_id() {
            return self.update(routed.inner);
        }

        let tab_id = routed.session_id;
        let inner = match routed.inner.downcast::<RestorePendingMessagesMsg>() {
            Ok(restore) => return self.restore_pending_draft(&tab_id, *restore),
            Err(m) => m,
        };
        let state_cmd = self.apply_tab_event(&tab_id, &inner);
        let Some(tab) = self.tabs.get_mut(&tab_id) else {
            return state_cmd;
        };
        if tab.pending_restore.is_some() {
            // Usage that arrives before the page mounts is replayed on switch.
            if let Some(Event::TokenUsage { .. }) = inner.downcast_ref::<Event>() {
                tab.pending_usage = Some(inner);
            }
            return state_cmd;
        }
        if let Some(ev) = inner.downcast_ref::<Event>() {
            let ss = &tab.session_state;
            // Background lifecycle and usage do not change the selected agent.
            match ev {
                Event::TokenUsage { .. }
                | Event::EvaluationUsage { .. }
                | Event::BackgroundAgentStatus { .. } => {}
                Event::TeamInfo {
                    available_agents,
                    current_agent,
                    ..
                } => {
                    ss.set_available_agents(available_agents.clone());
                    if !current_agent.is_empty() {
                        ss.set_current_agent_name(current_agent.clone());
                    }
                }
                Event::AgentInfo { model, .. } => {
                    let agent_name = ev.agent_name();
                    if !agent_name.is_empty() {
                        ss.set_current_agent_name(agent_name);
                    }
                    tab.app.track_current_agent_model(model);
                }
                other => {
                    let name = other.agent_name();
                    if !name.is_empty() {
                        ss.set_current_agent_name(name);
                    }
                }
            }
            apply_pause_event(ss, ev);
        }
        let is_plan_change = matches!(
            inner.downcast_ref::<Event>(),
            Some(Event::PlanChanged { .. })
        );
        let effects = tab.chat_page.update_effects(inner);
        let mut cmd = self.dispatch_effects(effects, false);
        // Shared plan mutations refresh visible sidebars and dialogs.
        if is_plan_change && self.plan_data_visible() {
            cmd = tea::batch(vec![cmd, self.plan_refresh_cmd(false)]);
        }
        tea::batch(vec![state_cmd, cmd])
    }

    /// Go `updateChatCmd`.
    pub(crate) fn update_active_tab(&mut self, msg: Msg) -> Cmd {
        let Some(tab) = self.tabs.get_mut(&self.active_tab_id) else {
            return Cmd::none();
        };
        let effects = tab.chat_page.update_effects(msg);
        let cmd = self.dispatch_effects(effects, true);
        self.sync_context_bar();
        cmd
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

    /// Go `Effects.Cmd(visible)`.
    pub(crate) fn dispatch_effects(&mut self, effects: Effects, is_visible: bool) -> Cmd {
        let mut cmds = Vec::new();
        if let Some(fut) = effects.immediate.0 {
            cmds.push(Cmd(Some(fut)));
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

    /// Go `case chat.GlobalMsg`: only the page and application that emitted
    /// it may apply its effect.
    pub(crate) fn handle_global_msg(&mut self, g: GlobalMsg) -> Cmd {
        let Some(tab) = self.tabs.get(&g.tab_id) else {
            return Cmd::none();
        };
        if let Some(app) = &g.application {
            let current = Arc::clone(&tab.app).as_chat_app();
            if !std::ptr::eq(
                Arc::as_ptr(app) as *const (),
                Arc::as_ptr(&current) as *const (),
            ) {
                return Cmd::none();
            }
        }
        // The page's route scope rotates with page replacement; the app
        // check covers the cross-application case.
        self.update(g.inner)
    }
}
