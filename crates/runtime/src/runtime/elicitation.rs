//! Port of docker-agent `pkg/runtime/elicitation.go`: the MCP elicitation
//! bridge. Toolset elicitations become `ElicitationRequest` events delivered
//! exactly once to the embedder's sink, and wait for `resume_elicitation`
//! through a per-request waiter registry keyed by an internal correlation ID.
//!
//! Deviations:
//! - Go's `elicitationBridge` guards a bounded channel against close races;
//!   run streams here are unbounded `mpsc` senders, so the best-effort copy
//!   is a non-blocking send and "restore and close" just restores the
//!   previous sender (dropping ours closes nothing the consumer relies on).
//! - `ElicitationRequest` events carry no session ID or `_meta` yet (other
//!   crates build the variant literally); the session ID still reaches
//!   `ElicitationClosed` and the decline notes.
//! - Background runtimes (`r.parent` / `r.root()`) are not ported: the
//!   runtime always asks the user itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use ruagent_core::elicitation::{ElicitParams, ElicitationAction, ElicitationResult};
use ruagent_core::{Context, Error, Result};
use tokio::sync::{mpsc, oneshot};

use super::ContextSinkHandler;
use super::event::{AgentContext, Event};
use super::local::LocalRuntime;

/// Go `errNoElicitationChannel`.
pub const ERR_NO_ELICITATION_CHANNEL: &str = "no events channel available for elicitation";
/// Go `errNoSuchElicitation`.
pub const ERR_NO_SUCH_ELICITATION: &str = "no elicitation request in progress";

/// Go `ElicitationError`: a declined or cancelled elicitation as an error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("elicitation {action}: {message}")]
pub struct ElicitationError {
    pub action: String,
    pub message: String,
}

/// Go `elicitationBridge`: the current run stream's events sender, swapped
/// per `RunStream` so nested streams keep the parent's pipe.
#[derive(Default)]
pub(crate) struct ElicitationBridge {
    ch: Mutex<Option<mpsc::UnboundedSender<Event>>>,
}

impl ElicitationBridge {
    /// Go `swap`: installs `ch` and returns the previous sender.
    pub fn swap(
        &self,
        ch: Option<mpsc::UnboundedSender<Event>>,
    ) -> Option<mpsc::UnboundedSender<Event>> {
        std::mem::replace(&mut *self.ch.lock().unwrap(), ch)
    }

    /// Go `send`: best-effort delivery to the current stream.
    pub fn send(&self, ev: Event) -> std::result::Result<(), &'static str> {
        match self.ch.lock().unwrap().as_ref() {
            Some(tx) => tx.send(ev).map_err(|_| ERR_NO_ELICITATION_CHANNEL),
            None => Err(ERR_NO_ELICITATION_CHANNEL),
        }
    }

    /// Go `restoreAndClose`: restores the previous stream's sender.
    pub fn restore_and_close(&self, previous: Option<mpsc::UnboundedSender<Event>>) {
        *self.ch.lock().unwrap() = previous;
    }
}

const WAITER_PENDING: u8 = 0;
const WAITER_RESOLVED: u8 = 1;
const WAITER_CANCELED: u8 = 2;

/// Go `elicitationWaiter`: one pending request's response slot. Exactly one
/// of resolve/cancel wins the transition out of pending.
pub(crate) struct ElicitationWaiter {
    tx: Mutex<Option<oneshot::Sender<ElicitationResult>>>,
    state: AtomicU8,
}

impl ElicitationWaiter {
    /// Go `newElicitationWaiter`.
    fn new() -> (Arc<Self>, oneshot::Receiver<ElicitationResult>) {
        let (tx, rx) = oneshot::channel();
        (
            Arc::new(Self {
                tx: Mutex::new(Some(tx)),
                state: AtomicU8::new(WAITER_PENDING),
            }),
            rx,
        )
    }

