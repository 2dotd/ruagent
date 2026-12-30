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

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, RwLock};
use std::time::{Duration, Instant};

use ruagent_core::chat::{
    detect_mime_type, format_dimension_note, is_supported_mime_type, is_text_file,
    process_attachment_with_metadata, read_file_for_inline, Document, DocumentSource, MessageFile,
    MessagePart, MessagePartType, MAX_INLINE_FILE_SIZE,
};
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_core::{Error, Result};
use ruagent_hooks::builtins::SnapshotController;
use ruagent_runtime::runtime::event::AgentContext;
use ruagent_runtime::runtime::loop_steps::{
    TURN_END_REASON_CANCELED, TURN_END_REASON_ERROR, TURN_END_REASON_NORMAL,
};
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_runtime::runtime::message_queue::{is_recall, QueuedMessage};
use ruagent_runtime::runtime::modelcatalog;
use ruagent_runtime::runtime::{
    ElicitationAction, Event, EventSink, PermissionsInfo, Runtime, ERR_UNSUPPORTED,
};
use ruagent_runtime::session::{
    store::Store, Message, Session, SharedSession, TitleSource, TitleState,
};
use ruagent_runtime::sessiontitle;
use ruagent_support::effort::Level;
use ruagent_support::shellpath;
use ruagent_tools::status::ToolsetStatus;
use ruagent_tui::messages::Attachment;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::bus;
use crate::eventmerge;
use crate::stream_guard::{StreamGuard, StreamGuardHandle};
use crate::subscriber::{
    wait_for_shutdown, BestEffortBuffer, EventQueue, EventSubscriber, SubscribeOptions,
    SubscriberRegistry, SUBSCRIBER_BUFFER_SIZE, TICK,
};
use crate::undo::{
    snapshot_result, SharedSnapshotController, UndoSnapshotResult, ERR_NOTHING_TO_UNDO,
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
    /// Go `select { case a.events <- v: default: }` — never blocks: drops
    /// the item when the buffer is full or a stop already fired. Used by
    /// `pump_to_events` (Go's non-blocking send), unlike [`Channel::send`]
    /// which blocks like Go's plain `ch <- v`.
    fn try_send(&self, item: T, stops: &[&CancellationToken]) -> bool {
        let mut q = self.mu.lock().expect("channel mutex poisoned");
        if stops.iter().any(|s| s.is_cancelled()) {
            return false;
        }
        if self.closed.load(Ordering::SeqCst) || q.len() >= self.capacity {
            return false;
        }
        q.push_back(item);
        self.cv.notify_all();
        true
    }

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
            q = self
                .cv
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
            q = self
                .cv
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

/// Go `activeTitleJob` (app.go:45): one in-flight title generation.
pub(crate) struct ActiveTitleJob {
    /// Go `cancel context.CancelFunc` — the job-scoped cancel; the job ctx
    /// outlives its parent via `WithoutCancel` (see [`App::start_title_job`]).
    pub(crate) cancel: CancellationToken,
    /// Go `showSpin`: a visible (spinner) job — its completion clears the
    /// spinner even when nothing was persisted.
    pub(crate) show_spin: bool,
    /// Go `manual`: a user-initiated job; only manual jobs supersede other
    /// jobs (and only auto ones).
    pub(crate) manual: bool,
    /// Go `version`: the session title version when the job started — the
    /// persist must still match it, and the completion event compares
    /// against it.
    pub(crate) version: i64,
}

/// Go `ErrTitleGenerating` (app.go:2079): returned when a title is requested
/// while a job is already in flight for the session.
#[derive(Debug, thiserror::Error)]
#[error("title generation in progress, please wait")]
pub struct TitleGeneratingError;

/// Go `resolveAttachedFile`: maps user input to one recorded attachment
/// path.
pub(crate) fn resolve_attached_file(attached: &[String], path: &str) -> anyhow::Result<String> {
    let path = path.trim();
    if path.is_empty() {
        anyhow::bail!("no file specified");
    }
    if attached.is_empty() {
        anyhow::bail!("no files are attached to this session");
    }
    if attached.iter().any(|p| p == path) {
        return Ok(path.to_string());
    }
    if let Ok(abs) = std::path::absolute(path) {
        let abs = abs.to_string_lossy();
        if let Some(p) = attached.iter().find(|p| **p == abs) {
            return Ok(p.clone());
        }
    }
    let matches: Vec<&String> = attached
        .iter()
        .filter(|c| {
            std::path::Path::new(c.as_str())
                .file_name()
                .is_some_and(|b| b == path)
        })
        .collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => anyhow::bail!("file is not attached to this session: {path}"),
        many => anyhow::bail!(
            "{path:?} matches {} attached files, use the full path",
            many.len()
        ),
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
    /// Go `eventsDone`: fires when `stopEvents` runs (Start's AfterFunc),
    /// or when the New ctx is cancelled (child token).
    stop_token: CancellationToken,
    /// Go `throttleDuration` in milliseconds — atomic so the
    /// `fanout_test.go` port can shorten it through the shared `Arc<App>`.
    pub(crate) throttle_duration_ms: AtomicU64,
    exit_after_first_response: bool,
    read_only: bool,
    /// Go `titleGen` (nil for remote runtimes): the local title generator.
    title_gen: Option<Arc<dyn sessiontitle::Source>>,
    /// Go `titleJobs` guarded by `titleMu`: in-flight title jobs per session.
    /// Go also holds `titleMu` around the `UpdateSessionTitle` persist; the
    /// Rust persist path takes no lock (matching the pre-existing pattern —
    /// ledger DEVIATIONS), so this lock only guards the map.
    title_jobs: Mutex<HashMap<String, Arc<ActiveTitleJob>>>,
    /// Go `eventGeneration atomic.Uint64`.
    event_generation: Arc<AtomicU64>,
    /// Go `streamGuard` (set via `WithStreamGuard`): the embedder's lock,
    /// held for the duration of every direct RunStream call (#3590).
    stream_guard: Option<Arc<dyn StreamGuard>>,
    /// Go `cancel`: the in-flight run's cancellation, kept so Stop /
    /// NewSession / ReplaceSession can cancel it. Consumed (take + cancel)
    /// by `new_session`/`replace_session`; Stop lands with a later slice.
    run_cancel: Mutex<Option<CancellationToken>>,
    /// Go `ctx func() context.Context`: New stores
    /// `WithoutCancel(ctx)`; `new_session` re-emits startup info through
    /// the provider (ledger DEVIATIONS: the ctx is stored, `without_cancel`
    /// is derived at each use).
    base_ctx: Context,
    /// Go `snapshotController` (set via `WithSnapshotController`): drives
    /// /undo, /snapshots, /reset; None for runtimes that don't capture
    /// snapshots.
    snapshot_controller: Option<SharedSnapshotController>,
    /// Go `currentAgentModel`: tracks the current agent's model ID from
    /// AgentInfoEvent (`TrackCurrentAgentModel`).
    current_agent_model: Mutex<String>,
    start_once: Once,
    /// Go `subsMu` + `subs`.
    pub(crate) registry: Arc<SubscriberRegistry>,
    /// Go `fanoutOnce`.
    fanout_started: AtomicBool,
    /// Receiver of [`App::inject_user_message`] (the TUI adapter). Go sends
    /// the TUI `SendMsg` over the event bus, which in Rust carries only
    /// runtime events (ledger DEVIATIONS).
    user_message_sink: Mutex<Option<UserMessageSink>>,
}

/// Receives TUI `SendMsg`s injected by [`App::inject_user_message`].
pub type UserMessageSink = Arc<dyn Fn(ruagent_tui::messages::SendMsg) + Send + Sync>;

/// Option for creating a new App (Go `Opt`). The title-generator option
/// lands with the title slice (ledger).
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
    /// Go `WithTitleGenerator`. DEVIATION (ledger): Go normalizes a typed-nil
    /// `*sessiontitle.Generator` to a nil interface here; `Arc<dyn Source>`
    /// has no typed nil, so callers pass `None` (no Opt) instead.
    WithTitleGenerator(Arc<dyn sessiontitle::Source>),
    /// Go `WithStreamGuard`.
    StreamGuard(Arc<dyn StreamGuard>),
    /// Go `WithSnapshotController`.
    SnapshotController(Arc<dyn SnapshotController>),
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
    /// Go `WithSnapshotController`: pass the same controller to the runtime
    /// (Go `runtime.WithAutoInjector`) so the instance that captures the
    /// checkpoints is the one the TUI commands drive.
    pub fn snapshot_controller(controller: Arc<dyn SnapshotController>) -> Self {
        Opt::SnapshotController(controller)
    }
    /// Go `WithTitleGenerator` (typed-nil normalization has no Rust
    /// equivalent — see the variant doc).
    pub fn with_title_generator(gen: Arc<dyn sessiontitle::Source>) -> Self {
        Opt::WithTitleGenerator(gen)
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
            Opt::WithTitleGenerator(gen) => app.title_gen = Some(gen),
            Opt::StreamGuard(guard) => app.stream_guard = Some(guard),
            Opt::SnapshotController(controller) => app.snapshot_controller = Some(controller),
        }
    }
}

