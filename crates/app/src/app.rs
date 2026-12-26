//! Port of docker-agent `pkg/app/app.go` — minimal slice: the [`App`]
//! façade, its event bus, throttle/merge, fan-out, and subscriptions.
//! Ledger: `docs/port/app.md`.
//!
//! Go fans `tea.Msg` over goroutine channels with `select` on cancellation;
//! here the bus carries [`bus::Stamped`] envelopes of [`Event`] over bounded
//! queues with condvar + short poll ticks (ledger DEVIATIONS). The run core
//! ([`App::run`], [`App::retry`], [`App::run_with_message`], stream-guard
//! acquisition and the #4136 stop synthesis) has landed; the remaining
//! session-lifecycle methods (queues, title flow, bang command, permissions,
//! compaction, export) are follow-up slices, and the
//! `WithSnapshotController` / `WithTitleGenerator` options land with them.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, RwLock};
use std::time::{Duration, Instant};

use ruagent_core::context::Context;
use ruagent_core::Result;
use ruagent_runtime::runtime::loop_steps::{
    TURN_END_REASON_CANCELED, TURN_END_REASON_ERROR, TURN_END_REASON_NORMAL,
};
use ruagent_runtime::runtime::{ElicitationAction, Event, EventSink, Runtime};
use ruagent_runtime::session::{Message, SharedSession};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::bus;
use crate::eventmerge;
use crate::stream_guard::{StreamGuard, StreamGuardHandle};
use crate::subscriber::{
    wait_for_shutdown, BestEffortBuffer, EventQueue, EventSubscriber, SubscribeOptions,
    SubscriberRegistry, SUBSCRIBER_BUFFER_SIZE, TICK,
};

/// Go `events` channel capacity (`New`: `make(chan tea.Msg, 128)`).
const EVENT_BUFFER_SIZE: usize = 128;
/// Go `throttleEvents` output channel capacity (`make(chan tea.Msg, 128)`).
const THROTTLE_BUFFER_SIZE: usize = 128;
/// Go `50 * time.Millisecond` throttle window (`New` default; Go's
/// `fanout_test.go` shortens it on the struct field — kept `pub(crate)`).
const DEFAULT_THROTTLE_DURATION: Duration = Duration::from_millis(50);

/// Go's `filter func(event runtime.Event) (forward bool)` parameter of
/// `forwardRunStreamEvents`.
type EventFilter = Arc<dyn Fn(&Event) -> bool + Send + Sync>;

/// Bounded FIFO mirroring a Go `chan T` with capacity, used for the app bus
/// (`events`) and the throttle output (`out`). Go's `select` on
/// ctx.Done/eventsDone becomes stop-token polling at [`TICK`] (ledger
/// DEVIATIONS).
struct Channel<T> {
    mu: Mutex<VecDeque<T>>,
    cv: Condvar,
    capacity: usize,
    closed: AtomicBool,
}

/// Outcome of [`Channel::recv`].
enum Received<T> {
    Item(T),
    /// Timed out with no item and no stop.
    Empty,
    /// A stop token fired, or the channel closed and drained.
    Stopped,
}

impl<T> Channel<T> {
    fn new(capacity: usize) -> Self {
        Self {
            mu: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            capacity,
            closed: AtomicBool::new(false),
        }
    }

    /// Pending items. Test seam for the `fanout_test.go` /
    /// `event_generation_test.go` ports: Go inspects `a.events` directly.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.mu.lock().expect("channel mutex poisoned").len()
    }

    /// Go `ch <- v` under `select { ...; case <-ctx.Done(); case
    /// <-a.eventsDone: }`: blocks until the item fits or a stop fires first
    /// (sender gives up).
    fn send(&self, item: T, stops: &[&CancellationToken]) -> bool {
        let mut q = self.mu.lock().expect("channel mutex poisoned");
        loop {
            if stops.iter().any(|s| s.is_cancelled()) {
                return false;
            }
            if q.len() < self.capacity {
                q.push_back(item);
                self.cv.notify_all();
                return true;
            }
            q = self.cv
                .wait_timeout(q, TICK)
                .expect("condvar wait poisoned")
                .0;
        }
    }

    /// Go `<-ch` under select. `timeout` bounds each wait (the throttle
    /// deadline); stop tokens are re-checked every [`TICK`]. Buffered items
    /// drain before a close is honoured (Go's `range` semantics).
    fn recv(&self, timeout: Duration, stops: &[&CancellationToken]) -> Received<T> {
        let mut q = self.mu.lock().expect("channel mutex poisoned");
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(item) = q.pop_front() {
                // Free a slot for a sender blocked on capacity.
                self.cv.notify_all();
                return Received::Item(item);
            }
            if stops.iter().any(|s| s.is_cancelled())
                || (self.closed.load(Ordering::SeqCst) && q.is_empty())
            {
                return Received::Stopped;
            }
            let now = Instant::now();
            if now >= deadline {
                return Received::Empty;
            }
            q = self.cv
                .wait_timeout(q, (deadline - now).min(TICK))
                .expect("condvar wait poisoned")
                .0;
        }
    }

    /// Blocks until an item arrives or a stop fires; `None` means the
    /// consumer should exit (Go `for msg := range ch` ending on close).
    fn recv_blocking(&self, stops: &[&CancellationToken]) -> Option<T> {
        loop {
            match self.recv(TICK, stops) {
                Received::Item(item) => return Some(item),
                Received::Empty => continue,
                Received::Stopped => return None,
            }
        }
    }

    /// Go `close(out)` in `throttleEvents`' defer: the fan-out drains the
    /// remainder and exits.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cv.notify_all();
    }
}