    /// Go `tryResolve`.
    fn try_resolve(&self, result: ElicitationResult) -> bool {
        if self
            .state
            .compare_exchange(
                WAITER_PENDING,
                WAITER_RESOLVED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_err()
        {
            return false;
        }
        if let Some(tx) = self.tx.lock().unwrap().take() {
            let _ = tx.send(result);
        }
        true
    }

    /// Go `tryCancel`.
    fn try_cancel(&self) -> bool {
        self.state
            .compare_exchange(
                WAITER_PENDING,
                WAITER_CANCELED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }
}

/// Go `elicitationWaiters`: routes a response to the request waiting for it.
#[derive(Default)]
pub(crate) struct ElicitationWaiters {
    pending: Mutex<HashMap<String, Arc<ElicitationWaiter>>>,
}

impl ElicitationWaiters {
    /// Go `register`: registered before the request event is emitted so an
    /// immediate response is never lost.
    pub fn register(
        &self,
        id: &str,
    ) -> (Arc<ElicitationWaiter>, oneshot::Receiver<ElicitationResult>) {
        let (wt, rx) = ElicitationWaiter::new();
        self.pending.lock().unwrap().insert(id.into(), wt.clone());
        (wt, rx)
    }

    /// Go `abandon`: removes `id` only while it is still `wt`.
    pub fn abandon(&self, id: &str, wt: &Arc<ElicitationWaiter>) {
        let mut p = self.pending.lock().unwrap();
        if p.get(id).is_some_and(|cur| Arc::ptr_eq(cur, wt)) {
            p.remove(id);
        }
    }

    /// Go `cancel`: true when the cancel won the race against a resolve.
    pub fn cancel(&self, id: &str, wt: &Arc<ElicitationWaiter>) -> bool {
        let won = wt.try_cancel();
        if won {
            self.abandon(id, wt);
        }
        won
    }

    /// Go `resolve`.
    pub fn resolve(&self, id: &str, result: ElicitationResult) -> bool {
        let wt = self.pending.lock().unwrap().remove(id);
        wt.is_some_and(|wt| wt.try_resolve(result))
    }

    /// Go `resolveSingle`: for clients that send no elicitation ID; a no-op
    /// unless exactly one request is pending.
    pub fn resolve_single(&self, result: ElicitationResult) -> bool {
        let wt = {
            let mut p = self.pending.lock().unwrap();
            if p.len() != 1 {
                return false;
            }
            let id = p.keys().next().cloned().unwrap_or_default();
            p.remove(&id)
        };
        wt.is_some_and(|wt| wt.try_resolve(result))
    }

    /// Go `resolveAll`.
    pub fn resolve_all(&self, result: ElicitationResult) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        for wt in pending.values() {
            wt.try_resolve(result.clone());
        }
    }
}

/// Go `elicitationDeclineNotes`: model-readable notes for auto-declined
/// background elicitations, drained after the sub-session completes.
#[derive(Default)]
pub(crate) struct ElicitationDeclineNotes {
    by_session: Mutex<HashMap<String, Vec<String>>>,
}

impl ElicitationDeclineNotes {
    /// Go `record`: a no-op when either argument is empty.
    pub fn record(&self, session_id: &str, note: &str) {
        if session_id.is_empty() || note.is_empty() {
            return;
        }
        self.by_session
            .lock()
            .unwrap()
            .entry(session_id.into())
            .or_default()
            .push(note.into());
    }

    /// Go `drain`: read by `runCollecting` once background agents land.
    #[allow(dead_code)]
    pub fn drain(&self, session_id: &str) -> Vec<String> {
        self.by_session
            .lock()
            .unwrap()
            .remove(session_id)
            .unwrap_or_default()
    }
}

/// Go `backgroundElicitationDeclinedNote`.
pub fn background_elicitation_declined_note(message: &str) -> String {
    format!(
        "Note: a tool requested user input ({message:?}) while running as a background task. \
Background tasks have no interactive UI to answer such requests, so it was \
automatically declined. If the tool truly needs user input, ask the user to \
run this task in the foreground instead."
    )
}

/// Go `firstElicitationID`.
pub fn first_elicitation_id(id: Option<&str>) -> &str {
    id.unwrap_or_default()
}

/// Go `backgroundAgentKey`: marks a context as a background agent's run.
#[derive(Clone, Copy)]
struct BackgroundAgent;

/// Go `withBackgroundAgent`.
pub fn with_background_agent(ctx: &Context) -> Context {
    ctx.with_value(BackgroundAgent)
}

fn is_background_agent(ctx: &Context) -> bool {
    ctx.value::<BackgroundAgent>().is_some()
}

/// Go `elicitationSpec`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ElicitationSpec {
    pub message: String,
    pub mode: String,
    pub schema: Option<serde_json::Value>,
    pub url: String,
    /// The originating server's wire ID; informational, never a routing key.
    pub server_elicitation_id: String,
    pub meta: Option<serde_json::Value>,
    pub agent_name: String,
    pub session_id: String,
}

/// The LocalRuntime's elicitation state (Go's elicitation fields on
/// `LocalRuntime`).
#[derive(Default)]
pub(crate) struct ElicitationState {
    pub bridge: ElicitationBridge,
    pub waiters: ElicitationWaiters,
    pub declines: ElicitationDeclineNotes,
    sink: RwLock<Sink>,
}

#[derive(Default)]
struct Sink {
    plain: Option<Arc<dyn Fn(Event) + Send + Sync>>,
    contextual: Option<ContextSinkHandler>,
}