impl App {
    /// Go `New`: the bus stop token is a child of `ctx` (Go
    /// `context.WithCancel(ctx)`), so cancelling the New ctx also stops the
    /// shared bus and unblocks detached producers.
    pub fn new(
        ctx: &Context,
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
            stop_token: ctx.cancel.child_token(),
            throttle_duration_ms: AtomicU64::new(DEFAULT_THROTTLE_DURATION.as_millis() as u64),
            exit_after_first_response: false,
            read_only: false,
            title_gen: None,
            title_jobs: Mutex::new(HashMap::new()),
            event_generation: Arc::new(AtomicU64::new(0)),
            stream_guard: None,
            run_cancel: Mutex::new(None),
            base_ctx: ctx.without_cancel(),
            snapshot_controller: None,
            current_agent_model: Mutex::new(String::new()),
            start_once: Once::new(),
            registry: Arc::new(SubscriberRegistry::default()),
            fanout_started: AtomicBool::new(false),
            user_message_sink: Mutex::new(None),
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
                        .enable_all()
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
            this.runtime
                .on_tools_changed(Some(Arc::new(move |event: Event| {
                    if let Some(app) = weak.upgrade() {
                        app.send_event(&tools_ctx, event);
                    }
                })));

            // Go: background events are forwarded with `backgroundCtx`,
            // which is `eventContext(ctx)` only for runtimes implementing
            // RetireBackgroundEvents (probed via `is_remote_runtime`, ledger
            // DEVIATIONS). Go prefers `OnBackgroundEventWithContext` when the
            // runtime implements it; the trait defaults are no-ops, so both
            // are registered — plain first, then contextual — and a runtime
            // implementing both keeps the contextual one (LocalRuntime's
            // setters clear each other, runtime.go:1457-1470).
            let weak = Arc::downgrade(&this);
            let bg_ctx = if this.runtime.is_remote_runtime() {
                this.event_context(ctx)
            } else {
                ctx.clone()
            };
            this.runtime
                .on_background_event(Some(Arc::new(move |event: Event| {
                    if let Some(app) = weak.upgrade() {
                        app.send_event(&bg_ctx, event);
                    }
                })));
            let weak = Arc::downgrade(&this);
            this.runtime.on_background_event_with_context(Some(Arc::new(
                move |origin: &Context, event: Event| {
                    if let Some(app) = weak.upgrade() {
                        // Go: a.sendEvent(context.WithoutCancel(origin), event)
                        app.send_event(&origin.without_cancel(), event);
                    }
                },
            )));

            // Go: forward elicitation requests raised anywhere in the
            // runtime — including background-job sub-sessions whose
            // RunStream has no live UI reading their own events channel —
            // so they always reach the TUI as a dialog (#3584). Same
            // plain-then-contextual registration as the background sink.
            let weak = Arc::downgrade(&this);
            let elicitation_ctx = ctx.clone();
            this.runtime
                .on_elicitation_request(Some(Arc::new(move |event: Event| {
                    if let Some(app) = weak.upgrade() {
                        app.send_event(&elicitation_ctx, event);
                    }
                })));
            let weak = Arc::downgrade(&this);
            this.runtime
                .on_elicitation_request_with_context(Some(Arc::new(
                    move |origin: &Context, event: Event| {
                        if let Some(app) = weak.upgrade() {
                            app.send_event(origin, event);
                        }
                    },
                )));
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
        let _ = self.bus.send(stamped, &[&ctx.cancel, &self.stop_token]);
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
    pub fn retire_events(self: &Arc<Self>) {
        let generation = self.event_generation.fetch_add(1, Ordering::SeqCst) + 1;
        // Go: `if canceler, ok := a.runtime.(interface{ CancelElicitations()
        // }); ok { canceler.CancelElicitations() }` — the Rust trait default
        // is a no-op, which is exactly the probe-miss semantics, so the call
        // is unconditional.
        self.runtime.cancel_elicitations();
        for sub in self.registry.snapshot() {
            if let Some(queue) = &sub.queue {
                queue.retire(generation);
            }
        }
        // Go: `if retire, ok := a.runtime.(interface{ RetireBackgroundEvents()
        // }); ok` — only remote.Runtime implements it
        // (remote_runtime.go:1336), and `is_remote_runtime` is the trait
        // marker for exactly that runtime set. DEVIATION (ledger): a future
        // non-remote runtime implementing background retirement would need a
        // dedicated probe instead.
        if self.runtime.is_remote_runtime() {
            self.runtime.retire_background_events();
            // Go: `ctx := a.eventContext(a.ctx()); a.runtime.OnBackgroundEvent
            // (func(event runtime.Event) { a.sendEvent(ctx, event) })`
            let weak = Arc::downgrade(self);
            let ctx = self.event_context(&self.base_ctx);
            self.runtime
                .on_background_event(Some(Arc::new(move |event: Event| {
                    if let Some(app) = weak.upgrade() {
                        app.send_event(&ctx, event);
                    }
                })));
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
    /// a past session). Retires the old conversation's deliveries, cancels
    /// the in-flight run and clears the pending first message so it is not
    /// re-sent on re-init, applies stored model overrides, then re-emits
    /// startup info so the sidebar shows agent/tools info for the new
    /// session.
    pub fn replace_session(self: &Arc<Self>, ctx: &Context, session: SharedSession) {
        self.retire_events();
        if let Some(cancel) = self
            .run_cancel
            .lock()
            .expect("run cancel lock poisoned")
            .take()
        {
            cancel.cancel();
        }
        let swapped = Arc::clone(&session);
        *self.session.write().expect("session lock poisoned") = session;
        *self
            .first_message
            .lock()
            .expect("first message lock poisoned") = (None, String::new());
        // Go: apply stored model overrides from the loaded session, then
        // re-emit startup info through the caller's ctx (not a.ctx()):
        // loading a session happens with the loader's context.
        self.apply_session_model_overrides(ctx, &swapped);
        self.re_emit_startup_info(ctx);
    }

    /// Go `applySessionModelOverrides`: applies any stored model overrides
    /// from a loaded session. Sessions without overrides (or runtimes
    /// without model switching) skip; per-agent failures log a warning
    /// event but keep the session usable with default models.
    fn apply_session_model_overrides(&self, ctx: &Context, sess: &SharedSession) {
        let (overrides, _) = sess
            .read()
            .expect("session lock poisoned")
            .model_state_snapshot();
        if overrides.is_empty() {
            // Go: slog.Debug "No model overrides to apply from session".
            return;
        }
        if !self.runtime.supports_model_switching() {
            // Go: slog.Debug "Runtime does not support model switching,
            // skipping overrides".
            return;
        }
        for (agent_name, model_ref) in &overrides {
            // Go: slog.Info on success; on failure slog.Warn +
            // sendEvent(Warning) — the session can still be used with
            // default models.
            if let Err(err) = self.runtime.set_agent_model(ctx, agent_name, model_ref) {
                self.send_event(
                    ctx,
                    Event::warning(
                        &format!("Failed to apply model override for agent {agent_name:?}: {err}"),
                        agent_name,
                    ),
                );
            }
        }
    }

    /// Go `NewSession` (/new): retires the current conversation, cancels any
    /// in-flight run, replaces the session with a fresh one that preserves
    /// the user-controlled flags (tools-approved, safety policy + its
    /// toggle-back memory, hidden tool results, working dir) and clears the
    /// pending first message.
    ///
    /// DEVIATION (ledger): Go's `TestApp_NewSession_WithNilSession` builds
    /// an App with `session: nil`; the Rust field is a non-nullable
    /// `RwLock<SharedSession>`, so the nil path does not exist here.
    pub fn new_session(self: &Arc<Self>) {
        self.retire_events();
        if let Some(cancel) = self
            .run_cancel
            .lock()
            .expect("run cancel lock poisoned")
            .take()
        {
            cancel.cancel();
        }
        // Preserve user-controlled session flags so they don't reset to
        // default on /new. WithSafetyPolicy("") (Legacy) is a no-op, so a
        // legacy session keeps relying on ToolsApproved alone; an explicit
        // strict/balanced choice — which leaves ToolsApproved=false — must
        // be carried over or /new silently falls back to legacy behavior.
        let current = self.session();
        let prior = current.read().expect("session lock poisoned");
        let mut sess = Session::new()
            .with_tools_approved(prior.is_tools_approved())
            .with_safety_policy(prior.get_safety_policy())
            .with_working_dir(prior.working_dir.clone());
        // Go has no WithHideToolResults/WithPriorSafetyPolicy option; the
        // fields are written before the session is published, matching Go's
        // unshared-write comment.
        sess.hide_tool_results = prior.hide_tool_results;
        // Preserving the toggle memory keeps an autonomous escalation able
        // to toggle back to its prior mode.
        sess.prior_safety_policy = prior.prior_safety_policy;
        drop(prior);
        *self.session.write().expect("session lock poisoned") = sess.shared();
        // Clear first message so it won't be re-sent on re-init.
        *self
            .first_message
            .lock()
            .expect("first message lock poisoned") = (None, String::new());
        // Re-emit startup info so the sidebar shows agent/tools info in the
        // new session. Go uses a.ctx() (WithoutCancel of the New ctx).
        self.re_emit_startup_info(&self.base_ctx);
    }

    /// Go `reEmitStartupInfo`: resets and re-emits startup info (agent,
    /// team, tools) through the events channel so the sidebar updates.
    /// `pub(crate)`: `session_lifecycle_test.go` drives it directly as a
    /// test entry point, as Go's in-package test does.
    pub(crate) fn re_emit_startup_info(&self, ctx: &Context) {
        let ctx = self.ensure_event_context(ctx);
        self.runtime.reset_startup_info();
        // Snapshot before handing off to the background goroutine so a
        // later ReplaceSession cannot race with this read.
        let sess = self.session();
        let runtime = Arc::clone(&self.runtime);
        let emit_ctx = ctx.clone();
        self.pump_to_events(&ctx, move |sink| {
            // Go's `EmitStartupInfo` is synchronous; the trait method is
            // async, so the pump's emit thread drives it on a dedicated
            // current-thread runtime (ledger DEVIATIONS).
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build startup-info runtime");
            rt.block_on(runtime.emit_startup_info(&emit_ctx, &sess, &sink));
        });
    }

    /// Go `pumpToEvents`: runs emit (which produces events into the supplied
    /// sink) in a background goroutine and forwards everything it emits to
    /// the app's events channel, without blocking the caller.
    ///
    /// DEVIATIONS (ledger): Go's intermediate channel has capacity 10;
    /// [`EventSink::channel`] is unbounded, so the seam has no bound. Go's
    /// stamp is generation-only (no operation tag) — mirrored here with
    /// `operation: 0`. The send is non-blocking (Go `select … default`):
    /// events drop when the bus is full instead of waiting.
    fn pump_to_events(&self, ctx: &Context, emit: impl FnOnce(EventSink) + Send + 'static) {
        let bus = Arc::clone(&self.bus);
        let event_generation = Arc::clone(&self.event_generation);
        let stop_token = self.stop_token.clone();
        let pump_ctx = ctx.clone();
        std::thread::Builder::new()
            .name("app-pump-events".into())
            .spawn(move || {
                let (sink, mut rx) = EventSink::channel();
                std::thread::Builder::new()
                    .name("app-pump-emit".into())
                    .spawn(move || emit(sink))
                    .expect("spawn pump emit thread");
                // Go: for event := range ch (closes when emit returns and
                // the sink drops).
                while let Some(event) = rx.blocking_recv() {
                    // Go: if ctx.Err() != nil { continue }
                    if pump_ctx.cancel.is_cancelled() {
                        continue;
                    }
                    let stamped = bus::Stamped {
                        // Go: a.stampEvent stamps the generation only.
                        generation: pump_ctx
                            .value::<bus::Generation>()
                            .map(|g| g.0)
                            .unwrap_or_else(|| event_generation.load(Ordering::SeqCst)),
                        operation: 0,
                        event,
                    };
                    // Go: select { case a.events <- …: case <-ctx.Done():
                    // case <-a.eventsDone: default: } — drop when full or
                    // stopped, never block.
                    let _ = bus.try_send(stamped, &[&pump_ctx.cancel, &stop_token]);
                }
            })
            .expect("spawn pump thread");
    }

    // --- snapshots (Go pkg/app/undo.go) -----------------------------------
    //
    // DEVIATIONS (ledger): the hooks `SnapshotController` trait methods are
    // async while Go's are synchronous, so the App-facing methods bridge
    // with a dedicated current-thread runtime and stay synchronous. Go's
    // `a.session == nil` guards have no Rust counterpart: the session field
    // is non-nullable.

    /// Go `SnapshotsEnabled`: reports whether automatic shadow-git snapshots
    /// are active. A controller-capability question — it does not depend on
    /// having an active session attached.
    pub fn snapshots_enabled(&self) -> bool {
        self.snapshot_controller
            .as_ref()
            .is_some_and(|controller| controller.enabled())
    }

    /// Go `UndoLastSnapshot`: restores the files captured in the most
    /// recent snapshot checkpoint for the current session.
    pub fn undo_last_snapshot(&self, ctx: &Context) -> anyhow::Result<UndoSnapshotResult> {
        let Some(controller) = self.snapshot_controller.clone() else {
            return Err(anyhow::anyhow!(ERR_NOTHING_TO_UNDO));
        };
        let sess = self.session();
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        let cwd = self.snapshot_cwd(&sess);
        let result = controller.undo_last(ctx, &session_id, &cwd);
        Self::block_on_snapshot(result)
    }

    /// Go `ListSnapshots`: returns the file count of every snapshot captured
    /// during the current session, oldest first. Empty when no snapshots
    /// exist or no controller is configured.
    pub fn list_snapshots(&self) -> Vec<usize> {
        let Some(controller) = self.snapshot_controller.clone() else {
            return Vec::new();
        };
        let sess = self.session();
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        controller
            .list(&session_id)
            .into_iter()
            .map(|info| info.files)
            .collect()
    }

    /// Go `ResetSnapshot`: reverts every checkpoint past index `keep` so the
    /// workspace returns to the state captured at that snapshot. `keep == 0`
    /// resets to the original pre-agent state.
    pub fn reset_snapshot(&self, ctx: &Context, keep: usize) -> anyhow::Result<UndoSnapshotResult> {
        let Some(controller) = self.snapshot_controller.clone() else {
            return Err(anyhow::anyhow!(ERR_NOTHING_TO_UNDO));
        };
        let sess = self.session();
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        let cwd = self.snapshot_cwd(&sess);
        let result = controller.reset(ctx, &session_id, &cwd, keep);
        Self::block_on_snapshot(result)
    }

    /// Go `snapshotCwd`: sessions carry their own WorkingDir; when empty,
    /// fall back to the process working directory so snapshot commands keep
    /// working in setups that don't propagate one.
    fn snapshot_cwd(&self, sess: &SharedSession) -> String {
        let wd = sess
            .read()
            .expect("session lock poisoned")
            .working_dir
            .clone();
        if !wd.is_empty() {
            return wd;
        }
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Bridges an async snapshot-controller call into the synchronous App
    /// surface (ledger DEVIATIONS).
    fn block_on_snapshot(
        result: impl std::future::Future<Output = anyhow::Result<(usize, bool)>>,
    ) -> anyhow::Result<UndoSnapshotResult> {
        snapshot_result(Self::block_on_local(result))
    }

    // --- permissions (Go app.go PermissionsInfo / HasPermissions) ---------

    /// Go `DropAttachedFile`: removes one recorded attachment (matched by
    /// exact path, absolute path, or unique base name) and syncs the store.
    /// Go's "no active session" branch has no Rust counterpart (the session
    /// field is non-nullable).
    pub fn drop_attached_file(&self, _ctx: &Context, path: &str) -> anyhow::Result<String> {
        let sess = self.session();
        let attached = sess
            .read()
            .expect("session lock poisoned")
            .attached_files_snapshot();
        let resolved = resolve_attached_file(&attached, path)?;
        let snapshot = {
            let mut guard = sess.write().expect("session lock poisoned");
            if !guard.remove_attached_file(&resolved) {
                anyhow::bail!("file is not attached to this session: {resolved}");
            }
            guard.clone()
        };
        let store = self.runtime.session_store();
        if let Err(err) = Self::block_on(store.update_session(&snapshot)) {
            tracing::warn!(
                session_id = %snapshot.id,
                path = %resolved,
                error = %err,
                "Failed to sync session store after dropping attachment"
            );
        }
        Ok(resolved)
    }

    /// Go `PermissionsInfo`: combined permissions info from team and
    /// session. `None` when no permissions are configured at either level.
    /// Session-level permissions are listed first (they take priority).
    pub fn permissions_info(&self) -> Option<PermissionsInfo> {
        // Go: team-level permissions from the runtime.
        let team = self.runtime.permissions_info();
        // Go: session-level permissions.
        let perms = self
            .session()
            .read()
            .expect("session lock poisoned")
            .permissions
            .clone();
        let session = perms
            .filter(|p| !p.allow.is_empty() || !p.ask.is_empty() || !p.deny.is_empty())
            .map(|p| PermissionsInfo {
                allow: p.allow,
                ask: p.ask,
                deny: p.deny,
            });
        match (team, session) {
            (None, None) => None,
            (Some(team), None) => Some(team),
            (None, Some(session)) => Some(session),
            (Some(team), Some(session)) => Some(PermissionsInfo {
                allow: [session.allow, team.allow].concat(),
                ask: [session.ask, team.ask].concat(),
                deny: [session.deny, team.deny].concat(),
            }),
        }
    }

    /// Go `HasPermissions`: true if any permissions are configured (team or
    /// session level).
    pub fn has_permissions(&self) -> bool {
        self.permissions_info().is_some()
    }

    // --- model state (Go app.go CurrentAgentModel / SetCurrentAgentModel /
    // AvailableModels / SupportsModelSwitching) -----------------------------

    /// Go `CurrentAgentModel`: the model ID for the current agent — the
    /// tracked model from AgentInfoEvent, falling back to session overrides.
    /// Empty when no model information is available (fail-open scenario).
    pub fn current_agent_model(&self, ctx: &Context) -> String {
        let tracked = self
            .current_agent_model
            .lock()
            .expect("current agent model lock poisoned")
            .clone();
        if !tracked.is_empty() {
            return tracked;
        }
        // Fallback to session overrides.
        let agent_name = self.runtime.current_agent_name(ctx);
        self.session()
            .read()
            .expect("session lock poisoned")
            .agent_model_override(&agent_name)
            .unwrap_or_default()
            .to_string()
    }

    /// Go `TrackCurrentAgentModel`: updates the tracked model ID for the
    /// current agent. Called when an AgentInfoEvent is received from the
    /// runtime.
    pub fn track_current_agent_model(&self, model: &str) {
        *self
            .current_agent_model
            .lock()
            .expect("current agent model lock poisoned") = model.to_string();
    }

    /// Go `SwitchAgent`: switches the currently active agent for subsequent
    /// user messages. DEVIATION (ledger): Go is called from the Bubble Tea
    /// event loop with no context ("a TUI-root boundary") and uses `a.ctx()`;
    /// the Rust port passes the App's `base_ctx`.
    pub fn switch_agent(&self, agent_name: &str) -> Result<()> {
        self.runtime.set_current_agent(&self.base_ctx, agent_name)
    }

    /// Go `SetCurrentAgentModel`: sets the model for the current agent and
    /// persists the override in the session. Errors when model switching is
    /// not supported by the runtime. An empty `model_ref` clears the
    /// override and restores the agent's default model.
    pub fn set_current_agent_model(&self, ctx: &Context, model_ref: &str) -> anyhow::Result<()> {
        let agent_name = self.runtime.current_agent_name(ctx);
        // Set the model override on the runtime (empty model_ref clears it).
        if let Err(err) = self.runtime.set_agent_model(ctx, &agent_name, model_ref) {
            if Self::is_unsupported(&err) {
                return Err(anyhow::anyhow!(
                    "model switching not supported by this runtime"
                ));
            }
            return Err(err.into());
        }
        {
            let session = self.session();
            let mut sess = session.write().expect("session lock poisoned");
            sess.set_agent_model_override(&agent_name, model_ref);
        }
        // Go: slog.DebugContext on set/clear — the app crate has no logger
        // seam yet (ledger DEVIATIONS), so the log lines are skipped.
        // Persist the session. Go checks `store != nil`; the Rust trait's
        // `session_store` always returns one (ledger DEVIATIONS).
        let store = self.runtime.session_store();
        let session = self.session();
        let guard = session.read().expect("session lock poisoned");
        Self::block_on(store.update_session(&guard))
            .map_err(|err| anyhow::anyhow!("failed to persist model override: {err}"))?;
        drop(guard);
        // Re-emit startup info so the sidebar updates with the new model.
        self.re_emit_startup_info(ctx);
        Ok(())
    }

    /// Go `AvailableModels`: the list of models available for selection.
    /// Empty when model switching is not supported (Go's nil).
    pub fn available_models(&self, ctx: &Context) -> Vec<modelcatalog::ModelChoice> {
        if !self.runtime.supports_model_switching() {
            // Go: slog.DebugContext "App available models skipped; model
            // switching unsupported" — no logger seam, skipped.
            return Vec::new();
        }
        let agent_name = self.runtime.current_agent_name(ctx);
        let (overrides, custom_refs) = self
            .session()
            .read()
            .expect("session lock poisoned")
            .model_state_snapshot();
        let current_ref = overrides.get(&agent_name).cloned().unwrap_or_default();
        let base = self.runtime.available_models(ctx);
        modelcatalog::decorate_model_choices(&base, &current_ref, &custom_refs)
    }

    /// Go `SupportsModelSwitching`: true when the runtime supports model
    /// switching.
    pub fn supports_model_switching(&self) -> bool {
        self.runtime.supports_model_switching()
    }

    /// Go `CurrentAgentCommands`: the active agent's slash commands.
    pub fn current_agent_commands(&self, ctx: &Context) -> ruagent_config::types::Commands {
        self.runtime.current_agent_info(ctx).commands
    }

    /// Go `LookupCommand`: the configured command for a `/name rest` input
    /// and its trailing arguments, so callers can act on command metadata
    /// (e.g. `agent:` switching) before resolving it.
    pub fn lookup_command(
        &self,
        ctx: &Context,
        user_input: &str,
    ) -> Option<(ruagent_config::types::Command, String)> {
        ruagent_runtime::runtime::commands::lookup_command(ctx, self.runtime.as_ref(), user_input)
    }

    /// Go `ResolveCommand`: expands a /command into its prompt text (JS
    /// expressions, then `!tool()` output); other input is returned as is.
    pub fn resolve_command(&self, ctx: &Context, user_input: &str) -> String {
        Self::block_on(ruagent_runtime::runtime::commands::resolve_command(
            ctx,
            self.runtime.as_ref(),
            user_input,
        ))
    }

    /// Go `RunSkillFork`: runs a `context: fork` skill (see
    /// [`App::skill_command_fork`]) as an isolated sub-session, forwarding its
    /// events. Failures surface as an `Error` event; a stream stop is
    /// synthesized when the fork never emitted one so the session goes idle.
    /// Go's `cancel` parameter folds into `ctx.cancel` (as in [`App::run`]).
    pub fn run_skill_fork(
        self: &Arc<Self>,
        ctx: &Context,
        skill_name: &str,
        task: &str,
        _attachments: &[Attachment],
    ) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self.run_cancel.lock().expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        let args = ruagent_tools::builtin::skills::RunSkillArgs {
            name: skill_name.to_string(),
            task: task.to_string(),
        };
        std::thread::Builder::new()
            .name("app-skill-fork".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("app skill-fork runtime");
                rt.block_on(async {
                    let skill = args.name.clone();
                    let (sink, mut rx) = EventSink::channel();
                    let runtime = Arc::clone(&this.runtime);
                    let fork_ctx = ctx.clone();
                    let fork_sess = Arc::clone(&sess);
                    let fork = tokio::spawn(async move {
                        runtime
                            .run_skill_fork_for_session(&fork_ctx, &fork_sess, args, &sink)
                            .await
                    });
                    // Unlike forward_run_stream_events' root-only rule, every
                    // event here belongs to the fork's own sub-session.
                    let (mut saw_stop, mut last_session_id, mut agent_name) =
                        (false, String::new(), String::new());
                    while let Some(event) = rx.recv().await {
                        if let Some(id) = bus::session_id_of(&event).filter(|id| !id.is_empty()) {
                            last_session_id = id.to_string();
                        }
                        if !event.agent_name().is_empty() {
                            agent_name = event.agent_name().to_string();
                        }
                        let is_stop = matches!(event, Event::StreamStopped { .. });
                        saw_stop |= is_stop;
                        if ctx.is_cancelled() {
                            if is_stop {
                                this.send_event(&ctx.without_cancel(), event);
                            }
                            continue;
                        }
                        this.send_event(&ctx, event);
                    }
                    let failure = match fork.await {
                        Ok(Ok(result)) if result.is_error => Some(result.output),
                        Ok(Ok(_)) => None,
                        Ok(Err(err)) if Self::is_unsupported(&err) => Some(format!(
                            "Skill {skill:?} cannot run: this runtime does not support fork-mode skills."
                        )),
                        Ok(Err(err)) => Some(format!("Skill {skill:?} failed: {err}")),
                        Err(join) => Some(format!("Skill {skill:?} failed: {join}")),
                    };
                    let failed = failure.is_some();
                    if let Some(message) = failure {
                        this.send_event(
                            &ctx,
                            Event::Error {
                                session_id: String::new(),
                                error: message,
                                code: String::new(),
                            },
                        );
                    }
                    if !saw_stop {
                        let id = if last_session_id.is_empty() {
                            sess.read().expect("session lock poisoned").id.clone()
                        } else {
                            last_session_id
                        };
                        this.synthesize_stream_stopped(&ctx, &id, &agent_name, failed);
                    }
                });
            })
            .expect("spawn app skill-fork thread");
    }

    /// Go `ResolveInput`: skill commands first, then agent commands.
    pub fn resolve_input(&self, ctx: &Context, input: &str) -> String {
        match self.resolve_skill_command(ctx, input) {
            Err(err) => format!("Error loading skill: {err}"),
            Ok(resolved) if !resolved.is_empty() => resolved,
            Ok(_) => self.resolve_command(ctx, input),
        }
    }

    /// Go `AgentConfigInfo`: the agent inspector view of `agent_name`;
    /// default (empty) when the runtime cannot inspect agents (remote).
    pub fn agent_config_info(
        &self,
        ctx: &Context,
        agent_name: &str,
    ) -> ruagent_runtime::runtime::inspection::AgentConfigInfo {
        Self::block_on(self.runtime.agent_config_info(ctx, agent_name)).unwrap_or_default()
    }

    /// Go `CurrentModelConfigs`: the base configs of the current agent's
    /// effective models; empty when the runtime holds no local agent.
    pub fn current_model_configs(&self) -> Vec<ruagent_model::provider::contracts::Config> {
        let Some(current) = self.runtime.current_agent_handle() else {
            return Vec::new();
        };
        current
            .effective_models()
            .iter()
            .filter_map(|model| {
                ruagent_model::provider::contracts::base_config_of(model.as_ref()).cloned()
            })
            .collect()
    }

    /// Go `InjectUserMessage`: delivers `content` to the TUI as a `SendMsg`
    /// so it runs through the normal send path (shown in the transcript,
    /// queued if busy, run immediately if idle). The recall flag comes from
    /// `ctx`. No-op until a sink is registered.
    pub fn inject_user_message(&self, ctx: &Context, content: &str) {
        let sink = self
            .user_message_sink
            .lock()
            .expect("user message sink lock poisoned")
            .clone();
        if let Some(sink) = sink {
            sink(ruagent_tui::messages::SendMsg {
                content: content.to_string(),
                recall: is_recall(ctx),
                ..Default::default()
            });
        }
    }

    /// Registers (or clears) the [`App::inject_user_message`] receiver.
    pub fn set_user_message_sink(&self, sink: Option<UserMessageSink>) {
        *self
            .user_message_sink
            .lock()
            .expect("user message sink lock poisoned") = sink;
    }

    /// Go `ContextBreakdown`: the estimated context-window composition of
    /// the current session; `ErrUnsupported` when the runtime cannot compute
    /// it (remote runtimes).
    pub fn context_breakdown(
        &self,
        ctx: &Context,
    ) -> Result<ruagent_runtime::runtime::context_breakdown::ContextBreakdown> {
        let sess = self.session();
        Self::block_on(self.runtime.context_breakdown(ctx, &sess))
    }

    /// Go `RefreshModelsCatalog`: refetches the models.dev catalog backing
    /// model discovery; `ErrUnsupported` on runtimes without one.
    pub fn refresh_models_catalog(&self, ctx: &Context) -> Result<()> {
        Self::block_on(self.runtime.refresh_models_catalog(ctx))
    }

    /// Go `ResolveInputForSession`. Commands resolve against the current
    /// agent (session-scoped lookup not ported), so `sess` only documents
    /// the caller's intent.
    pub fn resolve_input_for_session(
        &self,
        ctx: &Context,
        _sess: &SharedSession,
        input: &str,
    ) -> String {
        self.resolve_input(ctx, input)
    }

    /// Go `CurrentAgentSkills`: the available skills when skills are enabled
    /// for the current agent.
    pub fn current_agent_skills(&self) -> Vec<ruagent_tools::skills::Skill> {
        self.runtime
            .current_agent_skills_toolset()
            .map(|st| st.skills())
            .unwrap_or_default()
    }

    /// Go `ResolveSkillCommand`: `/skill-name args` → the skill body wrapped
    /// for the agent; `""` when input is not a (non-fork) skill command.
    /// Fork-mode skills are routed by the chat layer via
    /// [`App::skill_command_fork`] instead.
    pub fn resolve_skill_command(&self, ctx: &Context, input: &str) -> anyhow::Result<String> {
        let Some((skill, arg)) = self.find_skill_command(input) else {
            return Ok(String::new());
        };
        if skill.is_fork() {
            return Ok(String::new());
        }
        let content = self
            .runtime
            .read_skill_content(ctx, &self.session(), &skill.name)
            .map_err(|err| anyhow::anyhow!("reading skill {:?}: {err}", skill.name))?;
        Ok(if arg.is_empty() {
            format!(
                "Use the following skill.\n\n<skill name={:?}>\n{content}\n</skill>",
                skill.name
            )
        } else {
            format!(
                "Use the following skill.\n\nUser's request: {arg}\n\n<skill name={:?}>\n{content}\n</skill>",
                skill.name
            )
        })
    }

    /// Go `SkillCommandFork`: `(skill, task)` when input is a slash command
    /// for a `context: fork` skill.
    pub fn skill_command_fork(&self, input: &str) -> Option<(String, String)> {
        let (skill, arg) = self.find_skill_command(input)?;
        skill.is_fork().then_some((skill.name, arg))
    }

    /// Shared `/name args` → skill lookup of the two Go skill resolvers.
    fn find_skill_command(&self, input: &str) -> Option<(ruagent_tools::skills::Skill, String)> {
        let rest = input.strip_prefix('/')?;
        let st = self.runtime.current_agent_skills_toolset()?;
        let (cmd, arg) = rest.split_once(' ').unwrap_or((rest, ""));
        let skill = st.skills().into_iter().find(|s| s.name == cmd)?;
        Some((skill, arg.trim().to_string()))
    }

    /// Go `AttachedFiles`: the current session's attached file paths (the
    /// inventory `drop_attached_file` resolves against).
    pub fn attached_files(&self) -> Vec<String> {
        self.session()
            .read()
            .expect("session lock poisoned")
            .attached_files_snapshot()
    }

    /// Go `EmitStartupInfo`: emits agent, team and toolset info into `events`.
    pub fn emit_startup_info(&self, ctx: &Context, events: &EventSink) {
        let sess = self.session();
        Self::block_on(self.runtime.emit_startup_info(ctx, &sess, events));
    }

    /// Go `ExportHTML`: writes the current session as a standalone HTML file
    /// (default name from title + timestamp when `filename` is empty) and
    /// returns its path.
    pub fn export_html(
        &self,
        ctx: &Context,
        filename: &str,
    ) -> std::result::Result<String, crate::export::ExportError> {
        let description = self.runtime.current_agent_info(ctx).description;
        let sess = self.session();
        let guard = sess.read().expect("session lock poisoned");
        crate::export::session_to_file(Some(&guard), &description, filename)
    }

    /// Go `CurrentMCPPrompts`: the available MCP prompts for the active
    /// agent.
    pub fn current_mcp_prompts(&self, ctx: &Context) -> HashMap<String, PromptInfo> {
        self.runtime.current_mcp_prompts(ctx)
    }

    /// Go `ExecuteMCPPrompt`: executes a named MCP prompt with the provided
    /// arguments.
    pub fn execute_mcp_prompt(
        &self,
        ctx: &Context,
        prompt_name: &str,
        arguments: &HashMap<String, String>,
    ) -> Result<String> {
        self.runtime.execute_mcp_prompt(ctx, prompt_name, arguments)
    }

    // --- agent-tools surface (Go app.go CurrentAgentTools/ToolsetStatuses/
    // RestartToolset/refreshAgentInfo) — ported surface-only: the Go mocks
    // are no-ops and no `pkg/app` test exercises them.

    /// Go `CurrentAgentTools`: the tools available to the current agent.
    /// DEVIATION (ledger): the trait method is async — bridged with
    /// [`App::block_on`] (same constraint as the store assertions).
    pub fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        Self::block_on(self.runtime.current_agent_tools(ctx))
    }

    /// Go `CurrentAgentToolsetStatuses`: lifecycle status for each toolset
    /// of the active agent.
    pub fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        self.runtime.current_agent_toolset_statuses()
    }