/// Go `App`.
pub struct App {
    /// Go `operation atomic.Uint64`.
    operation: AtomicU64,
    runtime: Arc<dyn Runtime>,
    /// Go `session` — swapped in place by `replace_session`; the App is
    /// shared through `Arc`, so behind a lock.
    session: RwLock<SharedSession>,
    /// Go `firstMessage` + `firstMessageAttach`: `ReplaceSession` clears both
    /// so a pending first message is not re-sent on re-init.
    first_message: Mutex<(Option<String>, String)>,
    queued_messages: Vec<String>,
    /// Go `events chan tea.Msg` (cap 128), carrying [`bus::Stamped`].
    bus: Arc<Channel<bus::Stamped>>,
    /// Go `throttleEvents`' output channel (cap 128).
    throttle_out: Arc<Channel<bus::Stamped>>,
    /// Go `eventsDone`: fires when `stopEvents` runs (Start's AfterFunc or
    /// Close). Deliberately NOT a child of the New ctx — a Go
    /// `context.WithCancel(ctx)` child is not cancelled by its parent, so
    /// cancelling the New ctx must not stop the bus (ledger DEVIATIONS).
    stop_token: CancellationToken,
    /// Go `throttleDuration` in milliseconds — atomic so the
    /// `fanout_test.go` port can shorten it through the shared `Arc<App>`.
    pub(crate) throttle_duration_ms: AtomicU64,
    exit_after_first_response: bool,
    read_only: bool,
    /// Go `eventGeneration atomic.Uint64`.
    event_generation: Arc<AtomicU64>,
    /// Go `streamGuard` (set via `WithStreamGuard`): the embedder's lock,
    /// held for the duration of every direct RunStream call (#3590).
    stream_guard: Option<Arc<dyn StreamGuard>>,
    /// Go `cancel`: the in-flight run's cancellation, kept so Stop /
    /// ReplaceSession can cancel it. Consumed by those slices (ledger
    /// PENDING), hence the allow.
    #[allow(dead_code)]
    run_cancel: Mutex<Option<CancellationToken>>,
    start_once: Once,
    /// Go `subsMu` + `subs`.
    pub(crate) registry: Arc<SubscriberRegistry>,
    /// Go `fanoutOnce`.
    fanout_started: AtomicBool,
}

/// Option for creating a new App (Go `Opt`). The snapshot-controller and
/// title-generator options land with their slices (ledger).
pub enum Opt {
    /// Go `WithFirstMessage`.
    FirstMessage(String),
    /// Go `WithFirstMessageAttachment`.
    FirstMessageAttachment(String),
    /// Go `WithExitAfterFirstResponse`.
    ExitAfterFirstResponse,
    /// Go `WithQueuedMessages`.
    QueuedMessages(Vec<String>),
    /// Go `WithReadOnly`.
    ReadOnly,
    /// Go `WithStreamGuard`.
    StreamGuard(Arc<dyn StreamGuard>),
}

impl Opt {
    /// Go `WithFirstMessage`.
    pub fn first_message(msg: impl Into<String>) -> Self {
        Opt::FirstMessage(msg.into())
    }
    /// Go `WithFirstMessageAttachment`.
    pub fn first_message_attachment(path: impl Into<String>) -> Self {
        Opt::FirstMessageAttachment(path.into())
    }
    /// Go `WithQueuedMessages`.
    pub fn queued_messages(msgs: Vec<String>) -> Self {
        Opt::QueuedMessages(msgs)
    }
    /// Go `WithStreamGuard`.
    pub fn stream_guard(guard: Arc<dyn StreamGuard>) -> Self {
        Opt::StreamGuard(guard)
    }

    fn apply(self, app: &mut App) {
        match self {
            Opt::FirstMessage(msg) => {
                app.first_message
                    .lock()
                    .expect("first message lock poisoned")
                    .0 = Some(msg)
            }
            Opt::FirstMessageAttachment(path) => {
                app.first_message
                    .lock()
                    .expect("first message lock poisoned")
                    .1 = path
            }
            Opt::ExitAfterFirstResponse => app.exit_after_first_response = true,
            Opt::QueuedMessages(msgs) => app.queued_messages = msgs,
            Opt::ReadOnly => app.read_only = true,
            Opt::StreamGuard(guard) => app.stream_guard = Some(guard),
        }
    }
}