impl LocalRuntime {
    /// Go `ResumeElicitation`: routed by ID, or to the sole pending request
    /// when the ID is empty. Never blocks.
    pub(crate) fn resume_elicitation_impl(
        &self,
        action: super::resume::ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        let id = first_elicitation_id(elicitation_id);
        tracing::debug!(agent = %self.current_name(), ?action, elicitation_id = id, "Resuming runtime with elicitation response");
        let action = match action {
            super::resume::ElicitationAction::Accept => ElicitationAction::Accept,
            super::resume::ElicitationAction::Decline => ElicitationAction::Decline,
            super::resume::ElicitationAction::Cancel => ElicitationAction::Cancel,
        };
        let result = ElicitationResult {
            action,
            content: content.into_iter().collect(),
        };
        let st = &self.inner.elicitation;
        let ok = if id.is_empty() {
            st.waiters.resolve_single(result)
        } else {
            st.waiters.resolve(id, result)
        };
        if !ok {
            tracing::debug!(
                elicitation_id = id,
                "No matching elicitation request in progress"
            );
            return Err(Error::Other(anyhow::anyhow!(ERR_NO_SUCH_ELICITATION)));
        }
        Ok(())
    }

    /// Go `CancelElicitations`.
    pub(crate) fn cancel_elicitations_impl(&self) {
        self.inner
            .elicitation
            .waiters
            .resolve_all(ElicitationResult {
                action: ElicitationAction::Cancel,
                ..Default::default()
            });
    }

    /// Go `OnElicitationRequest`.
    pub(crate) fn set_elicitation_sink(&self, handler: Option<Arc<dyn Fn(Event) + Send + Sync>>) {
        let mut s = self.inner.elicitation.sink.write().unwrap();
        s.plain = handler;
        s.contextual = None;
    }

    /// Go `OnElicitationRequestWithContext`.
    pub(crate) fn set_elicitation_context_sink(&self, handler: Option<ContextSinkHandler>) {
        let mut s = self.inner.elicitation.sink.write().unwrap();
        s.contextual = handler;
        s.plain = None;
    }

    /// Go `emitElicitationRequest`: the test seam without a run context.
    fn emit_elicitation_request(&self, event: Event) {
        self.emit_elicitation_request_context(&Context::background(), event);
    }

    /// Go `emitElicitationRequestContext`: the single delivery point.
    fn emit_elicitation_request_context(&self, ctx: &Context, event: Event) {
        let (plain, contextual) = {
            let s = self.inner.elicitation.sink.read().unwrap();
            (s.plain.clone(), s.contextual.clone())
        };
        if let Some(h) = contextual {
            h(ctx, event);
        } else if let Some(h) = plain {
            h(event);
        }
    }

    /// Go `EmitElicitationRequestForTesting`.
    pub fn emit_elicitation_request_for_testing(&self, event: Event) {
        self.emit_elicitation_request(event);
    }

    /// Go `hasElicitationSink`.
    pub(crate) fn has_elicitation_sink(&self) -> bool {
        let s = self.inner.elicitation.sink.read().unwrap();
        s.plain.is_some() || s.contextual.is_some()
    }

    /// Go `backgroundElicitationUnanswerable`.
    pub(crate) fn background_elicitation_unanswerable(&self, ctx: &Context) -> bool {
        if self.inner.direct_elicitation.is_some() {
            return false;
        }
        if !ruagent_tools::interactive::interactive_prompts_allowed(ctx)
            && !self.has_elicitation_sink()
        {
            return true;
        }
        is_background_agent(ctx) && self.inner.foreground_elicitation_only
    }

    /// Go `elicitationHandler`: the toolset-side hook.
    pub(crate) async fn elicitation_handler(
        &self,
        ctx: &Context,
        req: ElicitParams,
    ) -> Result<ElicitationResult> {
        tracing::debug!(message = %req.message, "Elicitation request received from MCP server");
        self.request_elicitation(
            ctx,
            ElicitationSpec {
                message: req.message,
                mode: req.mode.unwrap_or_default(),
                schema: req.requested_schema,
                url: req.url.unwrap_or_default(),
                meta: req.meta,
                ..Default::default()
            },
        )
        .await
    }

    /// Go `requestElicitation`: declines when nobody can answer.
    pub(crate) async fn request_elicitation(
        &self,
        ctx: &Context,
        mut spec: ElicitationSpec,
    ) -> Result<ElicitationResult> {
        if spec.session_id.is_empty() {
            spec.session_id = ruagent_platform::telemetry::genai::conversation_id_from_context(ctx);
        }
        if spec.agent_name.is_empty() {
            spec.agent_name = self.current_name();
        }
        let decline = ElicitationResult {
            action: ElicitationAction::Decline,
            ..Default::default()
        };
        if self.inner.non_interactive {
            tracing::debug!(message = %spec.message, "Declining elicitation in non-interactive mode");
            return Ok(decline);
        }
        if self.background_elicitation_unanswerable(ctx) {
            tracing::warn!(message = %spec.message, "Declining elicitation: background session has no UI to answer it");
            self.inner.elicitation.declines.record(
                &spec.session_id,
                &background_elicitation_declined_note(&spec.message),
            );
            return Ok(decline);
        }
        self.ask_user(ctx, spec).await
    }