    /// Go `RestartToolset`: supervisor-driven restart of the named toolset.
    /// DEVIATION: async trait method — bridged with [`App::block_on`].
    pub fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<()> {
        Self::block_on(self.runtime.restart_toolset(ctx, name))
    }

    /// Go `refreshAgentInfo`: pushes fresh agent and team info through the
    /// events channel without re-running the heavier startup steps (tool
    /// discovery, token usage). Go's callers (`CycleAgentThinkingLevel`/
    /// `SetAgentThinkingLevel`) are blocked on PENDING #2 — the surface is
    /// ported ahead of them.
    pub fn refresh_agent_info(&self, ctx: &Context) {
        let runtime = Arc::clone(&self.runtime);
        let emit_ctx = ctx.clone();
        self.pump_to_events(ctx, move |sink| {
            runtime.emit_agent_info(&emit_ctx, &sink);
        });
    }

    /// Go `ResolveCurrentAgentThinkingLevels`: prefers the runtime's
    /// resolver (errors such as discovery-pending pass through), then its
    /// plain provider, else `ErrUnsupported`.
    pub fn resolve_current_agent_thinking_levels(&self, ctx: &Context) -> Result<Vec<Level>> {
        if let Some(res) = self.runtime.resolve_current_agent_thinking_levels(ctx) {
            return res;
        }
        if let Some(levels) = self.runtime.current_agent_thinking_levels(ctx) {
            return Ok(levels);
        }
        Err(ruagent_runtime::runtime::unsupported())
    }