impl App {
    /// Go `New`. `_ctx` is accepted for signature fidelity only: Go derives
    /// `eventsCtx` from it, but a Go child context is not cancelled by its
    /// parent, so the Rust bus stop token stays independent (ledger).
    pub fn new(
        _ctx: &Context,
        runtime: Arc<dyn Runtime>,
        session: SharedSession,
        opts: impl IntoIterator<Item = Opt>,
    ) -> Arc<Self> {
        let mut app = App {
            operation: AtomicU64::new(0),
            runtime,
            session: RwLock::new(session),
            first_message: Mutex::new((None, String::new())),
            queued_messages: Vec::new(),
            bus: Arc::new(Channel::new(EVENT_BUFFER_SIZE)),
            throttle_out: Arc::new(Channel::new(THROTTLE_BUFFER_SIZE)),
            stop_token: CancellationToken::new(),
            throttle_duration_ms: AtomicU64::new(DEFAULT_THROTTLE_DURATION.as_millis() as u64),
            exit_after_first_response: false,
            read_only: false,
            event_generation: Arc::new(AtomicU64::new(0)),
            stream_guard: None,
            run_cancel: Mutex::new(None),
            start_once: Once::new(),
            registry: Arc::new(SubscriberRegistry::default()),
            fanout_started: AtomicBool::new(false),
        };
        for opt in opts {
            opt.apply(&mut app);
        }
        Arc::new(app)
    }

    /// Go `Start`: binds the shared bus to the App owner and starts the
    /// background event producers. Construction stays cheap and side-effect
    /// free; embedders call Start when the App enters a managed lifecycle.
    /// Canceling the first Start context also stops the shared event bus.
    pub fn start(self: &Arc<Self>, ctx: &Context) {
        let this = Arc::clone(self);
        self.start_once.call_once(move || {
            // Go: context.AfterFunc(ctx, a.stopEvents) — the shared bus
            // belongs to the App owner, not any one subscriber. Std has no
            // AfterFunc, so poll at TICK (ledger DEVIATIONS).
            let start_cancel = ctx.cancel.clone();
            let stop = this.stop_token.clone();
            std::thread::Builder::new()
                .name("app-bus-owner".into())
                .spawn(move || loop {
                    if start_cancel.is_cancelled() {
                        stop.cancel();
                        return;
                    }
                    std::thread::sleep(TICK);
                })
                .expect("spawn app bus-owner thread");

            // Go: the startup-info pump. EmitStartupInfo runs concurrently
            // with the forward loop (two goroutines); a current-thread
            // runtime inside this std thread keeps Start synchronous.
            let weak = Arc::downgrade(&this);
            let startup_ctx = this.event_context(ctx);
            let emit_ctx = ctx.clone();
            let sess = Arc::clone(&this.session.read().expect("session lock poisoned"));
            let runtime = Arc::clone(&this.runtime);
            std::thread::Builder::new()
                .name("app-startup-info".into())
                .spawn(move || {
                    let Some(app) = weak.upgrade() else { return };
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .expect("app startup runtime");
                    rt.block_on(async move {
                        let (sink, mut rx) = EventSink::channel();
                        let emit = tokio::spawn(async move {
                            runtime.emit_startup_info(&emit_ctx, &sess, &sink).await;
                        });
                        while let Some(event) = rx.recv().await {
                            app.send_event(&startup_ctx, event);
                        }
                        let _ = emit.await;
                    });
                })
                .expect("spawn app startup-info thread");

            // Go: OnToolsChanged — the sidebar updates immediately when an
            // MCP server adds or removes tools outside a RunStream.
            let weak = Arc::downgrade(&this);
            let tools_ctx = ctx.clone();
            this.runtime.on_tools_changed(Some(Arc::new(move |event: Event| {
                if let Some(app) = weak.upgrade() {
                    app.send_event(&tools_ctx, event);
                }
            })));

            // Go: background events are forwarded with `backgroundCtx`,
            // which is `eventContext(ctx)` only for runtimes implementing
            // RetireBackgroundEvents. The frozen Runtime trait has neither
            // that nor `OnBackgroundEventWithContext` (ledger PENDING #2),
            // so Go's own fallback applies: the raw Start ctx.
            let weak = Arc::downgrade(&this);
            let bg_ctx = ctx.clone();
            this.runtime.on_background_event(Some(Arc::new(move |event: Event| {
                if let Some(app) = weak.upgrade() {
                    app.send_event(&bg_ctx, event);
                }
            })));

            // Go: forward elicitation requests raised anywhere in the
            // runtime — including background-job sub-sessions whose
            // RunStream has no live UI reading their own events channel —
            // so they always reach the TUI as a dialog (#3584). Go prefers
            // `OnElicitationRequestWithContext` (PENDING #2 — the trait
            // lacks it), whose fallback is exactly this raw-ctx sink.
            let weak = Arc::downgrade(&this);
            let elicitation_ctx = ctx.clone();
            this.runtime.on_elicitation_request(Some(Arc::new(move |event: Event| {
                if let Some(app) = weak.upgrade() {
                    app.send_event(&elicitation_ctx, event);
                }
            })));
        });
    }

