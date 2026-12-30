//! Port of `docker-agent/pkg/tui/attention.go`: per-tab attention prompts
//! (tool confirmations, elicitations, max-iterations) parked while their
//! tab is hidden and replayed in FIFO order once it becomes active.

use std::sync::Arc;

use ruagent_runtime::runtime::event::Event;

use crate::components::transcript::with_tool_renderers;
use crate::core::cmd_handler;
use crate::dialog::common::dialog::{Dialog, OpenDialogMsg};
use crate::dialog::new_attention_dialog;
use crate::dialog::toolconfirmation::ConfirmationSessionState;
use crate::messages::{BellMsg, StreamCancelledMsg};
use crate::tea::{self, Cmd, Msg};

use super::model::AppModel;

/// A dialog whose prompt was parked with its tab (Go `attentionDialogs`
/// entry). Go keys the map by the event pointer; the boxed message keeps
/// its heap address across moves, so the address is the key here.
pub(crate) struct ParkedAttention {
    pub(crate) key: usize,
    pub(crate) event: Option<Event>,
    pub(crate) dialog: Box<dyn Dialog>,
}

/// Identity of a boxed message (Go compares event pointers).
pub(crate) fn msg_key(msg: &Msg) -> usize {
    (&**msg as *const (dyn std::any::Any + Send)).cast::<()>() as usize
}

/// Go `isTabStateEvent`.
pub(crate) fn is_tab_state_event(msg: &Msg) -> bool {
    msg.is::<Event>() || msg.is::<StreamCancelledMsg>()
}

impl AppModel {
    /// Go `applyTabEvent`: runs only in update, where visibility and event
    /// order are authoritative.
    pub(crate) fn apply_tab_event(&mut self, tab_id: &str, msg: &Msg) -> Cmd {
        if !is_tab_state_event(msg) {
            return Cmd::none();
        }
        let active = tab_id == self.active_tab_id;
        let program_status = self.program_status.is_some();
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Cmd::none();
        };
        let Some(state) = tab.state.clone() else {
            return Cmd::none();
        };
        if program_status {
            if let Some(ev) = msg
                .downcast_ref::<Event>()
                .and_then(super::program_status::to_session_event)
            {
                tab.program_status
                    .lock()
                    .unwrap()
                    .apply(&state.session_id(), ev);
            }
        }
        let (changed, bell) = state.apply(msg, active);
        tab.attention_dialogs.retain(|parked| {
            !parked
                .event
                .as_ref()
                .is_some_and(|ev| state.retires_attention(msg, &tea::msg(ev.clone())))
        });
        if active {
            let _ = self
                .dialog_mgr
                .take_background_dialogs(&|event| state.retires_attention(msg, event));
        }
        let mut cmds = Vec::new();
        if changed {
            cmds.push(self.refresh_tabs());
        }
        if bell {
            cmds.push(cmd_handler(BellMsg));
        }
        tea::batch(cmds)
    }

    /// Go `refreshTabs`.
    pub(crate) fn refresh_tabs(&mut self) -> Cmd {
        let previous = self.tab_bar.height();
        self.sync_tabs();
        if previous != self.tab_bar.height() {
            return self.resize_all();
        }
        Cmd::none()
    }

    /// Go `syncTabs`.
    pub(crate) fn sync_tabs(&mut self) {
        let (tabs, active) = self.supervisor.get_tabs();
        self.tab_bar.set_tabs(tabs, active);
        self.status_bar
            .set_show_new_tab(self.tab_bar.height() == 0 && self.supervisor.spawner().is_some());
    }

    /// Go `replayPendingEvent`: consumes prompts only as they are opened,
    /// synchronously and in FIFO order.
    pub(crate) fn replay_pending_event(&mut self, tab_id: &str) -> Cmd {
        if tab_id != self.active_tab_id || self.supervisor.get_runner(tab_id).is_none() {
            return Cmd::none();
        }
        let ctx = self.ctx();
        let ar = Arc::clone(&self.ar);
        let renderers = Arc::clone(&self.tool_renderers);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Cmd::none();
        };
        let Some(state) = tab.state.clone() else {
            return Cmd::none();
        };
        let mut opens = Vec::new();
        while let Some(event) = state.consume() {
            let key = msg_key(&event);
            let parked = tab
                .attention_dialogs
                .iter()
                .position(|p| p.key == key)
                .map(|i| tab.attention_dialogs.remove(i).dialog);
            let model = parked.or_else(|| {
                let ev = event.downcast_ref::<Event>()?;
                let responder = tab.app.elicitation_responder();
                let session_state: Arc<dyn ConfirmationSessionState> =
                    Arc::clone(&tab.session_state) as Arc<dyn ConfirmationSessionState>;
                new_attention_dialog(
                    &ctx,
                    Arc::clone(&ar),
                    responder,
                    Some(session_state),
                    ev,
                    vec![with_tool_renderers(Arc::clone(&renderers))],
                )
            });
            if let Some(model) = model {
                opens.push(OpenDialogMsg {
                    model,
                    originating_event: Some(event),
                });
            }
        }
        tab.attention_dialogs.clear();
        let cmds: Vec<Cmd> = opens
            .into_iter()
            .map(|open| self.dialog_mgr.update(tea::msg(open)))
            .collect();
        tea::batch(cmds)
    }

    /// Go `parkAttention`: removes the whole attention stack before the
    /// incoming tab can open its prompts.
    pub(crate) fn park_attention(&mut self, tab_id: &str) {
        let opened = self.dialog_mgr.take_background_dialogs(&|_| true);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        let Some(state) = tab.state.clone() else {
            return;
        };
        for entry in opened.into_iter().rev() {
            let Some(event) = entry.originating_event else {
                continue;
            };
            let key = msg_key(&event);
            let ev = event.downcast_ref::<Event>().cloned();
            state.prepend(event);
            tab.attention_dialogs.push(ParkedAttention {
                key,
                event: ev,
                dialog: entry.model,
            });
        }
    }

    /// Go `retireAttention`.
    pub(crate) fn retire_attention(&mut self, tab_id: &str) {
        let active = tab_id == self.active_tab_id;
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            *tab.program_status.lock().unwrap() = Default::default();
            if let Some(state) = &tab.state {
                state.clear_attention();
            }
            tab.attention_dialogs.clear();
        }
        if active {
            let _ = self.dialog_mgr.take_background_dialogs(&|_| true);
        }
    }

    /// Go `preparePageReplacement`: rotate before the app emits startup
    /// events for its replacement conversation.
    pub(crate) fn prepare_page_replacement(&mut self, tab_id: &str) {
        self.supervisor.retire_page(tab_id);
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.pending_usage = None;
        }
        self.retire_attention(tab_id);
    }
}