    /// Go `CurrentAgentThinkingLevels`: the levels the current agent's
    /// model supports; empty (Go nil) when the runtime cannot resolve them.
    /// Backs the /effort argument completer.
    pub fn current_agent_thinking_levels(&self, ctx: &Context) -> Vec<Level> {
        self.runtime
            .current_agent_thinking_levels(ctx)
            .unwrap_or_default()
    }

    /// Go `LiveSessions`: the current root session plus every live
    /// sub-agent session; empty (Go nil) without live-session tracking.
    pub fn live_sessions(&self, ctx: &Context) -> Vec<ruagent_runtime::runtime::LiveSession> {
        self.runtime
            .live_sessions(ctx, &self.session())
            .unwrap_or_default()
    }

    /// Go `CompactLiveSession`: queues a manual compaction of one live
    /// session and bridges its events onto the bus. DEVIATION (ledger): Go's
    /// synchronous `EventSinkFunc` becomes a channel sink drained by a
    /// forwarder thread; the unsupported error is not wrapped with Go's
    /// "targeted session compaction:" prefix so `is_unsupported` still
    /// matches it.
    pub fn compact_live_session(
        self: &Arc<Self>,
        ctx: &Context,
        session_id: &str,
        additional_prompt: &str,
    ) -> Result<()> {
        let ctx = self.ensure_event_context(ctx);
        let (sink, mut rx) = EventSink::channel();
        let this = Arc::clone(self);
        let fwd_ctx = ctx.clone();
        std::thread::Builder::new()
            .name("app-live-compact".into())
            .spawn(move || {
                while let Some(event) = rx.blocking_recv() {
                    this.send_event(&fwd_ctx, event);
                }
            })
            .expect("spawn app live-compaction forwarder");
        self.runtime
            .compact_live_session(&ctx, session_id, additional_prompt, sink)
            .unwrap_or_else(|| Err(ruagent_runtime::runtime::unsupported()))
    }

    /// Go `CanResolveGeneratedFiles`.
    pub fn can_resolve_generated_files(&self) -> bool {
        self.runtime.can_resolve_generated_files()
    }

    /// Go `ResolveGeneratedFile`: `ErrUnsupported` when the runtime does not
    /// own local generated media. Callers treat any error as "unavailable".
    pub fn resolve_generated_file(
        &self,
        ctx: &Context,
        file_ref: &ruagent_runtime::runtime::artifacts::GeneratedFileRef,
    ) -> Result<ruagent_runtime::runtime::artifacts::ResolvedGeneratedFile> {
        if !self.runtime.can_resolve_generated_files() {
            return Err(ruagent_runtime::runtime::unsupported());
        }
        Self::block_on(self.runtime.resolve_generated_file(ctx, file_ref))
    }

    /// Go `CycleAgentThinkingLevel` (app.go:1758): advances the current
    /// agent's thinking-effort level and returns the newly selected level.
    /// The change applies to the running session only (not persisted as a
    /// model override). Refreshes ONLY the agent/team info — Go
    /// deliberately avoids `reEmitStartupInfo` (tool discovery would make
    /// the sidebar's tool count flicker). No Go pkg/app test — the Go mock
    /// override returns `ErrUnsupported` (app_test.go:106), which the trait
    /// default reproduces.
    pub fn cycle_agent_thinking_level(&self, ctx: &Context) -> Result<Level> {
        let agent_name = self.runtime.current_agent_name(ctx);
        let level = self.runtime.cycle_agent_thinking_level(ctx, &agent_name)?;
        self.refresh_agent_info(ctx);
        Ok(level)
    }

    /// Go `SetAgentThinkingLevel` (app.go:1776): sets the current agent's
    /// thinking-effort level to the requested value and returns the applied
    /// level (running session only). No Go pkg/app test (Go mock override
    /// at app_test.go:110 returns `ErrUnsupported`).
    pub fn set_agent_thinking_level(&self, ctx: &Context, level: Level) -> Result<Level> {
        let agent_name = self.runtime.current_agent_name(ctx);
        let applied = self
            .runtime
            .set_agent_thinking_level(ctx, &agent_name, level)?;
        self.refresh_agent_info(ctx);
        Ok(applied)
    }

    /// Go `UpdateSessionTitle`: persists a manual title and emits the
    /// versioned title event. DEVIATIONS (ledger):
    /// - Go's `a.session == nil` guard ("no active session") has no target —
    ///   the session field is non-nullable (same deviation as
    ///   `TestApp_NewSession_WithNilSession`).
    /// - Go holds `titleMu` around the persist and the in-flight job cancel;
    ///   the Rust persist takes no lock (pre-existing pattern) and the
    ///   cancel runs right after a successful persist — a new job started in
    ///   that window would be cancelled a beat late.
    pub fn update_session_title(&self, ctx: &Context, title: &str) -> anyhow::Result<()> {
        let sess = self.session();
        // Go: persist BEFORE cancelling any in-flight job so a failed save
        // never strands a running initial title spinner without a
        // completion event.
        Self::block_on(self.runtime.update_session_title(ctx, &sess, title))
            .map_err(|err| anyhow::anyhow!("failed to update session title: {err}"))?;
        // Go: `if job := a.titleJobs[sess.ID]; job != nil { job.cancel();
        // delete(a.titleJobs, sess.ID) }` — the manual title supersedes any
        // in-flight auto job.
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        if let Some(job) = self
            .title_jobs
            .lock()
            .expect("title jobs lock poisoned")
            .remove(&session_id)
        {
            job.cancel.cancel();
        }
        let st = {
            let sess = sess.read().expect("session lock poisoned");
            sess.title_state()
        };
        // Go: runtime.SessionTitleVersioned(sess.ID, st.Title, st.Version, st.Source).
        // The event carries no agent context in Go; root-scope it here.
        self.send_event(
            ctx,
            Event::SessionTitle {
                ctx: AgentContext::new(""),
                session_id,
                title: st.title,
                version: st.version,
                source: st.source.as_str().to_string(),
            },
        );
        Ok(())
    }