    /// Go `sendEvent`: sends an event to the TUI, respecting context
    /// cancellation to avoid blocking on the channel when the consumer has
    /// stopped reading.
    pub fn send_event(&self, ctx: &Context, event: Event) {
        // Go: select { case <-a.eventsDone: return; default: }
        if self.stop_token.is_cancelled() {
            return;
        }
        if self.cancel_retired_elicitation(ctx, &event) {
            return;
        }
        // Go: a.events <- a.stampEvent(ctx, operationEvent(ctx, event)).
        // The Stamped envelope carries the operation tag Go stores on the
        // event's OperationID field (ledger PENDING #1).
        let stamped = bus::Stamped {
            generation: self.generation_of(ctx),
            operation: bus::operation_of(ctx, &event),
            event,
        };
        let _ = self
            .bus
            .send(stamped, &[&ctx.cancel, &self.stop_token]);
    }

    /// Go `SubscribeWith`: best-effort subscription. Deltas may drop on
    /// overflow; turn-boundary events evict the oldest pending delivery
    /// instead so turn accounting survives.
    pub fn subscribe_with(
        self: &Arc<Self>,
        ctx: &Context,
        send: impl Fn(Event) + Send + Sync + 'static,
    ) {
        let buffer = BestEffortBuffer::new(SUBSCRIBER_BUFFER_SIZE);
        let sub = Arc::new(EventSubscriber {
            best_effort: Some(Arc::clone(&buffer)),
            queue: None,
            prepare: None,
            prepare_generation: None,
            registered: None,
        });
        self.registry.add(Arc::clone(&sub));
        // Go `defer a.removeSubscriber(sub)`.
        struct RemoveGuard {
            registry: Arc<SubscriberRegistry>,
            sub: Arc<EventSubscriber>,
        }
        impl Drop for RemoveGuard {
            fn drop(&mut self) {
                self.registry.remove(&self.sub);
            }
        }
        let _guard = RemoveGuard {
            registry: Arc::clone(&self.registry),
            sub: Arc::clone(&sub),
        };

        self.start_fanout();

        while let Some(event) = buffer.recv(&[&ctx.cancel, &self.stop_token]) {
            send(event);
        }
    }

    /// Go `SubscribeReliable`: delivers every event in order, buffering
    /// without a size limit while send is blocked. Use it for the TUI:
    /// dropped deltas cannot recover. Cancellation discards pending events;
    /// send must unblock when ctx is canceled.
    pub fn subscribe_reliable(
        self: &Arc<Self>,
        ctx: &Context,
        send: impl Fn(Event) + Send + Sync + 'static,
        opts: SubscribeOptions,
    ) {
        let queue = EventQueue::new();
        let sub = Arc::new(EventSubscriber {
            best_effort: None,
            queue: Some(Arc::clone(&queue)),
            prepare: opts.prepare,
            prepare_generation: opts.prepare_generation,
            registered: opts.registered,
        });
        self.registry.add(Arc::clone(&sub));
        // Go: `registered` signals after registration, before any delivery.
        if let Some(ready) = &sub.registered {
            ready();
        }

        // Go's cleanup goroutine: cleanup must not wait for a blocked
        // callback, so a dedicated thread closes the queue and unregisters
        // as soon as ctx or the shared bus is done.
        let finished = Arc::new(AtomicBool::new(false));
        let cleanup_finished = Arc::clone(&finished);
        let cleanup_queue = Arc::clone(&queue);
        let cleanup_registry = Arc::clone(&self.registry);
        let cleanup_sub = Arc::clone(&sub);
        let done = self.stop_token.clone();
        let owner = ctx.cancel.clone();
        std::thread::Builder::new()
            .name("app-sub-cleanup".into())
            .spawn(move || {
                wait_for_shutdown(&[owner, done], &cleanup_finished);
                cleanup_queue.close();
                cleanup_registry.remove(&cleanup_sub);
            })
            .expect("spawn app subscriber-cleanup thread");

        self.start_fanout();

        // Go's delivery loop; `queue.next` ends on ctx cancellation, bus
        // shutdown, or the cleanup closing the queue.
        while let Some(event) = queue.next(&[&ctx.cancel, &self.stop_token]) {
            send(event);
        }
        // Go's defers: close(finished), then cleanup() — both idempotent
        // with the cleanup thread above.
        finished.store(true, Ordering::SeqCst);
        queue.close();
        self.registry.remove(&sub);
    }

    /// Go `startFanOut` (via `fanoutOnce`): runs once per App. It throttles
    /// the raw events bus and scatters every message to all
    /// currently-registered subscribers. Reliable subscribers queue every
    /// event; best-effort subscribers drop on overflow. Turn boundaries
    /// evict the oldest pending best-effort delivery to preserve turn
    /// accounting even when that subscriber falls behind.
    /// `pub(crate)`: the `fanout_test.go` port drives the fan-out directly.
    pub(crate) fn start_fanout(self: &Arc<Self>) {
        if self.fanout_started.swap(true, Ordering::SeqCst) {
            return;
        }
        // Go: `throttled := a.throttleEvents(a.ctx(), a.events)` — a.ctx()
        // is WithoutCancel, so only the shared bus stop ends the throttle.
        let throttle_app = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-throttle".into())
            .spawn(move || throttle_events(&throttle_app))
            .expect("spawn app throttle thread");
        let fanout_app = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-fanout".into())
            .spawn(move || fan_out(&fanout_app))
            .expect("spawn app fan-out thread");
    }

