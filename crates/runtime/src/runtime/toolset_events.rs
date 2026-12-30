//! Port of docker-agent `pkg/runtime/toolset_events.go` (tools-changed
//! subscriptions) and the runtime.go sinks for detached work
//! (`OnToolsChanged`, `emitToolsChanged`, `OnBackgroundEvent`,
//! `OnBackgroundEventWithContext`, `emitBackgroundEvent`).
//!
//! Deviation: RAG event forwarding (`subscribeToolsetEvents`) waits for the
//! RAG toolsets (wave-3 rag crate).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use ruagent_core::Context;
use ruagent_tools::builtin::plan::{Change, ChangeCallback, ChangeNotifier};
use ruagent_tools::capabilities::{ChangeSubscriber, Unsubscribe};

use super::ContextSinkHandler;
use super::event::{AgentContext, Event, EventSink};
use super::local::LocalRuntime;
use crate::session::SharedSession;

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

    /// Go `subscribePlanChanges`: forwards every plan change of the
    /// session's and the team's plan toolsets as a PlanChanged event while
    /// the stream runs. Each notifier is subscribed once even when several
    /// agents share it. Callers release the returned subscriptions before
    /// the stream's events end.
    pub(crate) fn subscribe_plan_changes(
        &self,
        sess: &SharedSession,
        events: &EventSink,
    ) -> Vec<Unsubscribe> {
        // The callback fires from another session's tool call: never block.
        let sink = events.non_blocking();
        let forward: ChangeCallback = Arc::new(move |c: &Change| {
            sink.emit(Event::PlanChanged {
                ctx: AgentContext::new(""),
                scope: "shared".into(),
                name: c.name.clone(),
                action: c.action.into(),
                version: c.revision,
            });
        });
        let mut toolsets = sess.read().unwrap().extra_tool_sets.0.clone();
        for name in self.team().agent_names() {
            if let Ok(a) = self.team().agent(&name) {
                toolsets.extend(a.tool_sets());
            }
        }
        let mut seen = HashSet::new();
        let mut unsubs = Vec::new();
        for ts in &toolsets {
            for notifier in ruagent_tools::graph::find_all::<dyn ChangeNotifier>(ts) {
                if !seen.insert(pointer_identity(&notifier)) {
                    continue;
                }
                unsubs.push(notifier.subscribe_changes(Some(forward.clone())));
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

/// Go `pointerIdentity`: the address behind a shared capability, so the
/// same toolset reached through several agents is subscribed once.
fn pointer_identity<T: ?Sized>(v: &Arc<T>) -> usize {
    Arc::as_ptr(v).cast::<()>() as usize
}