    /// Go `askUser`: emits the request and waits for the correlated answer.
    async fn ask_user(&self, ctx: &Context, spec: ElicitationSpec) -> Result<ElicitationResult> {
        let a = self.current_agent();
        let conversation = ruagent_platform::telemetry::genai::conversation_id_from_context(ctx);
        self.execute_on_user_input_hooks(ctx, &a, &conversation, "elicitation")
            .await;

        if let Some(direct) = &self.inner.direct_elicitation {
            return direct(
                ctx.clone(),
                ElicitParams {
                    message: spec.message,
                    requested_schema: spec.schema,
                    mode: (!spec.mode.is_empty()).then_some(spec.mode),
                    url: (!spec.url.is_empty()).then_some(spec.url),
                    meta: spec.meta,
                },
            )
            .await;
        }

        // Always an internal ID: two MCP servers may reuse a wire ID.
        let correlation_id = uuid::Uuid::new_v4().to_string();
        let st = &self.inner.elicitation;
        let (wt, rx) = st.waiters.register(&correlation_id);
        tracing::debug!(message = %spec.message, mode = %spec.mode, url = %spec.url, elicitation_id = %correlation_id, server_elicitation_id = %spec.server_elicitation_id, "Sending elicitation request event to client");

        let ev = Event::ElicitationRequest {
            ctx: AgentContext::new(&spec.agent_name),
            message: spec.message.clone(),
            mode: spec.mode.clone(),
            schema: spec.schema.clone(),
            url: spec.url.clone(),
            elicitation_id: correlation_id.clone(),
            server_elicitation_id: spec.server_elicitation_id.clone(),
        };
        // Reliable delivery first, exactly once; the stream copy is only for
        // out-of-process consumers reading RunStream directly.
        self.emit_elicitation_request_context(ctx, ev.clone());
        if let Err(e) = st.bridge.send(ev) {
            tracing::debug!(
                error = e,
                "Elicitation bridge send failed; relying on the registered sink"
            );
        }

        let mut rx = rx;
        let result = tokio::select! {
            r = &mut rx => r.map_err(|_| Error::Cancelled),
            _ = ctx.cancelled() => {
                tracing::debug!("Context cancelled while waiting for elicitation response");
                if st.waiters.cancel(&correlation_id, &wt) {
                    Err(Error::Cancelled)
                } else {
                    // A resolve won the race: its value is already sent.
                    rx.await.map_err(|_| Error::Cancelled)
                }
            }
        };
        st.waiters.abandon(&correlation_id, &wt);
        self.emit_background_event(
            &ctx.without_cancel(),
            Event::ElicitationClosed {
                ctx: AgentContext::new(&spec.agent_name),
                elicitation_id: correlation_id,
                session_id: spec.session_id,
            },
        );
        result
    }

    /// Go `configureToolsetHandlers`: every elicitation-capable toolset of
    /// `a` asks through the request's handler scope, and OAuth-capable ones
    /// follow this runtime's OAuth mode.
    pub(crate) fn configure_toolset_handlers(&self, a: &crate::agent::Agent) {
        let scoped: ruagent_tools::elicitation::ElicitationHandler =
            Arc::new(|ctx: Context, req: ElicitParams| {
                Box::pin(async move {
                    ruagent_tools::elicitation::scoped_elicitation_handler(&ctx, req).await
                })
            });
        for ts in a.tool_sets() {
            ruagent_tools::capabilities::configure_handlers(
                &ts,
                Some(scoped.clone()),
                None,
                self.inner.managed_oauth,
                &self.inner.unmanaged_oauth_redirect_uri,
            );
        }
    }

    /// The request-scoped elicitation handler the run's toolsets use (Go
    /// `configureToolsetHandlers` wires `elicitationHandler`).
    pub(crate) fn scoped_elicitation_handler(
        &self,
    ) -> ruagent_tools::elicitation::ElicitationHandler {
        if let Some(direct) = &self.inner.direct_elicitation {
            return direct.clone();
        }
        let rt = self.clone();
        Arc::new(move |ctx: Context, req: ElicitParams| {
            let rt = rt.clone();
            Box::pin(async move { rt.elicitation_handler(&ctx, req).await })
        })
    }
}