    /// Go `RetireEvents`: discards deliveries belonging to a replaced
    /// conversation. Its pending elicitations are cancelled: once their
    /// events are discarded nothing could answer them, and the tools that
    /// raised them would hang.
    ///
    /// The frozen Runtime trait has no CancelElicitations /
    /// RetireBackgroundEvents hooks yet (ledger PENDING #2), so those two
    /// steps are skipped until the trait grows them.
    pub fn retire_events(&self) {
        let generation = self.event_generation.fetch_add(1, Ordering::SeqCst) + 1;
        for sub in self.registry.snapshot() {
            if let Some(queue) = &sub.queue {
                queue.retire(generation);
            }
        }
    }

    /// Go `IsEventGeneration`: checks producer identity at the final
    /// consumer boundary.
    pub fn is_event_generation(&self, generation: u64) -> bool {
        generation == self.event_generation.load(Ordering::SeqCst)
    }

    /// Go `BeginOperation`: binds asynchronous lifecycle events to accepted
    /// foreground work.
    pub fn begin_operation(&self, ctx: &Context) -> Context {
        let id = self.operation.fetch_add(1, Ordering::SeqCst) + 1;
        ctx.with_value(bus::Operation(id))
    }

    /// Go `IsCurrentOperation`: rejects events tagged with a replaced
    /// foreground run. Untagged events (`operation == 0`, the Go zero-value
    /// `OperationID`) are always current.
    pub fn is_current_operation(&self, stamped: &bus::Stamped) -> bool {
        stamped.operation == 0 || stamped.operation == self.operation.load(Ordering::SeqCst)
    }

    /// Go `ReplaceSession`: replaces the current session (used when loading
    /// a past session). Retires the old conversation's deliveries and clears
    /// the pending first message so it is not re-sent on re-init.
    ///
    /// Go also cancels the in-flight run (`a.cancel`), applies stored model
    /// overrides and re-emits startup info; those surfaces are not ported yet
    /// (ledger PENDING), so those steps are skipped.
    pub fn replace_session(&self, _ctx: &Context, session: SharedSession) {
        self.retire_events();
        *self
            .session
            .write()
            .expect("session lock poisoned") = session;
        *self
            .first_message
            .lock()
            .expect("first message lock poisoned") = (None, String::new());
    }

    /// Go `acquireStreamGuard`: locks the attached guard and returns the
    /// matching release handle (`Drop` = Go's `defer release()`), or a no-op
    /// handle when no guard is attached (a bare App with no SessionManager
    /// to race against). Callers hold the lock for the entire direct
    /// Callers hold the lock for the entire direct
    /// RunStream call (#3590). `pub(crate)`: the `app_test.go` port drives
    /// it directly, as Go's in-package test does.
    pub(crate) fn acquire_stream_guard(&self) -> StreamGuardHandle {
        match &self.stream_guard {
            Some(guard) => {
                guard.lock();
                StreamGuardHandle::attached(Arc::clone(guard))
            }
            None => StreamGuardHandle::noop(),
        }
    }

