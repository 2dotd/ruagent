//! Shared test doubles mirroring the Go chatserver test helpers:
//! `stubRunner` (agent_test.go) and the runner-recording shape used by
//! cancellation_test.go.
//!
//! Deviation (ledger): Go's `RunStream` calls `onRun` synchronously and can
//! block the handler goroutine (lifecycle tests rely on that). The Rust
//! port runs `onRun` on a spawned `std::thread` and pushes the (possibly
//! rewritten) events onto an unbounded channel — observably identical for
//! the handlers (they drain the channel) but it never blocks an async
//! worker thread, so single-threaded tokio tests cannot deadlock.

use std::sync::{Arc, Mutex};

use ruagent_core::{Context, Error, Result};
use ruagent_runtime::runtime::{ElicitationAction, Event, ResumeRequest};
use ruagent_runtime::session::SharedSession;
use tokio::sync::mpsc;

use crate::chatserver::runtime_pool::RuntimeRunner;

/// Go `stubRunner`.
#[derive(Clone, Default)]
pub(crate) struct StubRunner(pub Arc<StubInner>);

/// Go `onRun func(context.Context, *session.Session)` (factored out: the
/// inline trait-object type trips `clippy::type_complexity`).
type OnRun = dyn Fn(&Context, &SharedSession) + Send + Sync;
/// Go `asyncCancellationRunner`'s `run` override (see [`StubInner::run_hook`]).
type RunHook = dyn Fn(&Context, SharedSession, mpsc::UnboundedSender<Event>) + Send + Sync;

#[derive(Default)]
pub(crate) struct StubInner {
    /// Events `run_stream` emits (after `on_run` may have rewritten them).
    pub events: Mutex<Vec<Event>>,
    /// Go `onRun func(context.Context, *session.Session)`.
    pub on_run: Mutex<Option<Arc<OnRun>>>,
    /// Go `resumes []runtime.ResumeRequest`.
    pub resumes: Mutex<Vec<ResumeRequest>>,
    /// Go `elicitationReply`.
    pub elicitation_action: Mutex<Option<ElicitationAction>>,
    /// Go `elicitationIDs`.
    pub elicitation_ids: Mutex<Vec<String>>,
    /// Go `elicitationData`.
    pub elicitation_data: Mutex<Option<serde_json::Map<String, serde_json::Value>>>,
    /// Go `elicitationErr error` — stored as a message; `Error` is not
    /// `Clone` and tests only assert on the text.
    pub elicitation_err: Mutex<Option<String>>,
    /// Go `asyncCancellationRunner`'s `run` override: a custom run body
    /// receiving the request context, the session, and the event sender
    /// (dropping the sender closes the stream). When set it replaces the
    /// default on_run + scripted-events behaviour.
    pub run_hook: Mutex<Option<Arc<RunHook>>>,
}

impl StubRunner {
    /// Go: `runner.onRun = func(...) {...}`.
    pub fn set_on_run(&self, f: impl Fn(&Context, &SharedSession) + Send + Sync + 'static) {
        *self.0.on_run.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }

    /// Script the events for the next run.
    pub fn set_events(&self, events: Vec<Event>) {
        *self.0.events.lock().unwrap_or_else(|e| e.into_inner()) = events;
    }
}

impl RuntimeRunner for StubRunner {
    fn run_stream(&self, ctx: &Context, sess: SharedSession) -> mpsc::UnboundedReceiver<Event> {
        let inner = self.0.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let hook = inner
                .run_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(hook) = hook {
                hook(&ctx, sess, tx);
                return;
            }
            {
                let on_run = inner.on_run.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(f) = on_run.as_ref() {
                    f(&ctx, &sess);
                }
            }
            let events = inner
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for event in events {
                // Dropped receiver == client went away; Go's buffered
                // channel simply never gets read.
                let _ = tx.send(event);
            }
        });
        rx
    }

    fn resume(&self, _ctx: &Context, req: ResumeRequest) {
        self.0
            .resumes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(req);
    }

    fn resume_elicitation(
        &self,
        _ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        *self
            .0
            .elicitation_action
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(action);
        *self
            .0
            .elicitation_data
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(content);
        if let Some(id) = elicitation_id {
            self.0
                .elicitation_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(id.to_string());
        }
        let err = self
            .0
            .elicitation_err
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match err {
            Some(msg) => Err(Error::Other(anyhow::anyhow!(msg))),
            None => Ok(()),
        }
    }
}
