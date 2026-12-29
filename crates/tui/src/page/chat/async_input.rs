//! Port of `docker-agent/pkg/tui/page/chat/async_input.go`.

use std::sync::{Arc, Mutex};

use ruagent_core::context::Context;
use ruagent_runtime::runtime::QueuedMessage;

use crate::messages::RoutedMsg;
use crate::tea::{self, Msg};

use super::app::ChatApp;

#[derive(Debug, Clone)]
struct TrackedPending {
    msg: QueuedMessage,
    follow_up: bool,
}

/// Owns the lifetime of asynchronous input commands started by a chat page
/// (`inputScope`). Cleanup cancels its context and rolls back any accepted
/// queue entry that has not yet been acknowledged back on the UI loop.
pub(crate) struct InputScope {
    pub(crate) ctx: Context,
    app: Option<Arc<dyn ChatApp>>,
    pending: Mutex<HashMapEntry>,
}

impl std::fmt::Debug for InputScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputScope").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct HashMapEntry {
    entries: std::collections::HashMap<String, TrackedPending>,
}

impl InputScope {
    pub(crate) fn new(parent: &Context, app: Option<Arc<dyn ChatApp>>) -> Arc<Self> {
        Arc::new(Self {
            ctx: parent.child(),
            app,
            pending: Mutex::new(HashMapEntry::default()),
        })
    }

    pub(crate) fn track(&self, msg: QueuedMessage, follow_up: bool) -> bool {
        let mut guard = self.pending.lock().unwrap();
        if self.ctx.is_cancelled() {
            drop(guard);
            if let Some(app) = &self.app {
                let _ = app.cancel_pending_message(&self.ctx, &msg, follow_up);
            }
            return false;
        }
        guard
            .entries
            .insert(msg.id.clone(), TrackedPending { msg, follow_up });
        true
    }

    pub(crate) fn complete(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        self.pending.lock().unwrap().entries.remove(id);
    }

    pub(crate) fn close(&self) {
        self.ctx.cancel.cancel();
        let pending: Vec<TrackedPending> = {
            let mut guard = self.pending.lock().unwrap();
            guard.entries.drain().map(|(_, v)| v).collect()
        };
        if pending.is_empty() {
            return;
        }
        let Some(app) = &self.app else {
            return;
        };
        let cancel_ctx = Context::background();
        for item in pending {
            let _ = app.cancel_pending_message(&cancel_ctx, &item.msg, item.follow_up);
        }
    }
}

pub(crate) fn route_input_result<T: Send + 'static>(routing_id: &str, msg: T) -> Msg {
    if routing_id.is_empty() {
        return tea::msg(msg);
    }
    tea::msg(RoutedMsg {
        session_id: routing_id.to_string(),
        inner: tea::msg(msg),
        valid: None,
        scope: None,
    })
}