    /// Go `Run`: runs the agent loop with a new user message.
    ///
    /// DEVIATIONS (ledger): Go's `cancel context.CancelFunc` parameter folds
    /// into `ctx.cancel` (the Rust Context bundles both); the
    /// `attachments []messages.Attachment` parameter is not ported (messages
    /// crate, PENDING #6) so only the message-string path exists; and
    /// `msg.Message.Recall = runtime.IsRecall(ctx)` has no target field yet
    /// (`chat.Message` lacks `Recall`, PENDING #9). Go's
    /// `a.maybeStartAutoTitle` is a no-op while `titleGen` is unset (the
    /// title flow is not ported), so the call is skipped.
    pub fn run(self: &Arc<Self>, ctx: &Context, message: &str) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self
            .run_cancel
            .lock()
            .expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        let message = message.to_string();
        // Go: `go func() { ... }()` — a spawned task per run.
        std::thread::Builder::new()
            .name("app-run".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("app run runtime");
                rt.block_on(async move {
                    let _release = this.acquire_stream_guard();
                    if ctx.is_cancelled() {
                        return;
                    }
                    let msg = Message::user(message);
                    sess.write()
                        .expect("session lock poisoned")
                        .add_message(msg);
                    let stream = this.runtime.run_stream(&ctx, Arc::clone(&sess));
                    // Go: a.maybeStartAutoTitle(ctx, sess) — title flow PENDING.
                    this.forward_run_stream_events(&ctx, sess, stream, None).await;
                });
            })
            .expect("spawn app run thread");
    }

    /// Go `RunWithMessage`: runs the agent loop with a pre-constructed
    /// message (special cases like image attachments). Same DEVIATIONS as
    /// [`App::run`].
    pub fn run_with_message(self: &Arc<Self>, ctx: &Context, msg: Message) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self
            .run_cancel
            .lock()
            .expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-run-message".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("app run runtime");
                rt.block_on(async move {
                    let _release = this.acquire_stream_guard();
                    if ctx.is_cancelled() {
                        return;
                    }
                    sess.write()
                        .expect("session lock poisoned")
                        .add_message(msg);
                    let stream = this.runtime.run_stream(&ctx, Arc::clone(&sess));
                    // Go: a.maybeStartAutoTitle(ctx, sess) — title flow PENDING.
                    this.forward_run_stream_events(&ctx, sess, stream, None).await;
                });
            })
            .expect("spawn app run-with-message thread");
    }

    /// Go `Retry`: re-runs the agent loop on the current session without
    /// adding a new user message.
    ///
    /// RunStream re-emits a UserMessageEvent for the session's trailing
    /// message at startup (before StreamStarted) whenever SendUserMessage is
    /// set. On retry that message is already displayed, so the filter below
    /// suppresses any UserMessage observed before StreamStarted — dropping
    /// exactly that re-emission; genuine user messages injected mid-run
    /// (steer / follow-up) arrive after StreamStarted and pass through.
    pub fn retry(self: &Arc<Self>, ctx: &Context) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self
            .run_cancel
            .lock()
            .expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-retry".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("app run runtime");
                rt.block_on(async move {
                    let _release = this.acquire_stream_guard();
                    if ctx.is_cancelled() {
                        return;
                    }
                    // Go: `streamStarted := false` + the filter closure.
                    let stream_started = Arc::new(AtomicBool::new(false));
                    let flag = Arc::clone(&stream_started);
                    let filter: EventFilter = Arc::new(move |event| match event {
                        Event::StreamStarted { .. } => {
                            flag.store(true, Ordering::SeqCst);
                            true
                        }
                        // Go: `case *runtime.UserMessageEvent: if
                        // !streamStarted { return false }` — the
                        // pre-StreamStarted re-emission is dropped; a
                        // genuine mid-run message passes through.
                        Event::UserMessage { .. } => flag.load(Ordering::SeqCst),
                        _ => true,
                    });
                    let stream = this.runtime.run_stream(&ctx, Arc::clone(&sess));
                    this.forward_run_stream_events(&ctx, sess, stream, Some(filter))
                        .await;
                });
            })
            .expect("spawn app retry thread");
    }

    /// Go `forwardRunStreamEvents`: drains the RunStream channel and
    /// forwards each event to the bus, applying the bookkeeping shared by
    /// Run, Retry, and RunWithMessage. This is the SINGLE place that decides
    /// whether a RunStream event reaches the bus (#3584 review).
    ///
    /// `filter`, when present, runs after the mirrored-elicitation skip and
    /// may veto forwarding. Go's `mustSkipMirroredElicitation` check is not
    /// ported yet: the `Runtime` trait lacks the
    /// `MirrorsElicitationOnRunStream` capability (ledger PENDING #2), and
    /// every runtime expressible on the trait today behaves as unmirrored
    /// (skip = false), so the pass-through is exact for them.
    async fn forward_run_stream_events(
        &self,
        ctx: &Context,
        sess: SharedSession,
        mut ch: mpsc::UnboundedReceiver<Event>,
        filter: Option<EventFilter>,
    ) {
        let ctx = self.ensure_event_context(ctx);
        // Go reads `sess.ID` per event; the id is immutable for the stream's
        // life, so it is captured once.
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        // Go: sawRootStop/sawRootStart/sawRootError/agentName drive the
        // #4136 fallback below: the runtime documents channel close (not
        // receipt of StreamStopped) as the terminal signal, and may drop the
        // event under back-pressure. Only a root-session stop counts — a
        // sub-session (delegation/fork) stop leaves the root stream running.
        // Go's `isRootStart` tracking feeds only the title-reset branch,
        // which is dead while `titleGen` is unset (title flow PENDING), so
        // the tracking is omitted.
        let mut saw_root_stop = false;
        let mut saw_root_error = false;
        let mut agent_name = String::new();

        while let Some(event) = ch.recv().await {
            let is_root = bus::is_root_session_event(&event, &session_id);
            if is_root {
                let name = event.agent_name();
                if !name.is_empty() {
                    agent_name = name.to_string();
                }
                match &event {
                    Event::StreamStopped { .. } => {
                        // Tracked here — before the cancellation/filter
                        // checks below — so a filter that vetoes a genuine
                        // root stop can never leave this bookkeeping thinking
                        // none arrived and synthesize a spurious duplicate.
                        saw_root_stop = true;
                    }
                    Event::Error { .. } => saw_root_error = true,
                    _ => {}
                }
            }

            // If the context is cancelled, continue draining but don't
            // forward events — except StreamStopped, which must always
            // propagate so the supervisor can mark the session as no longer
            // running.
            if ctx.is_cancelled() {
                if matches!(event, Event::StreamStopped { .. }) {
                    // ctx is cancelled; detach cancellation but keep its
                    // trace context so the stop event still reaches
                    // subscribers.
                    self.send_event(&ctx.without_cancel(), event);
                }
                continue;
            }

            // Go: `if skipMirroredElicitation && isElicitationRequestEvent(event) { continue }`
            // — PENDING #2 (trait lacks the mirror capability; see doc).

            if let Some(filter) = &filter {
                if !filter(&event) {
                    continue;
                }
            }

            self.send_event(&ctx, event);
            // Go's title-reset branch (`isRootStart && a.titleGen != nil
            // && ...`): dead while the title flow is unported (PENDING).
        }

        if !saw_root_stop {
            self.synthesize_stream_stopped(&ctx, &session_id, &agent_name, saw_root_error);
        }
        // Go: a.maybeRefineTitle(ctx, sess) — title flow PENDING (no-op
        // while `titleGen` is unset).
    }

    /// Go `synthesizeStreamStopped`: sends a StreamStopped for `session_id`
    /// when the runtime's event channel closed without forwarding one
    /// (#4136). Consumers clear their "Working…" state only on receipt, so a
    /// dropped event would otherwise leave them stuck indefinitely.
    fn synthesize_stream_stopped(
        &self,
        ctx: &Context,
        session_id: &str,
        agent_name: &str,
        saw_error: bool,
    ) {
        let reason = if ctx.is_cancelled() {
            TURN_END_REASON_CANCELED
        } else if saw_error {
            TURN_END_REASON_ERROR
        } else {
            TURN_END_REASON_NORMAL
        };
        let agent_name = if agent_name.is_empty() {
            self.runtime.current_agent_name(ctx)
        } else {
            agent_name.to_string()
        };
        // Go's slog.WarnContext: the app crate has no logger seam yet
        // (ledger DEVIATIONS), so the warning is skipped.
        // ctx may already be cancelled; detach cancellation but keep its
        // trace context so the synthesized stop still reaches subscribers.
        self.send_event(
            &ctx.without_cancel(),
            Event::stream_stopped(session_id, &agent_name, reason, None),
        );
    }

    /// Go `ResumeElicitation`: forwards an elicitation answer to the
    /// runtime unchanged. There is no dedupe state to clear any more
    /// (#3584): the runtime's per-request waiter registry is the sole
    /// source of truth for whether an ID is still answerable.
    ///
    /// DEVIATION (ledger): Go's variadic `elicitationID ...string`
    /// becomes `Option<&str>`; the runtime's `firstOrEmpty` collapsing
    /// ("" for absent) happens mock-side, as in Go's tests.
    pub fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: serde_json::Map<String, serde_json::Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        self.runtime.resume_elicitation(ctx, action, content, elicitation_id)
    }

    /// Test seam for the `fanout_test.go` / `event_generation_test.go`
    /// ports: pending deliveries on the raw bus (Go inspects `a.events`).
    #[cfg(test)]
    pub(crate) fn bus_pending(&self) -> usize {
        self.bus.len()
    }

    /// Test seam for the `app_test.go` run ports: Go reads the raw
    /// `a.events` channel directly. `timeout` bounds each wait (Go's
    /// `collectUntilQuiet` quiet window); `None` means the window elapsed
    /// with the producer quiet (or the bus stopped).
    #[cfg(test)]
    pub(crate) fn bus_recv(&self, timeout: Duration) -> Option<bus::Stamped> {
        match self.bus.recv(timeout, &[&self.stop_token]) {
            Received::Item(stamped) => Some(stamped),
            _ => None,
        }
    }

    /// Go `StartupInput`: lets the TUI capture a local command before tab
    /// restoration replaces the session.
    pub fn startup_input(&self) -> (Option<String>, String, Vec<String>) {
        let (input, attach) = self
            .first_message
            .lock()
            .expect("first message lock poisoned")
            .clone();
        match input {
            None => (None, String::new(), Vec::new()),
            Some(input) => (Some(input), attach, self.queued_messages.clone()),
        }
    }

    /// The App's session (Go `a.session`).
    pub fn session(&self) -> SharedSession {
        Arc::clone(&self.session.read().expect("session lock poisoned"))
    }

    /// Go `WithExitAfterFirstResponse` state.
    pub fn exit_after_first_response(&self) -> bool {
        self.exit_after_first_response
    }

    /// Go `readOnly` state: when true, no new messages can be sent to the
    /// LLM.
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    /// Go `eventContext`: stamps the current producer generation onto ctx.
    /// `pub(crate)`: the `event_generation_test.go` ports stamp through it.
    pub(crate) fn event_context(&self, ctx: &Context) -> Context {
        ctx.with_value(bus::Generation(self.event_generation.load(Ordering::SeqCst)))
    }

    /// Go `ensureEventContext`: preserves the identity of work that was
    /// already stamped.
    fn ensure_event_context(&self, ctx: &Context) -> Context {
        if ctx.value::<bus::Generation>().is_some() {
            ctx.clone()
        } else {
            self.event_context(ctx)
        }
    }

    /// Go `generationOf`.
    fn generation_of(&self, ctx: &Context) -> u64 {
        ctx.value::<bus::Generation>()
            .map(|g| g.0)
            .unwrap_or_else(|| self.event_generation.load(Ordering::SeqCst))
    }

    /// Go `operationContext`: preserves the identity of work already bound
    /// to an operation.
    fn operation_context(&self, ctx: &Context) -> Context {
        if ctx.value::<bus::Operation>().is_some() {
            ctx.clone()
        } else {
            self.begin_operation(ctx)
        }
    }

    /// Go `cancelRetiredElicitation` (event_generation.go): answers a
    /// request raised by a retired conversation (e.g. its background job)
    /// after RetireEvents ran; delivering it would only get it discarded
    /// downstream.
    fn cancel_retired_elicitation(&self, ctx: &Context, event: &Event) -> bool {
        if !bus::is_elicitation_request(event)
            || self.is_event_generation(self.generation_of(ctx))
        {
            return false;
        }
        let Event::ElicitationRequest {
            elicitation_id, ..
        } = event
        else {
            return false;
        };
        // Go answers on context.WithoutCancel(ctx) so the reply survives
        // the retired conversation's cancellation.
        let _ = self.runtime.resume_elicitation(
            &ctx.without_cancel(),
            ElicitationAction::Cancel,
            serde_json::Map::new(),
            Some(elicitation_id.as_str()),
        );
        true
    }
}