    // --- title-job core (Go app.go activeTitleJob/startTitleJob/
    // finishTitleJob/maybeStartAutoTitle/maybeRefineTitle/
    // RegenerateSessionTitle)

    /// Go `IsTitleGenerating` (app.go:2108): true while a visible (spinner)
    /// title job runs for the current session. Go's `a.session == nil` guard
    /// is unreachable — the Rust session is non-nullable.
    pub fn is_title_generating(&self) -> bool {
        let session_id = self
            .session()
            .read()
            .expect("session lock poisoned")
            .id
            .clone();
        self.has_active_spinner_title_job(&session_id)
    }

    /// Go `hasActiveSpinnerTitleJob` (app.go:2116).
    fn has_active_spinner_title_job(&self, session_id: &str) -> bool {
        self.title_jobs
            .lock()
            .expect("title jobs lock poisoned")
            .get(session_id)
            .is_some_and(|job| job.show_spin)
    }

    /// Go `startTitleJob` (app.go:2124): registers the session's in-flight
    /// title job. `None` when an existing job wins — a non-manual request
    /// over any job, or a manual request over a previous manual job; a
    /// manual request over a previous auto job cancels it and takes over.
    pub(crate) fn start_title_job(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        show_spin: bool,
        manual: bool,
    ) -> Option<(Context, Arc<ActiveTitleJob>)> {
        let (session_id, version) = {
            let sess = sess.read().expect("session lock poisoned");
            (sess.id.clone(), sess.title_state().version)
        };
        let mut jobs = self.title_jobs.lock().expect("title jobs lock poisoned");
        if let Some(prev) = jobs.get(&session_id) {
            // Go: `if !manual || prev.manual { return nil, nil }`
            if !manual || prev.manual {
                return None;
            }
            prev.cancel.cancel();
        }
        // Go: `ctx, cancel := context.WithCancel(context.WithoutCancel(ctx))`
        // — the job ctx outlives the caller's (a manual edit must not strand
        // the spinner), but the job carries its own cancel.
        let mut job_ctx = ctx.without_cancel();
        let cancel = CancellationToken::new();
        job_ctx.cancel = cancel.clone();
        let job = Arc::new(ActiveTitleJob {
            cancel,
            show_spin,
            manual,
            version,
        });
        jobs.insert(session_id, Arc::clone(&job));
        Some((job_ctx, job))
    }

    /// Go `finishTitleJob` (app.go:2193): persists a non-empty title (manual
    /// → `save_manual_title` against the job's starting version; auto →
    /// `save_auto_title` against the claim), removes the job, and emits the
    /// completion event. DEVIATIONS (ledger): Go holds `titleMu` across the
    /// persist; the Rust persist runs without it (matching
    /// `update_session_title`'s pattern) — the check-and-remove under the
    /// jobs lock is atomic, so only the owning job persists.
    #[allow(clippy::await_holding_lock)] // the persist needs &mut Session across the store await; Go holds titleMu here too
    async fn finish_title_job(
        self: &Arc<Self>,
        ctx: &Context,
        sess: &SharedSession,
        job: &Arc<ActiveTitleJob>,
        claim: TitleState,
        title: String,
    ) {
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        {
            let mut jobs = self.title_jobs.lock().expect("title jobs lock poisoned");
            // Go: `if a.titleJobs[sess.ID] != job { a.titleMu.Unlock();
            // return }` — a superseded job never persists (and never
            // cancels: the replacing job owns the session now).
            match jobs.get(&session_id) {
                Some(stored) if Arc::ptr_eq(stored, job) => {}
                _ => return,
            }
            jobs.remove(&session_id);
        }
        let mut state = TitleState::default();
        let mut applied = false;
        let mut persist_err: Option<String> = None;
        // Go: `if strings.TrimSpace(title) != ""` — only a non-empty title
        // persists.
        if !title.trim().is_empty() {
            let store = self.runtime.session_store();
            let mut guard = sess.write().expect("session lock poisoned");
            let result = if job.manual {
                guard
                    .save_manual_title(Some(store.as_ref()), &title, job.version)
                    .await
            } else {
                guard
                    .save_auto_title(Some(store.as_ref()), claim, &title)
                    .await
            };
            match result {
                Ok((new_state, did_apply)) => {
                    state = new_state;
                    applied = did_apply;
                }
                Err(err) => persist_err = Some(err.to_string()),
            }
        }
        if let Some(err) = persist_err {
            // Go: slog.ErrorContext(ctx, "Failed to persist title", ...).
            tracing::error!(session_id = %session_id, error = %err, "Failed to persist title");
        }
        if applied && state.version > job.version {
            // Go: runtime.SessionTitleVersioned(sess.ID, st.Title,
            // st.Version, st.Source) — Rust carries the versioned state on
            // the single SessionTitle variant.
            self.send_event(
                ctx,
                Event::SessionTitle {
                    ctx: AgentContext::new(""),
                    session_id: session_id.clone(),
                    title: state.title,
                    version: state.version,
                    source: state.source.as_str().to_string(),
                },
            );
            self.maybe_refine_title(ctx, sess);
        } else if job.show_spin
            && sess
                .read()
                .expect("session lock poisoned")
                .title_state()
                .version
                == job.version
        {
            // Go: runtime.SessionTitle(sess.ID, "") — clears the spinner.
            self.send_event(
                ctx,
                Event::SessionTitle {
                    ctx: AgentContext::new(""),
                    session_id,
                    title: String::new(),
                    version: 0,
                    source: String::new(),
                },
            );
        }
        // Go: `defer job.cancel()` — runs last, after the events.
        job.cancel.cancel();
    }

    /// Go `maybeStartAutoTitle` (app.go:2142): when a title attempt is
    /// eligible, registers a background job and generates. DEVIATIONS
    /// (ledger):
    /// - Rust's `Attempt::generate` takes `&mut Session` across the claim and
    ///   the provider I/O in one call, so the job thread orchestrates the
    ///   three phases itself instead (claim under a short write lock, provider
    ///   I/O lock-free, persist inside `finish_title_job`): Go's Session
    ///   locks per operation, so its `Attempt.Generate` never holds the
    ///   session across I/O. Holding the write lock across the provider call
    ///   deadlocked concurrent manual edits (the residual Go title-flow tests
    ///   exposed it). The claim still awaits under the write lock — Go's
    ///   `ClaimAutoTitle` holds the session lock across its store call too.
    /// - `prepare` runs twice (the eligibility gate here, the attempt inside
    ///   the job thread): the `Attempt<'a>` borrow of the borrowed `Source`
    ///   cannot cross the thread boundary. The inner prepare re-checks
    ///   eligibility against the current state; an attempt that became
    ///   ineligible mid-flight completes empty (spinner cleared), matching
    ///   the generation-failure path.
    #[allow(clippy::await_holding_lock)] // the claim awaits under the write lock (Go's ClaimAutoTitle holds the session lock across its store call too)
    pub(crate) fn maybe_start_auto_title(self: &Arc<Self>, ctx: &Context, sess: &SharedSession) {
        // Go: `if a.titleGen == nil { return }`
        let Some(gen) = self.title_gen.clone() else {
            return;
        };
        // Go: `attempt := sessiontitle.Prepare(sess, a.titleGen);
        //     if attempt == nil { return }`
        let show_spin = match sessiontitle::prepare(
            &sess.read().expect("session lock poisoned"),
            Some(gen.as_ref()),
        ) {
            // Go: `attempt.Start.Source == session.TitleSourceUnset`
            Some(attempt) => attempt.start().source == TitleSource::Unset,
            None => return,
        };
        let Some((job_ctx, job)) = self.start_title_job(ctx, sess, show_spin, false) else {
            return;
        };
        // Go: `go func() { claim, title := attempt.Generate(ctx, sess,
        //     a.SessionStore()); a.finishTitleJob(ctx, sess, job, claim,
        //     title) }()`
        let this = Arc::clone(self);
        let sess = Arc::clone(sess);
        std::thread::Builder::new()
            .name("title-job".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("title job runtime");
                rt.block_on(async move {
                    let store = this.runtime.session_store();
                    // Phase 1 — eligibility re-check + claim under a short
                    // write lock. DEVIATION (ledger): re-prepare under the
                    // lock — the outer attempt cannot cross the thread
                    // boundary; a job that became ineligible mid-flight
                    // completes empty (spinner cleared).
                    let (session_id, start, refine, messages, claimed) = {
                        let mut guard = sess.write().expect("session lock poisoned");
                        let Some(attempt) = sessiontitle::prepare(&guard, Some(gen.as_ref()))
                        else {
                            this.finish_title_job(
                                &job_ctx,
                                &sess,
                                &job,
                                TitleState::default(),
                                String::new(),
                            )
                            .await;
                            return;
                        };
                        let start = attempt.start().clone();
                        // Go: `Prepare` picks the refine branch on
                        // `state.Source == TitleSourceAuto`; `Attempt`'s flag
                        // is private, so re-derive it the same way.
                        let refine = start.source == TitleSource::Auto;
                        let (messages, _) = guard.title_conversation_messages();
                        let session_id = guard.id.clone();
                        let claimed = guard
                            .claim_auto_title(Some(store.as_ref()), start.clone())
                            .await;
                        (session_id, start, refine, messages, claimed)
                    };
                    // Go `Attempt.Generate`: claim error logs and yields the
                    // empty state; a lost claim or a cancelled context skips
                    // the provider call entirely.
                    let (claim, ok) = match claimed {
                        Ok(v) => v,
                        Err(e) => {
                            tracing::error!(
                                session_id = %session_id,
                                error = %e,
                                "Failed to claim title attempt"
                            );
                            (TitleState::default(), false)
                        }
                    };
                    if !ok || job_ctx.is_cancelled() {
                        this.finish_title_job(
                            &job_ctx,
                            &sess,
                            &job,
                            TitleState::default(),
                            String::new(),
                        )
                        .await;
                        return;
                    }
                    // Phase 2 — provider I/O WITHOUT the session lock (Go:
                    // the Attempt generate closure runs outside the per-op
                    // session lock).
                    let generated = if refine {
                        // Go: `title, changed, err := ref.Refine(...)`;
                        // `!changed` keeps the stored title.
                        match gen
                            .refine(&job_ctx, &session_id, &start.title, &messages)
                            .await
                        {
                            Ok((mut title, changed)) => {
                                if !changed {
                                    title = start.title.clone();
                                }
                                Ok(title)
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        gen.generate_auto(
                            &job_ctx,
                            &session_id,
                            &sessiontitle::build_initial_messages(&messages),
                        )
                        .await
                    };
                    let title = match generated {
                        Ok(title) => title,
                        Err(e) => {
                            if !job_ctx.is_cancelled() {
                                tracing::error!(
                                    session_id = %session_id,
                                    error = %e,
                                    "Failed to generate session title"
                                );
                            }
                            String::new()
                        }
                    };
                    // Phase 3 — persist under job ownership; finish re-checks
                    // the jobs map before saving.
                    this.finish_title_job(&job_ctx, &sess, &job, claim, title)
                        .await;
                });
            })
            .expect("spawn title job thread");
    }

    /// Go `maybeRefineTitle` (app.go:2162): catches the refinement turn when
    /// steer or follow-up messages reached it mid-stream, or when the initial
    /// title job was still running.
    fn maybe_refine_title(self: &Arc<Self>, ctx: &Context, sess: &SharedSession) {
        // Go: `if sess.TitleState().Source == session.TitleSourceAuto`
        if sess
            .read()
            .expect("session lock poisoned")
            .title_state()
            .source
            == TitleSource::Auto
        {
            self.maybe_start_auto_title(ctx, sess);
        }
    }

    /// Go `RegenerateSessionTitle` (app.go:2169): supersedes automatic
    /// generation but never another manual request. DEVIATIONS (ledger):
    /// Go's `a.session == nil` ("no active session") is unreachable — the
    /// Rust session is non-nullable; Go's slog failure line maps to tracing.
    pub fn regenerate_session_title(self: &Arc<Self>, ctx: &Context) -> anyhow::Result<()> {
        // Go: `if a.titleGen == nil { return errors.New("title regeneration
        // not available") }`
        let Some(gen) = self.title_gen.clone() else {
            return Err(anyhow::anyhow!("title regeneration not available"));
        };
        // Go: `ctx, job := a.startTitleJob(a.ensureEventContext(ctx), sess,
        //     true, true)`
        let ctx = self.ensure_event_context(ctx);
        let sess = self.session();
        let Some((job_ctx, job)) = self.start_title_job(&ctx, &sess, true, true) else {
            // Go: ErrTitleGenerating
            return Err(anyhow::Error::new(TitleGeneratingError));
        };
        // Go: `conversation, _ := sess.TitleConversationMessages()`
        let (conversation, _) = sess
            .read()
            .expect("session lock poisoned")
            .title_conversation_messages();
        let messages = sessiontitle::build_initial_messages(&conversation);
        // Go: `go func() { title, err := a.titleGen.Generate(ctx, sess.ID,
        //     sessiontitle.BuildInitialMessages(conversation)); ...
        //     a.finishTitleJob(ctx, sess, job, session.TitleState{}, title)
        // }()`
        let this = Arc::clone(self);
        std::thread::Builder::new()
            .name("title-regen".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("title regeneration runtime");
                rt.block_on(async move {
                    let session_id = sess.read().expect("session lock poisoned").id.clone();
                    let title = match gen.generate(&job_ctx, &session_id, &messages).await {
                        Ok(title) => title,
                        Err(err) => {
                            // Go: slog "Failed to regenerate session title";
                            // title = "".
                            tracing::error!(
                                session_id = %session_id,
                                error = %err,
                                "Failed to regenerate session title"
                            );
                            String::new()
                        }
                    };
                    this.finish_title_job(&job_ctx, &sess, &job, TitleState::default(), title)
                        .await;
                });
            })
            .expect("spawn title regeneration thread");
        Ok(())
    }

