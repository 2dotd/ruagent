//! Port of docker-agent `pkg/runtime/toolset_events.go` (tools-changed
//! subscriptions) and the runtime.go sinks for detached work
//! (`OnToolsChanged`, `emitToolsChanged`, `OnBackgroundEvent`,
//! `OnBackgroundEventWithContext`, `emitBackgroundEvent`).
//!
//! Deviation: RAG event forwarding (`subscribeToolsetEvents`) waits for the
//! RAG toolsets (wave-3 rag crate).

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ruagent_core::Context;
use ruagent_tools::capabilities::{ChangeSubscriber, Unsubscribe};

use super::ContextSinkHandler;
use super::event::Event;
use super::local::LocalRuntime;

/// Go `toolsChangedTimeout`.
pub const TOOLS_CHANGED_TIMEOUT: Duration = Duration::from_secs(10);

type PlainHandler = Arc<dyn Fn(Event) + Send + Sync>;

/// Go `onToolsChanged` + `toolsChangedUnsubs`, and `onBackgroundEvent` +
/// `onBackgroundContext` on `LocalRuntime`.
#[derive(Default)]
pub(crate) struct RuntimeSinks {
    tools_changed: Mutex<ToolsChanged>,
    background: RwLock<Background>,
}

#[derive(Default)]
struct ToolsChanged {
    handler: Option<PlainHandler>,
    unsubs: Vec<Unsubscribe>,
}

#[derive(Default)]
struct Background {
    plain: Option<PlainHandler>,
    contextual: Option<ContextSinkHandler>,
}

impl LocalRuntime {
    /// Go `OnToolsChanged`: replaces the handler and re-subscribes; the
    /// previous subscriptions are released outside the lock.
    pub(crate) fn set_tools_changed_handler(&self, handler: Option<PlainHandler>) {
        let previous = {
            let mut tc = self.inner.sinks.tools_changed.lock().unwrap();
            let previous = std::mem::take(&mut tc.unsubs);
            if handler.is_some() {
                tc.unsubs = self.subscribe_tools_changed();
            }
            tc.handler = handler;
            previous
        };
        for unsub in previous {
            unsub();
        }
    }

    /// Go `subscribeToolsChanged`: this runtime's own subscriptions on every
    /// team toolset that reports tool-list changes.
    fn subscribe_tools_changed(&self) -> Vec<Unsubscribe> {
        let mut unsubs = Vec::new();
        for name in self.team().agent_names() {
            let Ok(a) = self.team().agent(&name) else {
                continue;
            };
            for ts in a.tool_sets() {
                for sub in ruagent_tools::graph::find_all::<dyn ChangeSubscriber>(&ts) {
                    let rt = self.clone();
                    unsubs.push(sub.subscribe_tools_changed(Arc::new(move || {
                        let rt = rt.clone();
                        // Handlers must not block: re-list on the runtime.
                        if let Ok(h) = tokio::runtime::Handle::try_current() {
                            h.spawn(async move { rt.emit_tools_changed().await });
                        }
                    })));
                }
            }
        }
        unsubs
    }

    /// Go `emitToolsChanged`: re-reads the current agent's tools and pushes
    /// a ToolsetInfo event.
    pub(crate) async fn emit_tools_changed(&self) {
        let handler = self
            .inner
            .sinks
            .tools_changed
            .lock()
            .unwrap()
            .handler
            .clone();
        let Some(handler) = handler else {
            return;
        };
        let ctx = Context::background();
        let a = self.current_agent();
        let Ok(Ok(tools)) =
            tokio::time::timeout(TOOLS_CHANGED_TIMEOUT, a.started_tools(&ctx)).await
        else {
            return;
        };
        handler(Event::toolset_info(
            tools.len(),
            false,
            &self.current_name(),
        ));
    }

    /// Go `OnBackgroundEvent`.
    pub(crate) fn set_background_event_handler(&self, handler: Option<PlainHandler>) {
        let mut b = self.inner.sinks.background.write().unwrap();
        b.plain = handler;
        b.contextual = None;
    }

    /// Go `OnBackgroundEventWithContext`.
    pub(crate) fn set_background_event_context_handler(&self, handler: Option<ContextSinkHandler>) {
        let mut b = self.inner.sinks.background.write().unwrap();
        b.contextual = handler;
        b.plain = None;
    }

    /// Go `emitBackgroundEvent`: forwards detached work's events.
    pub(crate) fn emit_background_event(&self, ctx: &Context, event: Event) {
        let (plain, contextual) = {
            let b = self.inner.sinks.background.read().unwrap();
            (b.plain.clone(), b.contextual.clone())
        };
        if let Some(h) = contextual {
            h(ctx, event);
        } else if let Some(h) = plain {
            h(event);
        }
    }
}