/// Go `throttleEvents`: buffers mergeable deltas for a throttle window,
/// then flushes them merged into the fan-out channel. Non-mergeable events
/// flush immediately. Ends when the bus stops; closes the fan-out channel
/// so the fan-out thread drains and exits (Go `defer close(out)`).
fn throttle_events(app: &Arc<App>) {
    let mut buffer: Vec<bus::Stamped> = Vec::new();
    let mut deadline: Option<Instant> = None;
    let mut running = true;
    while running {
        let timeout = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()).min(TICK),
            None => TICK,
        };
        match app.bus.recv(timeout, &[&app.stop_token]) {
            Received::Item(stamped) => {
                buffer.push(stamped);
                if eventmerge::mergeable(&buffer.last().expect("just pushed").event) {
                    if deadline.is_none() {
                        deadline = Some(
                            Instant::now()
                                + Duration::from_millis(
                                    app.throttle_duration_ms.load(Ordering::SeqCst),
                                ),
                        );
                    }
                } else {
                    running = flush(std::mem::take(&mut buffer), app);
                    deadline = None;
                }
            }
            Received::Empty => {
                if let Some(d) = deadline {
                    if Instant::now() >= d {
                        running = flush(std::mem::take(&mut buffer), app);
                        deadline = None;
                    }
                }
            }
            Received::Stopped => running = false,
        }
    }
    app.throttle_out.close();
}