    // --- queue surface (Go app.go Steer/FollowUp/*Message/prepareQueuedMessage)

    /// Go `Steer`: queues an urgent mid-turn message. Stamps the recall
    /// flag from ctx (a tool-produced recall keeps its own flag).
    pub fn steer(&self, ctx: &Context, mut msg: QueuedMessage) -> Result<()> {
        msg.recall = msg.recall || is_recall(ctx);
        self.runtime.steer(ctx, msg)
    }

    /// Go `FollowUp`: queues a user message for a separate turn after the
    /// current turn.
    pub fn follow_up(&self, ctx: &Context, mut msg: QueuedMessage) -> Result<()> {
        msg.recall = msg.recall || is_recall(ctx);
        self.runtime.follow_up(ctx, msg)
    }

    /// Go `buildUserMultiContent` (app.go:661-715): assembles the
    /// MultiContent parts for a user message with attachments. One text part
    /// first (the message plus inlined text — keeping everything in one text
    /// block so the model sees file content together with the message),
    /// then any binary parts (images, PDFs, …).
    ///
    /// DEVIATION (ledger): Go's slog lines (skip/default branches) are
    /// dropped — no logger seam; warnings still go through the event bus.
    fn build_user_multi_content(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        message: &str,
        attachments: &[Attachment],
    ) -> Vec<MessagePart> {
        let mut text = message.to_string();
        // Go: binaryParts holds non-text file parts (images, PDFs, etc.)
        let mut binary_parts: Vec<MessagePart> = Vec::new();

        for att in attachments {
            // Go: switch { case att.FilePath != "": ... }
            if !att.file_path.is_empty() {
                // File-reference attachment: read and classify from disk.
                // Only remember the path on the session when the file
                // actually exists as a regular file — sub-agents must not
                // inherit dangling references to directories or missing
                // paths.
                if self.process_file_attachment(ctx, att, &mut text, &mut binary_parts) {
                    sess.write()
                        .expect("session lock poisoned")
                        .add_attached_file(&att.file_path);
                }
            } else if !att.content.is_empty() {
                // Inline content attachment (e.g. pasted text).
                self.process_inline_attachment(att, &mut text);
            } else if !att.data.is_empty() {
                // Binary inline content. Go routes through
                // ProcessAttachmentWithMetadata for normalised Document
                // output; images also yield resize metadata for a dimension
                // note.
                let part = MessagePart {
                    kind: Some(MessagePartType::Document),
                    text: String::new(),
                    image_url: None,
                    file: None,
                    document: Some(Document {
                        name: att.name.clone(),
                        mime_type: att.mime_type.clone(),
                        source: DocumentSource {
                            inline_data: att.data.clone(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                };
                match process_attachment_with_metadata(&part) {
                    Ok((doc, resize)) => {
                        if let Some(resize) = resize {
                            let note = format_dimension_note(&resize);
                            if !note.is_empty() {
                                text.push('\n');
                                text.push_str(&note);
                            }
                        }
                        binary_parts.push(MessagePart {
                            kind: Some(MessagePartType::Document),
                            text: String::new(),
                            image_url: None,
                            file: None,
                            document: Some(doc),
                        });
                    }
                    Err(err) => {
                        self.warn_skipped_attachment(ctx, &att.name, &err.to_string());
                    }
                }
            }
            // Go: default: slog.DebugContext — skipped (no logger seam).
        }

        let mut multi_content = vec![MessagePart {
            kind: Some(MessagePartType::Text),
            text,
            image_url: None,
            file: None,
            document: None,
        }];
        multi_content.extend(binary_parts);
        multi_content
    }

    /// Go `processFileAttachment` (app.go:725-820): reads a file from disk,
    /// classifies it, and either appends its text content to `text` or adds
    /// a binary part to `binary_parts`. Returns true when the path resolved
    /// to a real, regular file that we attempted to surface to the model —
    /// even if the content itself was rejected (too large, unsupported MIME,
    /// transient read error, …). Callers record the path on the session from
    /// this flag: never directories or missing files, but "the agent has
    /// bigger tools than us" cases are covered.
    ///
    /// DEVIATION (ledger): Go's slog lines are dropped — no logger seam.
    fn process_file_attachment(
        &self,
        ctx: &Context,
        att: &Attachment,
        text: &mut String,
        binary_parts: &mut Vec<MessagePart>,
    ) -> bool {
        let abs_path = att.file_path.as_str();

        let metadata = match std::fs::metadata(abs_path) {
            Ok(metadata) => metadata,
            Err(err) => {
                // Go: os.Stat error classification (os.IsNotExist /
                // os.IsPermission); Rust maps via ErrorKind.
                let reason = match err.kind() {
                    std::io::ErrorKind::NotFound => "file does not exist".to_string(),
                    std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
                    _ => format!("cannot access file: {err}"),
                };
                self.warn_skipped_attachment(ctx, &att.name, &reason);
                return false;
            }
        };

        if !metadata.file_type().is_file() {
            self.warn_skipped_attachment(ctx, &att.name, "not a regular file");
            return false;
        }

        const MAX_ATTACHMENT_SIZE: u64 = 100 * 1024 * 1024; // 100MB
        if metadata.len() > MAX_ATTACHMENT_SIZE {
            self.warn_skipped_attachment(ctx, &att.name, "file too large (max 100MB)");
            return true;
        }

        let mime_type = detect_mime_type(abs_path);

        if is_text_file(abs_path) {
            if metadata.len() > MAX_INLINE_FILE_SIZE as u64 {
                self.warn_skipped_attachment(
                    ctx,
                    &att.name,
                    "text file too large to inline (max 5MB)",
                );
                return true;
            }
            match read_file_for_inline(abs_path) {
                Err(_) => {
                    self.warn_skipped_attachment(ctx, &att.name, "failed to read file");
                    return true;
                }
                Ok(content) => {
                    text.push_str("\n\n");
                    text.push_str(&content);
                }
            }
        } else if is_supported_mime_type(&mime_type) {
            // Route through process_attachment_with_metadata for normalised
            // Document output. For images this also returns resize metadata
            // used to emit a dimension note.
            let part = MessagePart {
                kind: Some(MessagePartType::File),
                text: String::new(),
                image_url: None,
                file: Some(MessageFile {
                    path: abs_path.to_string(),
                    mime_type: mime_type.clone(),
                    ..Default::default()
                }),
                document: None,
            };
            match process_attachment_with_metadata(&part) {
                Err(err) => {
                    self.warn_skipped_attachment(ctx, &att.name, &err.to_string());
                    return true;
                }
                Ok((doc, resize)) => {
                    // For images, emit a dimension note so the model can map
                    // coordinates back to the original.
                    if let Some(resize) = resize {
                        let note = format_dimension_note(&resize);
                        if !note.is_empty() {
                            text.push('\n');
                            text.push_str(&note);
                        }
                    }
                    binary_parts.push(MessagePart {
                        kind: Some(MessagePartType::Document),
                        text: String::new(),
                        image_url: None,
                        file: None,
                        document: Some(doc),
                    });
                }
            }
        } else {
            self.warn_skipped_attachment(ctx, &att.name, "unsupported file type");
        }

        true
    }

    /// Go `processInlineAttachment` (app.go:1017-1022): handles content
    /// already in memory (e.g. pasted text), appended to `text` wrapped in
    /// an XML tag for context.
    ///
    /// DEVIATION (ledger): Go's `%q` quoting is replaced by Rust's `{:?}`
    /// string debug format (identical for the simple names the TUI produces;
    /// differs only on exotic escapes).
    fn process_inline_attachment(&self, att: &Attachment, text: &mut String) {
        text.push_str("\n\n");
        text.push_str(&format!(
            "<attached_file path={:?}>\n{}\n</attached_file>",
            att.name, att.content
        ));
    }

    /// Go's repeated `sendEvent(ctx, runtime.Warning(fmt.Sprintf(
    /// "Skipped attachment %s: %s", att.Name, reason), ""))` — one helper
    /// for the warning sites in the attachment paths.
    fn warn_skipped_attachment(&self, ctx: &Context, name: &str, reason: &str) {
        self.send_event(
            ctx,
            Event::Warning {
                ctx: AgentContext::new(""),
                message: format!("Skipped attachment {name}: {reason}"),
                session_id: String::new(),
            },
        );
    }

    /// Go `SteerMessage`: resolves attachments into message parts and
    /// queues the result for mid-turn injection into the running agent.
    pub fn steer_message(
        &self,
        ctx: &Context,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<()> {
        self.queue_steering_message(ctx, content, attachments)
            .map(|_| ())
    }

    /// Go `QueueSteerMessage`: SteerMessage with the queue entry returned
    /// for cancellation. DEVIATION: Go returns the partially-built message
    /// alongside the error (Rust `Result` carries it only on success; no
    /// Go consumer reads it on the error path).
    pub fn queue_steering_message(
        &self,
        ctx: &Context,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage> {
        let sess = self.session();
        self.queue_steering_message_for_session(ctx, &sess, content, attachments)
    }

    /// Go `QueueSteerMessageForSession`: uses the caller's session snapshot
    /// during asynchronous attachment resolution.
    pub fn queue_steering_message_for_session(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage> {
        let msg = self.prepare_queued_message(ctx, sess, content, attachments)?;
        // Go returns (msg, a.runtime.Steer(ctx, msg)) — the entry alongside
        // the result; the clone keeps the returned value identical to the
        // submitted one (DEVIATION: on the error path Rust's Result drops
        // the msg Go would still return; no Go consumer reads it).
        self.runtime.steer(ctx, msg.clone())?;
        Ok(msg)
    }

    /// Go `FollowUpMessage`: resolves attachments and queues a message for
    /// a separate turn after the current agent turn finishes.
    pub fn follow_up_message(
        &self,
        ctx: &Context,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<()> {
        self.queue_follow_up_message(ctx, content, attachments)
            .map(|_| ())
    }

    /// Go `QueueFollowUpMessage`: FollowUpMessage with the queue entry
    /// returned for cancellation. DEVIATION: see
    /// [`App::queue_steering_message`].
    pub fn queue_follow_up_message(
        &self,
        ctx: &Context,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage> {
        let sess = self.session();
        self.queue_follow_up_message_for_session(ctx, &sess, content, attachments)
    }

    /// Go `QueueFollowUpMessageForSession`: uses the caller's session
    /// snapshot during asynchronous attachment resolution.
    pub fn queue_follow_up_message_for_session(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage> {
        let msg = self.prepare_queued_message(ctx, sess, content, attachments)?;
        // Go returns (msg, a.runtime.FollowUp(ctx, msg)) — see
        // [`App::queue_steering_message_for_session`].
        self.runtime.follow_up(ctx, msg.clone())?;
        Ok(msg)
    }

    /// Go `CancelPendingMessage` (app.go:1328): withdraws a queued steer or
    /// follow-up before the runtime consumes it. Go probes the
    /// `PendingMessageCanceler` interface and returns false when the runtime
    /// lacks it; the trait's `cancel_steer`/`cancel_follow_up` defaults are
    /// false (the same "assertion fails" outcome), so the calls are
    /// unconditional. No Go pkg/app test — the callers live in the TUI.
    pub fn cancel_pending_message(&self, msg: &QueuedMessage, follow_up: bool) -> bool {
        if follow_up {
            self.runtime.cancel_follow_up(&msg.id)
        } else {
            self.runtime.cancel_steer(&msg.id)
        }
    }

    /// Go `prepareQueuedMessage`: builds the queue entry, rejecting a
    /// cancelled ctx before the runtime sees the message. DEVIATION
    /// (ledger): Go checks `ctx.Err()` twice — once up front and once after
    /// attachment resolution (which can take time); both checks kept.
    fn prepare_queued_message(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage> {
        let mut msg = QueuedMessage {
            id: uuid::Uuid::new_v4().to_string(),
            content: content.to_string(),
            multi_content: Vec::new(),
            recall: is_recall(ctx),
        };
        if ctx.is_cancelled() {
            // Go: ctx.Err() == context.Canceled.
            return Err(Error::Cancelled);
        }
        if !attachments.is_empty() {
            msg.multi_content = self.build_user_multi_content(ctx, sess, content, attachments);
        }
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(msg)
    }

    /// Go `TogglePause`: toggles whether the runtime loop is paused at
    /// iteration boundaries. The second value is false if the underlying
    /// runtime doesn't support pausing, in which case the first is
    /// meaningless.
    pub fn toggle_pause(&self) -> (bool, bool) {
        match self.runtime.toggle_pause(&self.base_ctx) {
            Err(_) => {
                // Go: ErrUnsupported → (false, false); any other error →
                // slog.Error + (false, false) — no logger seam (ledger
                // DEVIATIONS), so both collapse here.
                (false, false)
            }
            Ok(paused) => (paused, true),
        }
    }

    /// Go `RunBangCommand`: runs a shell command (the `/` bang syntax) in
    /// the background, streaming its output as shell events. Returns the
    /// command ID ("" for an empty command, which also emits Go's
    /// "Error: empty command" shell output).
    ///
    /// DEVIATIONS (ledger): Go's four shell event constructors collapse
    /// into the runtime crate's single `Event::ShellOutput` variant (with a
    /// `done` flag); output chunks are lossy-UTF-8-converted per chunk
    /// (Go carries raw bytes); process kill on ctx cancellation follows the
    /// tools-crate shell pattern (kill + grace + hard kill).
    pub fn run_bang_command(self: &Arc<Self>, ctx: &Context, command: &str) -> String {
        let ctx = self.ensure_event_context(ctx);
        let command = command.trim().to_string();
        if command.is_empty() {
            // Go: a.sendEvent(ctx, runtime.ShellOutput("Error: empty command"))
            // — Done: true, empty command ID.
            self.send_event(
                &ctx,
                Event::ShellOutput {
                    ctx: AgentContext::new(""),
                    command_id: String::new(),
                    command: String::new(),
                    output: "Error: empty command".into(),
                    error: String::new(),
                    done: true,
                },
            );
            return String::new();
        }
        let command_id = uuid::Uuid::new_v4().to_string();
        // Go: a.sendEvent(ctx, runtime.ShellCommandStarted(commandID, command))
        self.send_event(
            &ctx,
            Event::ShellOutput {
                ctx: AgentContext::new(""),
                command_id: command_id.clone(),
                command: command.clone(),
                output: String::new(),
                error: String::new(),
                done: false,
            },
        );
        let this = Arc::clone(self);
        let thread_command_id = command_id.clone();
        let command_for_thread = command.clone();
        // Go: `go func() { ... }()` — a spawned goroutine per command.
        std::thread::Builder::new()
            .name("app-bang-command".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("bang command runtime");
                rt.block_on(async move {
                    let (shell, args_prefix) = shellpath::detect_shell();
                    // The writer closure outlives individual reads (it lives
                    // in the Arc'd writer) and outlives the rest of this
                    // block's uses, so it carries its own clones.
                    let writer_ctx = ctx.clone();
                    let writer_this = Arc::clone(&this);
                    let writer_command_id = thread_command_id.clone();
                    let writer = Arc::new(CommandOutputWriter::new(move |output| {
                        // Go: runtime.ShellCommandOutput(commandID, output).
                        writer_this.send_event(
                            &writer_ctx,
                            Event::ShellOutput {
                                ctx: AgentContext::new(""),
                                command_id: writer_command_id.clone(),
                                command: String::new(),
                                output,
                                error: String::new(),
                                done: false,
                            },
                        );
                    }));
                    let mut child = match tokio::process::Command::new(&shell)
                        .args(&args_prefix)
                        .arg(&command_for_thread)
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .kill_on_drop(true)
                        .spawn()
                    {
                        Ok(child) => child,
                        Err(err) => {
                            // Go: cmd.Run() fails before starting →
                            // ShellCommandFinished carries the error.
                            this.send_event(
                                &ctx,
                                Event::ShellOutput {
                                    ctx: AgentContext::new(""),
                                    command_id: thread_command_id.clone(),
                                    command: command_for_thread.clone(),
                                    output: writer.string(),
                                    error: err.to_string(),
                                    done: true,
                                },
                            );
                            return;
                        }
                    };
                    // Go: cmd.Stdout/cmd.Stderr = writer — exec copies both
                    // streams (each Write forwards to the writer). The two
                    // pipe types unify through a box, as the tools-crate
                    // shell tool does.
                    enum BangPipe {
                        Out(tokio::process::ChildStdout),
                        Err(tokio::process::ChildStderr),
                    }
                    let readers: Vec<_> = [
                        child.stdout.take().map(BangPipe::Out),
                        child.stderr.take().map(BangPipe::Err),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|pipe| {
                        let writer = Arc::clone(&writer);
                        tokio::spawn(async move {
                            let mut buf = [0u8; 8192];
                            let mut r: Box<dyn tokio::io::AsyncRead + Unpin + Send> = match pipe {
                                BangPipe::Out(o) => Box::new(o),
                                BangPipe::Err(e) => Box::new(e),
                            };
                            while let Ok(n) = r.read(&mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                writer.write(&String::from_utf8_lossy(&buf[..n]));
                            }
                        })
                    })
                    .collect();
                    // Go: exec.CommandContext kills the process when ctx is
                    // done; cmd.Run() then returns ctx.Err().
                    let status = tokio::select! {
                        st = child.wait() => Some(st),
                        _ = ctx.cancelled() => None,
                    };
                    let error = match status {
                        // Go: `cmd.Run()` returns *exec.ExitError on a
                        // non-zero exit; its Error() is "exit status N".
                        // (Signal-killed runs report a generic string — Go's
                        // signal-name mapping is not ported; ledger DEVIATIONS.)
                        Some(Ok(st)) if st.success() => None,
                        Some(Ok(st)) => Some(match st.code() {
                            Some(code) => format!("exit status {code}"),
                            None => "exit status: signal".to_string(),
                        }),
                        Some(Err(err)) => Some(err.to_string()),
                        None => {
                            // Killed via ctx: terminate, then reap.
                            let _ = child.start_kill();
                            let _ = child.wait().await;
                            Some("context canceled".to_string())
                        }
                    };
                    // Go: cmd.Run() waits for both stream copies.
                    for reader in readers {
                        let _ = reader.await;
                    }
                    // Go: runtime.ShellCommandFinished(commandID, command,
                    // writer.String(), err).
                    this.send_event(
                        &ctx,
                        Event::ShellOutput {
                            ctx: AgentContext::new(""),
                            command_id: thread_command_id,
                            command: command_for_thread,
                            output: writer.string(),
                            error: error.unwrap_or_default(),
                            done: true,
                        },
                    );
                });
            })
            .expect("spawn app bang-command thread");
        command_id
    }

    /// Go `errors.Is(err, runtime.ErrUnsupported)`: the runtime trait's
    /// `unsupported()` is `Error::Other(anyhow!(ERR_UNSUPPORTED))` with no
    /// typed identity, so the rendered message is compared (ledger
    /// DEVIATIONS).
    fn is_unsupported(err: &ruagent_core::Error) -> bool {
        err.to_string() == ERR_UNSUPPORTED
    }

    /// Bridges an async call into the synchronous App surface (ledger
    /// DEVIATIONS): drives the future on a dedicated current-thread runtime.
    /// Inside an existing tokio runtime it runs on a scoped helper thread.
    /// Crate-internal bridge for sibling modules (`side_query`).
    pub(crate) fn bridge<T: Send>(future: impl std::future::Future<Output = T> + Send) -> T {
        Self::block_on(future)
    }

    /// The runtime handle (crate-internal).
    pub(crate) fn runtime(&self) -> Arc<dyn Runtime> {
        Arc::clone(&self.runtime)
    }

    /// [`App::block_on`] for non-`Send` futures: always a current-thread
    /// runtime on the calling thread (panics inside a tokio worker).
    fn block_on_local<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build bridge runtime")
            .block_on(future)
    }

    fn block_on<T: Send>(future: impl std::future::Future<Output = T> + Send) -> T {
        let run = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build bridge runtime")
                .block_on(future)
        };
        // Building a runtime inside a tokio worker panics; TUI callers can be
        // on one, so hop to a scoped thread there.
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| scope.spawn(run).join().expect("bridge thread panicked"))
        } else {
            run()
        }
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
    /// into `ctx.cancel` (the Rust Context bundles both).
    pub fn run(self: &Arc<Self>, ctx: &Context, message: &str, attachments: &[Attachment]) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self.run_cancel.lock().expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        let message = message.to_string();
        let attachments: Vec<Attachment> = attachments.to_vec();
        // Go: `go func() { ... }()` — a spawned task per run.
        std::thread::Builder::new()
            .name("app-run".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("app run runtime");
                rt.block_on(async move {
                    let _release = this.acquire_stream_guard();
                    if ctx.is_cancelled() {
                        return;
                    }
                    // Go: var multiContent []chat.MessagePart
                    //     if len(attachments) > 0 {
                    //         multiContent = a.buildUserMultiContent(ctx, sess, message, attachments)
                    //     }
                    // — build_user_multi_content locks the session to add
                    // attached files, so no session lock is held across it.
                    let multi_content = if attachments.is_empty() {
                        Vec::new()
                    } else {
                        this.build_user_multi_content(&ctx, &sess, &message, &attachments)
                    };
                    // Go: msg := session.UserMessage(message, multiContent...)
                    //     msg.Message.Recall = runtime.IsRecall(ctx)
                    let mut msg = Message::user(message);
                    msg.message.multi_content = multi_content;
                    msg.message.recall = is_recall(&ctx);
                    sess.write()
                        .expect("session lock poisoned")
                        .add_message(msg);
                    let stream = this.runtime.run_stream(&ctx, Arc::clone(&sess));
                    // Go: a.maybeStartAutoTitle(ctx, sess)
                    this.maybe_start_auto_title(&ctx, &sess);
                    this.forward_run_stream_events(&ctx, sess, stream, None)
                        .await;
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
        *self.run_cancel.lock().expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-run-message".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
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
                    // Go: a.maybeStartAutoTitle(ctx, sess)
                    this.maybe_start_auto_title(&ctx, &sess);
                    this.forward_run_stream_events(&ctx, sess, stream, None)
                        .await;
                });
            })
            .expect("spawn app run-with-message thread");
    }

    /// Go `CompactSession`: summarizes the session in the background and
    /// bridges the runtime's compaction events onto the bus. When the
    /// runtime never reports `completed` (e.g. a pre_compact hook vetoed it)
    /// a `skipped` completion is synthesized so the TUI unsticks. Go's
    /// `cancel` parameter folds into `ctx.cancel` (same as [`App::run`]); it
    /// fires once the compaction ends (Go `defer cancel()`).
    pub fn compact_session(self: &Arc<Self>, ctx: &Context, additional_prompt: &str) {
        let ctx = self.operation_context(ctx);
        let ctx = self.ensure_event_context(&ctx);
        *self.run_cancel.lock().expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        let additional_prompt = additional_prompt.to_string();
        std::thread::Builder::new()
            .name("app-compact".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("app compact runtime");
                rt.block_on(async {
                    let agent_name = this.runtime.current_agent_name(&ctx);
                    let session_id = sess.read().expect("session lock poisoned").id.clone();
                    let (sink, mut rx) = EventSink::channel();
                    let runtime = Arc::clone(&this.runtime);
                    let summarize_ctx = ctx.clone();
                    let summarize_sess = Arc::clone(&sess);
                    // Go: a goroutine runs Summarize and closes `events`; the
                    // sink drops when the task ends, closing the receiver.
                    let summarize = tokio::spawn(async move {
                        runtime
                            .summarize(&summarize_ctx, &summarize_sess, &additional_prompt, &sink)
                            .await;
                    });
                    let mut completed = false;
                    // Go: `for event := range events` — keep draining after
                    // teardown so the producer can finish its cleanup.
                    while let Some(event) = rx.recv().await {
                        if ctx.is_cancelled() {
                            continue;
                        }
                        if matches!(&event, Event::SessionCompaction { status, .. } if status == "completed")
                        {
                            completed = true;
                        }
                        this.send_event(&ctx, event);
                    }
                    let _ = summarize.await;
                    if !completed && !ctx.is_cancelled() {
                        this.send_event(
                            &ctx,
                            Event::session_compaction(
                                &session_id,
                                "completed",
                                ruagent_runtime::runtime::session_compaction::COMPACTION_OUTCOME_SKIPPED,
                                &agent_name,
                            ),
                        );
                    }
                });
                ctx.cancel.cancel();
            })
            .expect("spawn app compact thread");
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
        *self.run_cancel.lock().expect("run cancel lock poisoned") = Some(ctx.cancel.clone());
        let sess = self.session();
        let this = Arc::clone(self);
        std::thread::Builder::new()
            .name("app-retry".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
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
    /// may veto forwarding. The mirrored-elicitation skip is Go's
    /// `mustSkipMirroredElicitation`: a runtime whose
    /// `MirrorsElicitationOnRunStream` reports true already delivers every
    /// elicitation exactly once through Start's `OnElicitationRequest` sink,
    /// so the RunStream copy is a duplicate that must not reach the bus a
    /// second time (#3584).
    async fn forward_run_stream_events(
        self: &Arc<Self>,
        ctx: &Context,
        sess: SharedSession,
        mut ch: mpsc::UnboundedReceiver<Event>,
        filter: Option<EventFilter>,
    ) {
        let ctx = self.ensure_event_context(ctx);
        // Go: `skipMirroredElicitation := mustSkipMirroredElicitation(a.runtime)`
        // — probed once per stream, like Go.
        let skip_mirrored_elicitation = self.runtime.mirrors_elicitation_on_run_stream();
        // Go reads `sess.ID` per event; the id is immutable for the stream's
        // life, so it is captured once.
        let session_id = sess.read().expect("session lock poisoned").id.clone();
        // Go: sawRootStop/sawRootStart/sawRootError/agentName drive the
        // #4136 fallback below: the runtime documents channel close (not
        // receipt of StreamStopped) as the terminal signal, and may drop the
        // event under back-pressure. Only a root-session stop counts — a
        // sub-session (delegation/fork) stop leaves the root stream running.
        // `isRootStart` (the FIRST root StreamStarted) arms the title-reset
        // branch once per stream.
        let mut saw_root_stop = false;
        let mut saw_root_start = false;
        let mut is_root_start = false;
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
                    // Go: only the first root start arms the title-reset
                    // branch (`if !sawRootStart { sawRootStart = true;
                    // isRootStart = true }`).
                    Event::StreamStarted { .. } if !saw_root_start => {
                        saw_root_start = true;
                        is_root_start = true;
                    }
                    Event::StreamStarted { .. } => {}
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
            if skip_mirrored_elicitation && bus::is_elicitation_request(&event) {
                continue;
            }

            if let Some(filter) = &filter {
                if !filter(&event) {
                    continue;
                }
            }

            self.send_event(&ctx, event);
            // Go: `if isRootStart && a.titleGen != nil
            // && !a.hasActiveSpinnerTitleJob(sess.ID) && sess.TitleSnapshot() == "" {
            //     a.sendEvent(ctx, runtime.SessionTitle(sess.ID, "")) }`
            if is_root_start
                && self.title_gen.is_some()
                && !self.has_active_spinner_title_job(&session_id)
                && sess
                    .read()
                    .expect("session lock poisoned")
                    .title_snapshot()
                    .is_empty()
            {
                self.send_event(
                    &ctx,
                    Event::SessionTitle {
                        ctx: AgentContext::new(""),
                        session_id: session_id.clone(),
                        title: String::new(),
                        version: 0,
                        source: String::new(),
                    },
                );
            }
        }

        if !saw_root_stop {
            self.synthesize_stream_stopped(&ctx, &session_id, &agent_name, saw_root_error);
        }
        // Go: a.maybeRefineTitle(ctx, sess)
        self.maybe_refine_title(&ctx, &sess);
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

    /// Go `Resume` (`pkg/app/app.go:1312`): forwards a tool-confirmation
    /// verdict to the runtime.
    pub fn resume(&self, req: ruagent_runtime::runtime::ResumeRequest) {
        self.runtime.resume(&self.base_ctx, req);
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
        self.runtime
            .resume_elicitation(ctx, action, content, elicitation_id)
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

    /// Go `SendFirstMessage`: a command that prepares the `--prompt` first
    /// message (slash commands, agent switching, `/attach`) and reports it
    /// with the queued prompts as a `StartupPromptsMsg`; `None` without a
    /// first message. Preparation runs when the command runs, off the UI
    /// loop.
    pub fn send_first_message(&self) -> Option<ruagent_tui::tea::Cmd> {
        let (Some(input), attachment, queued) = self.startup_input() else {
            return None;
        };
        let sess = self.session();
        let runtime = Arc::clone(&self.runtime);
        let ctx = self.base_ctx.without_cancel();
        Some(ruagent_tui::tea::Cmd::from_fn(move || {
            let session_id = sess.read().expect("session lock poisoned").id.clone();
            let mut pending = ruagent_tui::messages::StartupPromptsMsg {
                session_id,
                prompts: queued.clone(),
                first_attachment: None,
                err: None,
            };
            match crate::cli::prepare::prepare_session_user_message(
                &ctx,
                runtime.as_ref(),
                Some(&sess),
                &input,
                &attachment,
            ) {
                Err(err) => {
                    tracing::error!(error = %err, "Failed to prepare first message");
                    pending.err = Some(err.to_string());
                }
                // An agent-only command switches agents without a message.
                Ok((None, _)) => {}
                Ok((Some(msg), attached_path)) => {
                    sess.write()
                        .expect("session lock poisoned")
                        .add_attached_file(&attached_path);
                    pending.prompts = std::iter::once(msg.message.content.clone())
                        .chain(queued)
                        .collect();
                    if !msg.message.multi_content.is_empty() {
                        pending.first_attachment = Some(msg);
                    }
                }
            }
            Some(ruagent_tui::tea::msg(pending))
        }))
    }

    /// The App's session (Go `a.session`).
    pub fn session(&self) -> SharedSession {
        Arc::clone(&self.session.read().expect("session lock poisoned"))
    }

    /// Go `PlainTextTranscript`: the session's plain-text transcript.
    pub fn plain_text_transcript(&self) -> String {
        crate::transcript::plain_text_shared(&self.session())
    }

    /// Go `SessionStore`: the session store for browsing/loading sessions.
    /// DEVIATION (ledger): Go returns nil when no store is configured; the
    /// Rust trait's `session_store` always returns one.
    pub fn session_store(&self) -> Arc<dyn Store> {
        self.runtime.session_store()
    }

    /// Go `IsRemoteRuntime`: true when the runtime executes on a remote
    /// server. Go's nil-App/nil-runtime guard has no Rust counterpart.
    pub fn is_remote_runtime(&self) -> bool {
        self.runtime.is_remote_runtime()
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
        ctx.with_value(bus::Generation(
            self.event_generation.load(Ordering::SeqCst),
        ))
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
        if !bus::is_elicitation_request(event) || self.is_event_generation(self.generation_of(ctx))
        {
            return false;
        }
        let Event::ElicitationRequest { elicitation_id, .. } = event else {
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

/// Go `commandOutputWriter`: accumulates a command's output while forwarding
/// each written chunk to `onWrite` (which emits the streaming shell event).
///
/// DEVIATION (ledger): Go's `Write(p []byte)` stores raw bytes; the Rust
/// writer takes `&str` (readers lossy-convert per chunk — the App event
/// surface carries strings anyway).
struct CommandOutputWriter {
    mu: Mutex<String>,
    on_write: Box<dyn Fn(String) + Send + Sync>,
}

impl CommandOutputWriter {
    fn new(on_write: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            mu: Mutex::new(String::new()),
            on_write: Box::new(on_write),
        }
    }

    /// Go `Write`: append the chunk, then forward it.
    fn write(&self, chunk: &str) {
        self.mu
            .lock()
            .expect("command output lock poisoned")
            .push_str(chunk);
        (self.on_write)(chunk.to_string());
    }

    /// Go `String`: the accumulated output.
    fn string(&self) -> String {
        self.mu
            .lock()
            .expect("command output lock poisoned")
            .clone()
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
#[cfg(test)]
mod attachment_tests {
    // Edge coverage for the attachment helpers (not Go ports — Go covers
    // these paths end-to-end through `TestQueueMessageUsesSessionSnapshot`
    // and the tui editor tests; the cases below pin the helper contracts
    // directly).

    use super::*;
    use crate::mock::MockRuntime;

    fn helper_app() -> (Context, Arc<App>, SharedSession) {
        let ctx = Context::background();
        let sess: SharedSession = Arc::new(RwLock::new(Session::new()));
        let app = App::new(
            &ctx,
            Arc::new(MockRuntime::new()),
            Arc::clone(&sess),
            Vec::<Opt>::new(),
        );
        (ctx, app, sess)
    }

    #[test]
    fn inline_attachment_wraps_content_in_tag() {
        let (ctx, app, sess) = helper_app();
        let att = Attachment {
            name: "paste-1".to_string(),
            content: "hello".to_string(),
            ..Default::default()
        };
        let parts = app.build_user_multi_content(&ctx, &sess, "msg", &[att]);
        // Go processInlineAttachment: "\n\n" +
        // <attached_file path=%q>\n%s\n</attached_file>
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].kind, Some(MessagePartType::Text));
        assert_eq!(
            parts[0].text,
            "msg\n\n<attached_file path=\"paste-1\">\nhello\n</attached_file>"
        );
        // Inline content never attaches a path.
        assert!(sess
            .read()
            .expect("session lock poisoned")
            .attached_files_snapshot()
            .is_empty());
    }

    #[test]
    fn missing_file_attachment_is_rejected_and_not_attached() {
        let (ctx, app, sess) = helper_app();
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("gone.txt");
        let att = Attachment {
            name: "gone.txt".to_string(),
            file_path: missing.to_str().expect("UTF-8").to_string(),
            ..Default::default()
        };
        // processFileAttachment returns false for a missing file (the
        // "Skipped attachment gone.txt: file does not exist" Warning goes
        // to the bus); the text stays the bare message.
        let mut text = String::new();
        let mut binary_parts: Vec<MessagePart> = Vec::new();
        assert!(!app.process_file_attachment(&ctx, &att, &mut text, &mut binary_parts));
        assert!(text.is_empty());
        assert!(binary_parts.is_empty());
        // And the caller contract: a false return records nothing.
        let parts = app.build_user_multi_content(&ctx, &sess, "msg", &[att]);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].text, "msg");
        assert!(
            sess.read()
                .expect("session lock poisoned")
                .attached_files_snapshot()
                .is_empty(),
            "a missing file must not be attached to the session"
        );
    }

    #[test]
    fn unsupported_mime_attachment_is_recorded_not_inlined() {
        let (ctx, app, sess) = helper_app();
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("archive.zip");
        // Binary content with a null byte: not a text file by sniffing, and
        // the detected MIME is outside the supported list → unsupported
        // branch (Warning + return true).
        std::fs::write(&file, b"PK\x03\x04\x00\x00\x00\x00binary").expect("write");
        let path = file.to_str().expect("UTF-8").to_string();
        let att = Attachment {
            name: "archive.zip".to_string(),
            file_path: path.clone(),
            ..Default::default()
        };
        let parts = app.build_user_multi_content(&ctx, &sess, "msg", &[att]);
        // Unsupported types still return true ("the agent has bigger tools
        // than us") → the path is recorded; nothing is inlined, no binary
        // part is produced.
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].text, "msg");
        assert_eq!(
            sess.read()
                .expect("session lock poisoned")
                .attached_files_snapshot(),
            vec![path]
        );
    }

    #[test]
    fn data_attachment_builds_document_part() {
        let (ctx, app, sess) = helper_app();
        let att = Attachment {
            name: "doc.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            data: b"%PDF-1.4 minimal".to_vec(),
            ..Default::default()
        };
        let parts = app.build_user_multi_content(&ctx, &sess, "msg", &[att]);
        // Text part first, then the processed Document part (Go appends
        // binaryParts after the single text part).
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].kind, Some(MessagePartType::Text));
        assert_eq!(parts[0].text, "msg");
        assert_eq!(parts[1].kind, Some(MessagePartType::Document));
        let doc = parts[1].document.as_ref().expect("document part");
        assert_eq!(doc.name, "doc.pdf");
        assert_eq!(doc.mime_type, "application/pdf");
        assert_eq!(doc.source.inline_data, b"%PDF-1.4 minimal");
        // Inline data never attaches a path.
        assert!(sess
            .read()
            .expect("session lock poisoned")
            .attached_files_snapshot()
            .is_empty());
    }
}