/// Go's `flush` closure: merges the buffer and pushes each merged batch
/// into the fan-out channel. Returns false when a stop fired mid-flush (Go
/// returns from the goroutine on ctx.Done/eventsDone).
fn flush(buffer: Vec<bus::Stamped>, app: &Arc<App>) -> bool {
    for stamped in merge_events(buffer) {
        if !app.throttle_out.send(stamped, &[&app.stop_token]) {
            return false;
        }
    }
    true
}

/// Go `mergeEvents`: merges consecutive similar events to reduce UI
/// updates. Every bus item is stamped, so runs group by generation (Go's
/// unstamped branch is unreachable here: `sendEvent` always stamps).
fn merge_events(items: Vec<bus::Stamped>) -> Vec<bus::Stamped> {
    let mut result = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        let generation = items[i].generation;
        let operation = items[i].operation;
        let mut n = i + 1;
        while n < items.len() && items[n].generation == generation {
            n += 1;
        }
        let run: Vec<Event> = items[i..n].iter().map(|s| s.event.clone()).collect();
        for merged in eventmerge::merge(run) {
            result.push(bus::Stamped {
                generation,
                operation,
                event: merged,
            });
        }
        i = n;
    }
    result
}

/// Go's fan-out half of `startFanOut`: reads the throttled channel and
/// scatters each message to all currently-registered subscribers.
fn fan_out(app: &Arc<App>) {
    while let Some(stamped) = app.throttle_out.recv_blocking(&[&app.stop_token]) {
        let generation = stamped.generation;
        if generation != app.event_generation.load(Ordering::SeqCst) {
            continue;
        }
        let msg = stamped.event;
        for sub in app.registry.snapshot() {
            // Go: both mappers receive the ORIGINAL message; only the
            // reliable queue receives the mapped value — best-effort keeps
            // the original (ledger DEVIATIONS).
            let mut delivery = msg.clone();
            if let Some(prepare_generation) = &sub.prepare_generation {
                match prepare_generation(msg.clone(), generation) {
                    Some(mapped) => delivery = mapped,
                    None => continue,
                }
            }
            if let Some(prepare) = &sub.prepare {
                match prepare(msg.clone()) {
                    Some(mapped) => delivery = mapped,
                    None => continue,
                }
            }
            if let Some(queue) = &sub.queue {
                queue.push(delivery, generation);
                continue;
            }
            if let Some(buffer) = &sub.best_effort {
                buffer.deliver(msg.clone(), bus::is_turn_boundary_event(&msg));
            }
        }
    }
}