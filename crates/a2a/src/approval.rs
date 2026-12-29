//! Port of docker-agent `pkg/a2a/approval.go` (590L), `approval_reply.go`
//! (131L) and `approval_extension.go` (64L): the pause/resume state machine
//! for out-of-band tool approval over A2A.
//!
//! [`ApprovalRegistry`] keeps runtimes alive between the request that pauses
//! on a tool confirmation and the request that answers it, keyed by A2A task
//! ID so another task in the same context can neither answer nor cancel it.
//! [`ApprovalRegistry::validate_reply`] rejects replies that do not carry a
//! valid decision for the pending call; [`resume_decision`] maps a validated
//! response to a runtime [`ResumeRequest`]; [`annotate_approval_parts`] adds
//! the tool-approval extension metadata to INPUT_REQUIRED status updates.
//!
//! # Deviations from Go (all tracked in docs/port/a2a.md)
//!
//! - Go's `runContext` (`context.WithoutCancel` + `AfterFunc`) becomes a
//!   [`CancellationToken`] tree: the run token is a child of the server
//!   token, so it survives the invocation that parked it and dies with the
//!   server. Rust tokens carry no context values (trace/baggage), so Go's
//!   value-propagation assertion has no counterpart.
//! - Go's nil-part guard in `validateReply` is unreachable here: a2a-go
//!   decodes a JSON `null` part as a nil `*Part`, while the Rust [`Part`]
//!   codec rejects null parts at the wire layer. The subcase is pinned
//!   there instead (see tests).
//! - Go inspects replies through the ADK converter (`adka2a.ToGenAIParts` +
//!   `functionResponse`); this port inspects the A2A DataParts directly —
//!   the converter is a 1:1 reshape of `{id, name, response}` (see
//!   [`FunctionResponse`]).
//! - `inputRequiredEvent` (ADK-shaped) is not ported: the Rust adapter
//!   produces the INPUT_REQUIRED status update directly (lands with
//!   `executor_wrapper`/`adapter`).
//! - Go plumbs the resume ticket and task info through context values
//!   (`withResume`/`withTaskInfo`); Rust passes the [`ResumeTicket`]
//!   explicitly.
//! - [`PausedRun`] keeps Go's `user` as `Option<String>` (the task-store
//!   owner the abandon handler restores; Go `*a2asrv.User` ≙ the `call_user`
//!   field of [`crate::ctx::Ctxt`])
//!   and omits `spanCtx`/`reg`: span correlation goes through the tracing
//!   subscriber, and the registry back-reference is unneeded because every
//!   registry operation takes the registry explicitly.
//! - Go's `track` relay writes to an unbuffered channel forever; this port's
//!   relay breaks when the consumer is gone (dropping its sender) instead of
//!   leaking a blocked task that `close` would wait for forever.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_runtime::runtime::{Event, ResumeRequest, Runtime};
use ruagent_runtime::session::SharedSession;
use ruagent_runtime::toolapproval;
use ruagent_tools::permissions::pattern_label;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::error::{A2aError, ErrorKind};
use crate::types::{
    AgentExtension, CancelTaskRequest, Message, MetadataCarrier, Part, PartContent,
    SendMessageRequest, ServiceParams, Task, TaskId, TaskState, TaskStatusUpdateEvent,
    SVC_PARAM_EXTENSIONS_HEADER,
};

/// Go `defaultApprovalTTL`: bounds how long a paused run (a tool call
/// awaiting an INPUT_REQUIRED decision) is kept alive before the janitor
/// cancels it.
pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(3600);

/// Go `approvalJanitorInterval`: how often the registry sweeps for expired
/// runs.
const APPROVAL_JANITOR_INTERVAL: Duration = Duration::from_secs(60);

/// Go `approvalShutdownTimeout`: bounds how long shutdown waits for runtimes
/// to stop before the stores they write to are closed.
const APPROVAL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Go `abandonTimeout`: bounds failing the task of a run dropped without an
/// answer.
const ABANDON_TIMEOUT: Duration = Duration::from_secs(5);

/// Go `approvalShutdownReason`: the status message of a task whose pending
/// approval is dropped at server shutdown.
pub const APPROVAL_SHUTDOWN_REASON: &str = "Tool approval canceled: the A2A server shut down";

/// Go `approvalExpiredReason` (executor_wrapper.go): the status message of a
/// task whose approval can no longer be answered.
pub const APPROVAL_EXPIRED_REASON: &str =
    "Tool approval expired: the paused run is no longer available";

/// Go `toolApprovalExtensionURI` (approval_extension.go): the contract a
/// client follows to answer a TASK_STATE_INPUT_REQUIRED tool call.
pub const TOOL_APPROVAL_EXTENSION_URI: &str =
    "https://docker.github.io/docker-agent/features/a2a-extensions/tool-approval/v1";

/// Go `toolApprovalExtension`.
pub fn tool_approval_extension() -> AgentExtension {
    AgentExtension {
        uri: TOOL_APPROVAL_EXTENSION_URI.to_string(),
        description: "Approve or reject tool calls of tasks paused in TASK_STATE_INPUT_REQUIRED."
            .to_string(),
        required: false,
        ..Default::default()
    }
}

/// Go `approvalHookPoint`: names a step of the pause/cancel handoff; tests
/// use hooks to force interleavings. The registry never fires these itself —
/// `adapter`/`executor_wrapper` call [`ApprovalRegistry::run_hook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalHookPoint {
    BeforePark,
    AfterPark,
    BeforeCancelEvent,
    AfterCancelEvent,
    AfterFinalEvent,
}

/// Go's `hook func(approvalHookPoint, a2a.TaskID)` field (tests only).
pub type ApprovalHook = Arc<dyn Fn(ApprovalHookPoint, &str) + Send + Sync>;

/// Go `abandonFunc`: moves the A2A task of a parked run dropped without an
/// answer to state (failed, or canceled when a cancel lost the race to the
/// pause), so clients polling or watching it learn it will not resume. It
/// returns the updated task, or `None` if the task was not moved. Go's `ctx`
/// becomes the [`ABANDON_TIMEOUT`] bound around the call.
#[async_trait]
pub trait AbandonHandler: Send + Sync + 'static {
    async fn abandon(&self, run: &PausedRun, state: TaskState, reason: &str) -> Option<Arc<Task>>;
}

/// The genai.FunctionResponse subset an approval reply carries. Go reaches
/// this type through the ADK converter; this port decodes the A2A DataPart
/// payload directly (same `{id, name, response}` shape).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionResponse {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub response: Map<String, Value>,
}

/// Go `resumeDecision`: maps a validated approval response to a runtime
/// [`ResumeRequest`]. The interceptor has already rejected unknown decisions.
pub fn resume_decision(fr: &FunctionResponse, grant: &str) -> ResumeRequest {
    let decision = fr
        .response
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("");
    let reason = fr
        .response
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    toolapproval::resume_request(decision, reason, grant)
}

/// Go `resumeTicket`: hands a parked run, taken by the executor for the reply
/// that answers it, to the agent invocation serving that reply. Go plumbs it
/// through context values; Rust passes it explicitly (module-doc deviation).
pub struct ResumeTicket {
    pub run: Arc<PausedRun>,
    pub response: FunctionResponse,
    used: AtomicBool,
}

impl ResumeTicket {
    /// Build a fresh ticket (Go `&resumeTicket{run: run, response: fr}`).
    pub fn new(run: Arc<PausedRun>, response: FunctionResponse) -> Self {
        Self {
            run,
            response,
            used: AtomicBool::new(false),
        }
    }

    /// Go `ticket.used.Store(true)` when the executor takes the run.
    pub fn mark_used(&self) {
        self.used.store(true, Ordering::SeqCst);
    }
    /// Go `ticket.used.Load()`: an unused ticket means the run expired
    /// before the reply reached the executor.
    pub fn is_used(&self) -> bool {
        self.used.load(Ordering::SeqCst)
    }
}

/// A tracked runtime event stream (see [`ApprovalRegistry::track`]).
pub type EventStream = mpsc::Receiver<Event>;

/// Go `pausedRun`: captures a runtime parked inside askUser, waiting for the
/// A2A client to approve or reject a tool call on a subsequent request.
/// Ownership of the runtime — and the obligation to cancel and drain it —
/// belongs to whoever holds the PausedRun: the registry while it waits, or
/// the adapter once it takes it back to resume.
///
/// `events` is a `Mutex<Option<receiver>>` because an `Arc<PausedRun>` is
/// shared (handoff/ticket clones): the drainer takes the receiver and a
/// second drain finds it gone. Go shares the channel itself.
pub struct PausedRun {
    pub task_id: TaskId,
    pub context_id: String,
    pub rt: Option<Arc<dyn Runtime>>,
    pub sess: Option<SharedSession>,
    pub events: Mutex<Option<EventStream>>,
    pub cancel: CancellationToken,
    /// Permission pattern approve-in-context persists (`shell:cmd=ls*` for
    /// commands); empty disables it.
    pub grant: String,
    /// Tool-call ID reported to the client as long-running.
    pub call_id: String,
    /// Call arguments when they don't decode to a JSON object; handlers may
    /// still repair and run them.
    pub raw_args: String,
    pub created: Instant,
    /// Caller that owns the task in the task store (Go `user`, set from
    /// `callCtx.User` when the run parks); the abandon handler restores it
    /// so the store resolves the owner when the task is failed. Go's
    /// `spanCtx` (trace link) and `reg` (registry back-pointer) are omitted:
    /// Rust correlation goes through the tracing subscriber, and every
    /// registry operation takes the registry explicitly.
    pub user: Option<String>,
}

/// Go `handoff`: tracks a run from park until the execution publishing its
/// INPUT_REQUIRED ends. The stored task is still WORKING meanwhile, so an
/// abandon is deferred until the pause is persisted (see
/// [`ApprovalRegistry::end_handoff`]). Go's zero-value `state` becomes
/// `None`; it is only read when `abandoned` is set.
struct Handoff {
    run: Arc<PausedRun>,
    abandoned: bool,
    state: Option<TaskState>,
    reason: String,
}

/// Go `approvalRegistry`'s mutex-guarded state: one `mu` covers all of it,
/// so cross-field invariants ("closed parks are abandoned", "settled counted
/// until the task ends") hold under a single lock.
struct Shared {
    runs: HashMap<TaskId, Arc<PausedRun>>,
    /// CancelTask in progress: the execution must not pause.
    canceling: HashSet<TaskId>,
    /// CancelTask requests in flight; they may share one SDK cancellation.
    cancel_calls: HashMap<TaskId, usize>,
    /// Canceled by `resolve_cancel`; reported to every in-flight CancelTask.
    canceled: HashMap<TaskId, Arc<Task>>,
    /// Shutdown released the parked runs; later parks are abandoned.
    closed: bool,
    /// Parked runs whose INPUT_REQUIRED is not persisted yet.
    handoffs: HashMap<TaskId, Handoff>,
    /// Handoffs not ended yet, deferred abandon included.
    settling: usize,
    /// Runtimes whose event stream is still open, or that are still closing.
    live: usize,
    handler: Option<Arc<dyn AbandonHandler>>,
    hook: Option<ApprovalHook>,
}

/// Go `approvalRegistry`: keeps runtimes alive between the request that
/// pauses on a tool confirmation and the request that answers it, keyed by
/// A2A task ID so another task in the same context can neither answer nor
/// cancel it. Created per server; a disabled registry (tool approval off) is
/// inert beyond routing the run context, so the default A2A behaviour is
/// unchanged.
///
/// Unlike Go it is never "nil": a disabled registry is a valid inert
/// instance (Go's nil-receiver checks collapse into the `enabled` flag).
#[derive(Clone)]
pub struct ApprovalRegistry {
    inner: Arc<Inner>,
}

struct Inner {
    enabled: bool,
    /// Server lifetime bounding detached runs (Go `baseCtx`).
    base: CancellationToken,
    /// Cancelled by `close`; the janitor exits on it or on `base`.
    stop: CancellationToken,
    /// Cancelled once the janitor has released every parked run.
    done: CancellationToken,
    ttl: Duration,
    shared: Mutex<Shared>,
    /// Notified while `live` hits zero (Go's `idle` channel).
    idle: Notify,
    /// Notified while `settling` hits zero (Go's `settled` channel).
    settled: Notify,
}

impl ApprovalRegistry {
    /// Go `newApprovalRegistry`. Spawns the janitor when `enabled`, so it
    /// must be called from a tokio context. When disabled, `done` is already
    /// cancelled and no task starts.
    pub fn new(server_token: CancellationToken, enabled: bool) -> Self {
        let inner = Arc::new(Inner {
            enabled,
            base: server_token.child_token(),
            stop: CancellationToken::new(),
            done: CancellationToken::new(),
            ttl: DEFAULT_APPROVAL_TTL,
            shared: Mutex::new(Shared {
                runs: HashMap::new(),
                canceling: HashSet::new(),
                cancel_calls: HashMap::new(),
                canceled: HashMap::new(),
                closed: false,
                handoffs: HashMap::new(),
                settling: 0,
                live: 0,
                handler: None,
                hook: None,
            }),
            idle: Notify::new(),
            settled: Notify::new(),
        });
        let me = Self {
            inner: Arc::clone(&inner),
        };
        if enabled {
            let janitor = me.clone();
            tokio::spawn(async move { janitor.janitor_loop().await });
        } else {
            inner.done.cancel();
        }
        me
    }

    /// Go `toolApproval`: whether out-of-band tool approval is enabled.
    pub fn tool_approval(&self) -> bool {
        self.inner.enabled
    }

    /// Go `runContext`: returns the token a new run streams from. In
    /// approval mode it is a child of the server token, so a run that parks
    /// survives the request that started it and server shutdown still
    /// cancels it. Otherwise it is a child of the invocation token itself.
    /// Rust tokens carry no context values, so Go's trace/baggage
    /// propagation has no counterpart (module-doc deviation).
    pub fn run_context(&self, invocation: &CancellationToken) -> CancellationToken {
        if !self.tool_approval() {
            return invocation.child_token();
        }
        self.inner.base.child_token()
    }

    /// Go `close`: cancels every parked run, fails its task, and waits
    /// (bounded) for all runtimes to stop and all handoffs to end, so
    /// nothing writes to the stores or enqueues a webhook once they are
    /// closed after it.
    pub async fn close(&self) {
        self.inner.stop.cancel();
        self.inner.base.cancel();
        // One deadline pinned for all three waits (Go's timer).
        let deadline = tokio::time::Instant::now() + APPROVAL_SHUTDOWN_TIMEOUT;
        // Runtimes first: a run parking late opens its handoff before it is
        // drained.
        tokio::select! {
            _ = self.inner.done.cancelled() => {}
            _ = tokio::time::sleep_until(deadline) => return,
        }
        if !wait_quiet(&self.inner.idle, || self.live() == 0, deadline).await {
            return;
        }
        wait_quiet(&self.inner.settled, || self.settling() == 0, deadline).await;
    }

    fn live(&self) -> usize {
        self.inner.shared.lock().unwrap().live
    }

    fn settling(&self) -> usize {
        self.inner.shared.lock().unwrap().settling
    }

    /// Go `track`: relays a runtime's event stream, counting the runtime as
    /// live until the stream closes and its last event is consumed. A
    /// disabled registry relays without counting (Go's nil-receiver branch
    /// returns the stream itself).
    ///
    /// The relay is a one-slot channel and waits for the slot to drain
    /// before leaving live: Go's unbuffered relay stays blocked on an event
    /// nobody reads, which keeps shutdown waiting for a run that is still
    /// being handed off.
    pub fn track(&self, mut events: mpsc::UnboundedReceiver<Event>) -> EventStream {
        let counted = self.tool_approval();
        if counted {
            self.enter_live();
        }
        let (tx, out) = mpsc::channel(1);
        let reg = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if tx.send(ev).await.is_err() {
                    // Consumer gone: stop relaying instead of leaking a
                    // blocked task that close would wait for forever.
                    break;
                }
            }
            // Wait for the consumer to take the last event (or go away).
            drop(tx.reserve().await);
            drop(tx);
            if counted {
                reg.leave_live();
            }
        });
        out
    }

    /// Go `closeRuntime`: closes rt off the caller's path, counting it as
    /// live until it returns: background agents may take long to stop, and
    /// the task must not wait for them, but shutdown does.
    pub fn close_runtime(&self, rt: &Arc<dyn Runtime>, task_id: &str) {
        if !self.tool_approval() {
            // Go's nil-receiver branch: close inline, no live count.
            if let Err(err) = rt.close() {
                tracing::warn!(task_id = %task_id, error = %err, "Failed to close A2A runtime");
            }
            return;
        }
        self.enter_live();
        let rt = Arc::clone(rt);
        let reg = self.clone();
        let task_id = task_id.to_string();
        tokio::spawn(async move {
            if let Err(err) = rt.close() {
                tracing::warn!(task_id = %task_id, error = %err, "Failed to close A2A runtime");
            }
            reg.leave_live();
        });
    }

    fn enter_live(&self) {
        self.inner.shared.lock().unwrap().live += 1;
    }

    fn leave_live(&self) {
        let mut shared = self.inner.shared.lock().unwrap();
        shared.live -= 1;
        if shared.live == 0 {
            self.inner.idle.notify_waiters();
        }
    }
}

/// Waits until `cond()` holds or the pinned `deadline` passes. The waiter is
/// registered before the check (Go wakes everyone by closing a channel), so
/// a notification between check and wait cannot be lost.
async fn wait_quiet(
    notify: &Notify,
    cond: impl Fn() -> bool,
    deadline: tokio::time::Instant,
) -> bool {
    loop {
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        if cond() {
            return true;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => return false,
        }
    }
}

impl ApprovalRegistry {
    /// Go `park`: stores a run under its task. A run already parked for the
    /// same task is cancelled first. A run parking after shutdown is
    /// abandoned without entering `runs`.
    pub async fn park(&self, run: Arc<PausedRun>) {
        let closed = {
            let mut shared = self.inner.shared.lock().unwrap();
            if !shared.handoffs.contains_key(&run.task_id) {
                shared.settling += 1;
            }
            shared.handoffs.insert(
                run.task_id.clone(),
                Handoff {
                    run: run.clone(),
                    abandoned: false,
                    state: None,
                    reason: String::new(),
                },
            );
            shared.closed
        };
        if closed {
            self.abandon(run, TaskState::Failed, APPROVAL_SHUTDOWN_REASON)
                .await;
            return;
        }
        let prev = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.runs.insert(run.task_id.clone(), run.clone())
        };
        if let Some(prev) = prev {
            if !Arc::ptr_eq(&prev, &run) {
                self.cancel_and_drain(&prev).await;
            }
        }
    }

    /// Go `pending`: returns the run parked for task_id without removing it.
    pub fn pending(&self, task_id: &str) -> Option<Arc<PausedRun>> {
        self.inner.shared.lock().unwrap().runs.get(task_id).cloned()
    }

    /// Go `pendingInContext`: returns a task of context_id that is waiting
    /// for approval.
    pub fn pending_in_context(&self, context_id: &str) -> Option<TaskId> {
        if context_id.is_empty() {
            return None;
        }
        let shared = self.inner.shared.lock().unwrap();
        shared
            .runs
            .iter()
            .find(|(_, run)| run.context_id == context_id)
            .map(|(id, _)| id.clone())
    }

    /// Go `take`: removes and returns the run parked for task_id, only if it
    /// waits on call_id.
    pub fn take(&self, task_id: &str, call_id: &str) -> Option<Arc<PausedRun>> {
        let mut shared = self.inner.shared.lock().unwrap();
        let run = shared.runs.get(task_id)?;
        if run.call_id != call_id {
            return None;
        }
        shared.runs.remove(task_id)
    }

    /// Go `cancel`: cancels and drops the run parked for task_id, if any.
    /// Used once an execution ends with its task no longer waiting for input.
    pub async fn cancel(&self, task_id: &str) {
        let run = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.runs.remove(task_id)
        };
        if let Some(run) = run {
            self.cancel_and_drain(&run).await;
        }
    }

    /// Go `markCanceling`: records a CancelTask for task_id until its
    /// outcome is known (see `resolve_cancel`), so a concurrent execution
    /// does not pause the task.
    pub fn mark_canceling(&self, task_id: &str) {
        if !self.tool_approval() {
            return;
        }
        self.inner
            .shared
            .lock()
            .unwrap()
            .canceling
            .insert(task_id.to_string());
    }

    /// Go `isCanceling`.
    pub fn is_canceling(&self, task_id: &str) -> bool {
        self.inner
            .shared
            .lock()
            .unwrap()
            .canceling
            .contains(task_id)
    }

    /// Go `resolveCancel`: releases the run parked for task_id once a
    /// CancelTask is over. If the task did not end canceled, the execution
    /// published INPUT_REQUIRED before the cancel event (a2a-go then reports
    /// ErrTaskNotCancelable, or ErrQueueClosed once that execution closed its
    /// pipe): the task is canceled here instead, so it never advertises a
    /// dropped approval, and `end_cancel_call` reports it to the CancelTask
    /// requests waiting on the outcome.
    pub async fn resolve_cancel(&self, task_id: &str, canceled: bool) {
        let run = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.canceling.remove(task_id);
            shared.runs.remove(task_id)
        };
        let Some(run) = run else { return };
        if canceled {
            self.cancel_and_drain(&run).await;
            return;
        }
        if let Some(task) = self.abandon(run, TaskState::Canceled, "").await {
            let mut shared = self.inner.shared.lock().unwrap();
            if shared.cancel_calls.get(task_id).copied().unwrap_or(0) > 0 {
                shared.canceled.insert(task_id.to_string(), task);
            }
        }
    }

    /// Go `beginCancelCall`: records a CancelTask request for task_id until
    /// `endCancelCall`.
    pub fn begin_cancel_call(&self, task_id: &str) {
        if !self.tool_approval() {
            return;
        }
        *self
            .inner
            .shared
            .lock()
            .unwrap()
            .cancel_calls
            .entry(task_id.to_string())
            .or_default() += 1;
    }

    /// Go `endCancelCall`: returns the task resolve_cancel canceled for
    /// task_id, if any. a2a-go hands one cancellation result to every
    /// overlapping CancelTask, so the task is kept until the last of them
    /// ends.
    pub fn end_cancel_call(&self, task_id: &str) -> (Option<Arc<Task>>, bool) {
        let mut shared = self.inner.shared.lock().unwrap();
        let ok = shared.canceled.contains_key(task_id);
        let task = shared.canceled.get(task_id).cloned();
        let calls = shared.cancel_calls.entry(task_id.to_string()).or_default();
        *calls = calls.saturating_sub(1);
        if *calls == 0 {
            shared.cancel_calls.remove(task_id);
            shared.canceled.remove(task_id);
        }
        (task, ok)
    }

    /// Go `setAbandonHandler`: installs the callback that fails the task of
    /// a parked run dropped on expiry or shutdown.
    pub fn set_abandon_handler(&self, handler: Arc<dyn AbandonHandler>) {
        self.inner.shared.lock().unwrap().handler = Some(handler);
    }

    /// Go `runHook` (tests only). The hook runs outside the lock.
    pub fn run_hook(&self, point: ApprovalHookPoint, task_id: &str) {
        let hook = self.inner.shared.lock().unwrap().hook.clone();
        if let Some(hook) = hook {
            hook(point, task_id);
        }
    }

    /// Installs the test hook (Go assigns `r.hook` directly; tests only).
    pub fn set_hook(&self, hook: ApprovalHook) {
        self.inner.shared.lock().unwrap().hook = Some(hook);
    }

    /// Go `janitor`: evicts expired paused runs and cancels everything on
    /// server shutdown (base cancellation or `close`).
    async fn janitor_loop(&self) {
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + APPROVAL_JANITOR_INTERVAL,
            APPROVAL_JANITOR_INTERVAL,
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = self.inner.stop.cancelled() => break,
                _ = self.inner.base.cancelled() => break,
                _ = ticker.tick() => {
                    self.evict_expired(Instant::now()).await;
                }
            }
        }
        self.cancel_all().await;
        self.inner.done.cancel();
    }

    /// Go `evictExpired`: abandons runs created before `now - ttl`.
    pub(crate) async fn evict_expired(&self, now: Instant) {
        let deadline = now.checked_sub(self.inner.ttl);
        let expired: Vec<Arc<PausedRun>> = {
            let mut shared = self.inner.shared.lock().unwrap();
            let mut expired = Vec::new();
            shared.runs.retain(|_, run| {
                let is_expired = deadline.is_none_or(|d| run.created < d);
                if is_expired {
                    expired.push(run.clone());
                }
                !is_expired
            });
            expired
        };
        for run in expired {
            self.abandon(run, TaskState::Failed, APPROVAL_EXPIRED_REASON)
                .await;
        }
    }

    /// Go `cancelAll`: drops every parked run and marks the registry closed.
    async fn cancel_all(&self) {
        let runs: Vec<Arc<PausedRun>> = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.closed = true;
            shared.runs.drain().map(|(_, run)| run).collect()
        };
        for run in runs {
            self.abandon(run, TaskState::Failed, APPROVAL_SHUTDOWN_REASON)
                .await;
        }
    }

    /// Go `abandon`: moves the task of a run dropped without an answer to
    /// state, then releases the run. When the run's handoff is still open
    /// (its INPUT_REQUIRED is not persisted yet) the abandon is deferred:
    /// `end_handoff` fails the task instead, so a client never sees a task
    /// flipped out from under a pause it is still publishing.
    pub async fn abandon(
        &self,
        run: Arc<PausedRun>,
        state: TaskState,
        reason: &str,
    ) -> Option<Arc<Task>> {
        let deferred = {
            let mut shared = self.inner.shared.lock().unwrap();
            match shared.handoffs.get_mut(&run.task_id) {
                Some(h) if Arc::ptr_eq(&h.run, &run) => {
                    h.abandoned = true;
                    h.state = Some(state);
                    h.reason = reason.to_string();
                    true
                }
                _ => false,
            }
        };
        let task = if deferred {
            None
        } else {
            self.end_task(&run, state, reason).await
        };
        self.cancel_and_drain(&run).await;
        task
    }

    /// Go `endHandoff`: ends the handoff of the run parked for task_id once
    /// the execution that paused it is over, applying an abandon that came
    /// before INPUT_REQUIRED was persisted. The handoff stays counted until
    /// the task is ended, so close does not return before the write and the
    /// webhook enqueue.
    pub async fn end_handoff(&self, task_id: &str, published: bool) {
        let handoff = {
            let mut shared = self.inner.shared.lock().unwrap();
            shared.handoffs.remove(task_id)
        };
        let Some(h) = handoff else { return };
        if h.abandoned && published {
            if let Some(state) = h.state {
                self.end_task(&h.run, state, &h.reason).await;
            }
        }
        // Go's defer: the settling decrement happens after endTask, so close
        // does not return before the task write and the webhook enqueue.
        let mut shared = self.inner.shared.lock().unwrap();
        shared.settling = shared.settling.saturating_sub(1);
        if shared.settling == 0 {
            self.inner.settled.notify_waiters();
        }
    }

    /// Go `endTask`.
    async fn end_task(&self, run: &PausedRun, state: TaskState, reason: &str) -> Option<Arc<Task>> {
        let handler = self.inner.shared.lock().unwrap().handler.clone()?;
        // Detached: at shutdown the server context is already canceled, so
        // the bound is the timeout, not the caller's context.
        match tokio::time::timeout(ABANDON_TIMEOUT, handler.abandon(run, state, reason)).await {
            Ok(task) => task,
            Err(_) => {
                tracing::warn!(task_id = %run.task_id, "abandon handler timed out");
                None
            }
        }
    }

    /// Go `pausedRun.cancelAndDrain`, as a registry method: it closes the
    /// runtime through the registry, counting it as live until it returns.
    /// `pub(crate)`: `executor_wrapper` runs it for a resume ticket the
    /// inner executor never took (Go's defer).
    pub(crate) async fn cancel_and_drain(&self, run: &Arc<PausedRun>) {
        run.cancel.cancel();
        let events = run.events.lock().unwrap().take();
        if let Some(mut events) = events {
            while events.recv().await.is_some() {}
        }
        // Background agents outlive the stream on purpose: only Close stops
        // them.
        if let Some(rt) = &run.rt {
            self.close_runtime(rt, &run.task_id);
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
impl ApprovalRegistry {
    /// Go tests' `<-reg.settled`: waits until every pause handoff ended.
    pub(crate) async fn wait_settled(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        wait_quiet(&self.inner.settled, || self.settling() == 0, deadline).await
    }

    /// Go tests' `<-reg.idle`: waits until no runtime is live.
    pub(crate) async fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        wait_quiet(&self.inner.idle, || self.live() == 0, deadline).await
    }

    /// Go tests' `<-reg.done`.
    pub(crate) fn done_token(&self) -> CancellationToken {
        self.inner.done.clone()
    }

    /// Go tests' `reg.cancelCalls[id]`.
    pub(crate) fn cancel_calls(&self, task_id: &str) -> usize {
        let shared = self.inner.shared.lock().unwrap();
        shared.cancel_calls.get(task_id).copied().unwrap_or(0)
    }

    /// Go tests' `len(reg.canceled) == 0 && len(reg.cancelCalls) == 0`.
    pub(crate) fn cancel_state_empty(&self) -> (bool, bool) {
        let shared = self.inner.shared.lock().unwrap();
        (shared.canceled.is_empty(), shared.cancel_calls.is_empty())
    }
}

/// Go `invalidReply`.
fn invalid_reply(reason: impl Into<String>) -> A2aError {
    let reason = reason.into();
    let mut details = Map::new();
    details.insert("reason".to_string(), Value::String(reason.clone()));
    A2aError::new(ErrorKind::InvalidParams, reason).with_details(details)
}

impl ApprovalRegistry {
    /// Go `validateReply` (approval_reply.go): rejects a message that targets
    /// a task waiting for approval without a valid decision for its pending
    /// call, and a new task in a context whose conversation is held by such a
    /// task.
    ///
    /// Deviations: Go's nil-part guard is unreachable (the wire layer rejects
    /// null parts); Go converts every part through the ADK converter before
    /// searching — this port scans all parts for convertibility first
    /// ([`parts_convertible`]), then decodes function_response parts directly.
    // A2aError is the crate's standard protocol error (~128B: kind, message,
    // details, typed details); boxing it at this boundary would churn every
    // future call site in the server module for no gain.
    #[allow(clippy::result_large_err)]
    pub fn validate_reply(&self, msg: &Message) -> Result<(), A2aError> {
        if msg.task_id.is_empty() {
            if let Some(id) = self.pending_in_context(&msg.context_id) {
                return Err(invalid_reply(format!(
                    "task {id} is waiting for tool approval in this context; reply with its taskId or cancel it"
                )));
            }
            return Ok(());
        }
        let Some(run) = self.pending(&msg.task_id) else {
            return Ok(());
        };
        if !parts_convertible(&msg.parts) {
            return Err(invalid_reply("malformed approval reply"));
        }
        let Some(fr) = function_response(&msg.parts, &run.call_id) else {
            return Err(invalid_reply(format!(
                "expected a function_response for call '{}'",
                run.call_id
            )));
        };
        let decision = fr
            .response
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("");
        let allowed = toolapproval::allowed_decisions(&run.grant);
        // `contains` cannot type-check here: the slice holds `&'static str`
        // while `decision` borrows from the reply, so the argument would need
        // to be `&&'static str`.
        #[allow(clippy::manual_contains)]
        if !allowed.iter().any(|a| *a == decision) {
            return Err(invalid_reply(format!(
                "decision '{decision}' not allowed; expected [{}]",
                allowed.join(", ")
            )));
        }
        if let Some(reason) = fr.response.get("reason") {
            if !reason.is_string() {
                return Err(invalid_reply("reason must be a string"));
            }
        }
        Ok(())
    }
}

/// Go runs `adka2a.ToGenAIParts` over every part before searching for the
/// function response: any part that fails conversion makes the whole reply a
/// "malformed approval reply". The converter's error cases are: an empty text
/// (it falls through to "unknown part type"), and a data part typed
/// `function_response` whose payload does not decode to
/// `{id: string, name: string, response: object}`. Raw and URL parts always
/// convert.
pub(crate) fn parts_convertible(parts: &[Part]) -> bool {
    parts.iter().all(part_convertible)
}

fn part_convertible(part: &Part) -> bool {
    match &part.content {
        PartContent::Text(text) => !text.is_empty(),
        PartContent::Raw(_) | PartContent::Url(_) => true,
        PartContent::Data(data) => match adk_meta(part, "adk_type") {
            Some("function_response") => {
                serde_json::from_value::<FunctionResponse>(data.clone()).is_ok()
            }
            _ => true,
        },
    }
}

/// Go `functionResponse`: returns the FunctionResponse addressed to call_id.
pub(crate) fn function_response(parts: &[Part], call_id: &str) -> Option<FunctionResponse> {
    parts.iter().find_map(|part| {
        let PartContent::Data(data) = &part.content else {
            return None;
        };
        if adk_meta(part, "adk_type") != Some("function_response") {
            return None;
        }
        let fr = serde_json::from_value::<FunctionResponse>(data.clone()).ok()?;
        (fr.id == call_id).then_some(fr)
    })
}

/// Go reads `part.Meta()[adk_type]` (flat metadata map).
fn adk_meta<'a>(part: &'a Part, key: &str) -> Option<&'a str> {
    part.metadata
        .as_ref()
        .and_then(|m| m.get(key))
        .and_then(Value::as_str)
}

/// Go `annotateApprovalParts` (approval_extension.go): adds the extension
/// metadata to the pending function-call parts of an INPUT_REQUIRED status
/// update. The grant comes from the parked run, so what is announced is
/// exactly what approve-in-context stores.
pub fn annotate_approval_parts(update: &mut TaskStatusUpdateEvent, approvals: &ApprovalRegistry) {
    if update.status.state != TaskState::InputRequired {
        return;
    }
    let Some(run) = approvals.pending(&update.task_id) else {
        return;
    };
    let Some(msg) = update.status.message.as_deref_mut() else {
        return;
    };
    for part in &mut msg.parts {
        let PartContent::Data(data) = &part.content else {
            continue;
        };
        let Some(data) = data.as_object() else {
            continue;
        };
        let long_running = part
            .metadata
            .as_ref()
            .and_then(|m| m.get("adk_is_long_running"))
            .and_then(Value::as_bool);
        if adk_meta(part, "adk_type") != Some("function_call") || long_running != Some(true) {
            continue;
        }
        if data.get("id").and_then(Value::as_str) != Some(run.call_id.as_str()) {
            continue;
        }
        let name = data.get("name").and_then(Value::as_str).unwrap_or("");
        let mut meta = Map::new();
        meta.insert(
            "prompt".to_string(),
            Value::String(format!("Tool {name:?} requires approval")),
        );
        meta.insert(
            "responseSchema".to_string(),
            toolapproval::response_schema(&run.grant, "context (contextId)"),
        );
        if !run.raw_args.is_empty() {
            meta.insert(
                "rawArguments".to_string(),
                Value::String(run.raw_args.clone()),
            );
        }
        if !run.grant.is_empty() {
            meta.insert("grant".to_string(), Value::String(run.grant.clone()));
            meta.insert(
                "grantLabel".to_string(),
                Value::String(format!(
                    "allow {} in this context",
                    pattern_label(&run.grant)
                )),
            );
        }
        part.meta_mut()
            .insert(TOOL_APPROVAL_EXTENSION_URI.to_string(), Value::Object(meta));
    }
}

/// Go `a2asrv.Extensions`: tracks requested and activated A2A extensions for
/// a single RPC call.
#[derive(Debug, Clone, Default)]
pub struct Extensions {
    requested_uris: HashSet<String>,
    active_uris: HashSet<String>,
}

impl Extensions {
    /// Parses requested extension URIs from `ServiceParams` (comma-separated
    /// or multi-value `A2A-Extensions` / `X-A2A-Extensions` headers).
    pub fn from_service_params(params: &ServiceParams) -> Self {
        let mut requested_uris = HashSet::new();
        for key in ["a2a-extensions", SVC_PARAM_EXTENSIONS_HEADER] {
            if let Some(vals) = params.get(key) {
                for raw in vals {
                    for uri in raw.split(',') {
                        let trimmed = uri.trim();
                        if !trimmed.is_empty() {
                            requested_uris.insert(trimmed.to_string());
                        }
                    }
                }
            }
        }
        Self {
            requested_uris,
            active_uris: HashSet::new(),
        }
    }

    /// Go `Extensions.Requested`.
    pub fn requested(&self, ext: &AgentExtension) -> bool {
        self.requested_uris.contains(&ext.uri)
    }

    /// Go `Extensions.Activate`.
    pub fn activate(&mut self, ext: &AgentExtension) {
        self.active_uris.insert(ext.uri.clone());
    }

    /// Go `Extensions.Active`.
    pub fn active(&self, ext: &AgentExtension) -> bool {
        self.active_uris.contains(&ext.uri)
    }
}

/// Go `a2asrv.CallContext`: per-RPC call metadata passed through interceptors
/// and handlers.
#[derive(Debug, Clone, Default)]
pub struct CallContext {
    pub service_params: ServiceParams,
    pub extensions: Extensions,
    pub user: Option<String>,
    /// Go `cancelTaskIDKey{}` context value set by [`ApprovalInterceptor::before`]
    /// and consumed by [`ApprovalInterceptor::after`].
    cancel_task_id: Option<TaskId>,
}

impl CallContext {
    /// Go `a2asrv.NewCallContext`.
    pub fn new(service_params: ServiceParams) -> Self {
        let extensions = Extensions::from_service_params(&service_params);
        Self {
            service_params,
            extensions,
            user: None,
            cancel_task_id: None,
        }
    }

    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.extensions
    }
}

/// Typed request payload passed to [`CallInterceptor::before`].
#[derive(Clone, Copy)]
pub enum InterceptorPayload<'a> {
    SendMessage(&'a SendMessageRequest),
    CancelTask(&'a CancelTaskRequest),
    Other,
}

/// Response passed to [`CallInterceptor::after`].
#[derive(Debug, Default)]
pub struct InterceptorResponse {
    pub payload: Option<Task>,
    pub err: Option<A2aError>,
}

/// Go `a2asrv.CallInterceptor`.
pub trait CallInterceptor: Send + Sync {
    #[allow(clippy::result_large_err)]
    fn before(
        &self,
        call_ctx: &mut CallContext,
        payload: InterceptorPayload<'_>,
    ) -> Result<(), A2aError>;

    fn after(&self, call_ctx: &mut CallContext, resp: &mut InterceptorResponse);
}

/// Go `approvalInterceptor` (`approval_reply.go`): validates approval replies
/// before the handler records them, activates the tool-approval extension when
/// enabled, and maps a `CancelTask` that lost the race to `INPUT_REQUIRED`
/// (but whose cleanup canceled the task) to the canceled task.
pub struct ApprovalInterceptor {
    approvals: ApprovalRegistry,
}

impl ApprovalInterceptor {
    pub fn new(approvals: ApprovalRegistry) -> Self {
        Self { approvals }
    }
}

impl CallInterceptor for ApprovalInterceptor {
    fn before(
        &self,
        call_ctx: &mut CallContext,
        payload: InterceptorPayload<'_>,
    ) -> Result<(), A2aError> {
        match payload {
            InterceptorPayload::CancelTask(cancel_req) if self.approvals.tool_approval() => {
                self.approvals.begin_cancel_call(&cancel_req.id);
                call_ctx.cancel_task_id = Some(cancel_req.id.clone());
                Ok(())
            }
            InterceptorPayload::SendMessage(send_req) if self.approvals.tool_approval() => {
                let Some(msg) = send_req.message.as_ref() else {
                    return Ok(());
                };
                let ext = tool_approval_extension();
                if call_ctx.extensions.requested(&ext)
                    || msg.extensions.iter().any(|u| u == &ext.uri)
                {
                    call_ctx.extensions.activate(&ext);
                }
                self.approvals.validate_reply(msg)
            }
            _ => Ok(()),
        }
    }

    fn after(&self, call_ctx: &mut CallContext, resp: &mut InterceptorResponse) {
        let Some(task_id) = call_ctx.cancel_task_id.take() else {
            return;
        };
        let (task, ok) = self.approvals.end_cancel_call(&task_id);
        if ok && resp.err.is_some() {
            resp.payload = task.map(|t| (*t).clone());
            resp.err = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MessageRole;
    use serde_json::json;

    /// Go `closedEvents()`.
    fn closed_events() -> EventStream {
        let (tx, rx) = mpsc::channel(1);
        drop(tx);
        rx
    }

    /// Builds a paused run with a closed (already drained) event stream and a
    /// cancellation token the test can assert on (Go flips a `cancel` bool).
    fn test_paused_run(
        task_id: &str,
        context_id: &str,
        call_id: &str,
    ) -> (PausedRun, CancellationToken) {
        let cancel = CancellationToken::new();
        (
            PausedRun {
                task_id: task_id.to_string(),
                context_id: context_id.to_string(),
                rt: None,
                sess: None,
                events: Mutex::new(Some(closed_events())),
                cancel: cancel.clone(),
                grant: String::new(),
                call_id: call_id.to_string(),
                raw_args: String::new(),
                created: Instant::now(),
                user: None,
            },
            cancel,
        )
    }

    // Go TestApprovalRegistry_BoundToTaskAndCall
    #[tokio::test]
    async fn approval_registry_bound_to_task_and_call() {
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (run, cancel) = test_paused_run("task-1", "ctx", "call-1");
        reg.park(Arc::new(run)).await;

        assert!(
            reg.take("task-2", "call-1").is_none(),
            "another task must not take the run"
        );
        assert!(
            reg.take("task-1", "call-2").is_none(),
            "a different call ID must not take the run"
        );
        reg.cancel("task-2").await;
        assert!(
            !cancel.is_cancelled(),
            "cancelling another task must not cancel the run"
        );

        let run = reg.take("task-1", "call-1").expect("the parked run");
        assert_eq!(run.task_id, "task-1");
    }

    // Go TestApprovalRegistry_RunContextKeepsValuesAndServerLifetime: the run
    // context keeps the invocation's values (trace context, baggage) but not
    // its cancellation, and server shutdown still cancels it. Rust tokens
    // carry no values, so only the lifetime assertions carry over.
    #[tokio::test]
    async fn approval_registry_run_context_keeps_server_lifetime() {
        let server = CancellationToken::new();
        let reg = ApprovalRegistry::new(server.clone(), true);

        let invocation = CancellationToken::new();
        let run = reg.run_context(&invocation);
        invocation.cancel();
        assert!(
            !run.is_cancelled(),
            "a run must survive the invocation that parked it"
        );
        server.cancel();
        // Tokens cancel synchronously through the tree (Go: require.Eventually).
        assert!(run.is_cancelled(), "server shutdown must cancel the run");

        // A disabled registry ties the run to its invocation.
        let disabled = ApprovalRegistry::new(CancellationToken::new(), false);
        let invocation = CancellationToken::new();
        let run = disabled.run_context(&invocation);
        invocation.cancel();
        assert!(
            run.is_cancelled(),
            "a disabled registry ties the run to its invocation"
        );
    }

    // Go TestApprovalRegistry_CloseWaitsForRuntimes: shutdown waits for
    // runtimes to stop before the stores they write to close.
    #[tokio::test]
    async fn approval_registry_close_waits_for_runtimes() {
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (tx, rx) = mpsc::unbounded_channel::<Event>();
        let out = reg.track(rx);
        let consumer = tokio::spawn(async move {
            let mut out = out;
            while out.recv().await.is_some() {}
        });

        let mut closer = tokio::spawn({
            let reg = reg.clone();
            async move {
                reg.close().await;
            }
        });
        // Negative: close must not return while a runtime is still streaming.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut closer)
                .await
                .is_err(),
            "close returned while a runtime was still streaming"
        );
        drop(tx);
        tokio::time::timeout(Duration::from_secs(5), &mut closer)
            .await
            .expect("close did not return after the runtime stopped")
            .expect("close task panicked");
        consumer.await.expect("consumer task panicked");
    }

    // Go TestApprovalRegistry_ParkAfterCloseAbandons: a run that parks after
    // shutdown released the registry is abandoned, not leaked.
    #[tokio::test]
    async fn approval_registry_park_after_close_abandons() {
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let reasons = Arc::new(Mutex::new(Vec::new()));
        reg.set_abandon_handler(Arc::new(ReasonCollector(Arc::clone(&reasons))));
        reg.close().await;

        let (run, cancel) = test_paused_run("task-1", "", "call-1");
        reg.park(Arc::new(run)).await;

        assert!(cancel.is_cancelled());
        assert!(
            reasons.lock().unwrap().is_empty(),
            "the task is failed once its pause is persisted, not before"
        );
        reg.end_handoff("task-1", true).await;
        assert_eq!(
            *reasons.lock().unwrap(),
            vec![APPROVAL_SHUTDOWN_REASON.to_string()]
        );
        assert!(reg.pending("task-1").is_none());
    }

    /// Collects the reasons passed to abandon (Go's inline handler in
    /// TestApprovalRegistry_ParkAfterCloseAbandons).
    struct ReasonCollector(Arc<Mutex<Vec<String>>>);

    #[async_trait]
    impl AbandonHandler for ReasonCollector {
        async fn abandon(
            &self,
            _run: &PausedRun,
            _state: TaskState,
            reason: &str,
        ) -> Option<Arc<Task>> {
            self.0.lock().unwrap().push(reason.to_string());
            None
        }
    }

    // Go TestValidateReply: 16 subcases. The "null part" subcase is pinned at
    // the wire layer (a Rust Part cannot be null; the codec rejects it at
    // decode time instead of inside validateReply).
    #[tokio::test]
    async fn validate_reply_cases() {
        let reg = ApprovalRegistry::new(CancellationToken::new(), true);
        let (mut run1, _) = test_paused_run("task-1", "ctx-1", "call-1");
        run1.grant = "shell:cmd=ls*".to_string();
        reg.park(Arc::new(run1)).await;
        let (run3, _) = test_paused_run("task-3", "ctx-3", "call-3");
        reg.park(Arc::new(run3)).await;

        let reply = |task_id: &str, context_id: &str, parts: Vec<Part>| {
            let mut msg = Message::new(MessageRole::User, parts);
            msg.task_id = task_id.to_string();
            msg.context_id = context_id.to_string();
            msg
        };
        let response = |id: &str, resp: Value| {
            let mut part = Part::data(json!({"id": id, "name": "shell", "response": resp}));
            part.meta_mut().insert(
                "adk_type".to_string(),
                Value::String("function_response".to_string()),
            );
            part
        };

        let cases: Vec<(&str, Message, Option<&str>)> = vec![
            (
                "approve",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "approve"}))],
                ),
                None,
            ),
            (
                "reject",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "reject"}))],
                ),
                None,
            ),
            (
                "other task untouched",
                reply("task-2", "ctx-2", vec![Part::text("hi")]),
                None,
            ),
            (
                "approve-in-context",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "approve-in-context"}))],
                ),
                None,
            ),
            (
                "approve-tool is not an A2A decision",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "approve-tool"}))],
                ),
                Some("decision 'approve-tool' not allowed; expected [approve, approve-in-context, reject]"),
            ),
            (
                "unknown decision",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "x"}))],
                ),
                Some("decision 'x' not allowed; expected [approve, approve-in-context, reject]"),
            ),
            (
                "missing decision",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({}))],
                ),
                Some("decision '' not allowed; expected [approve, approve-in-context, reject]"),
            ),
            (
                "wrong call ID",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-9", json!({"decision": "approve"}))],
                ),
                Some("expected a function_response for call 'call-1'"),
            ),
            (
                "free text",
                reply("task-1", "ctx-1", vec![Part::text("yes")]),
                Some("expected a function_response for call 'call-1'"),
            ),
            (
                "new task in waiting context",
                reply("", "ctx-1", vec![Part::text("hi")]),
                Some("task task-1 is waiting for tool approval in this context; reply with its taskId or cancel it"),
            ),
            (
                "non-string reason",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "reject", "reason": 123}))],
                ),
                Some("reason must be a string"),
            ),
            (
                "null reason",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "reject", "reason": null}))],
                ),
                Some("reason must be a string"),
            ),
            (
                "string reason",
                reply(
                    "task-1",
                    "ctx-1",
                    vec![response("call-1", json!({"decision": "reject", "reason": "no"}))],
                ),
                None,
            ),
            (
                "unscoped call has no approve-in-context",
                reply(
                    "task-3",
                    "ctx-3",
                    vec![response("call-3", json!({"decision": "approve-in-context"}))],
                ),
                Some("decision 'approve-in-context' not allowed; expected [approve, reject]"),
            ),
            (
                "unscoped call can be approved once",
                reply(
                    "task-3",
                    "ctx-3",
                    vec![response("call-3", json!({"decision": "approve"}))],
                ),
                None,
            ),
        ];
        for (name, msg, expected) in &cases {
            match reg.validate_reply(msg) {
                Ok(()) => assert!(expected.is_none(), "{name}: unexpected rejection"),
                Err(err) => {
                    let reason =
                        expected.unwrap_or_else(|| panic!("{name}: unexpected error: {err}"));
                    assert_eq!(err.kind, ErrorKind::InvalidParams, "{name}");
                    assert_eq!(
                        err.details
                            .as_ref()
                            .and_then(|d| d.get("reason"))
                            .and_then(Value::as_str),
                        Some(reason),
                        "{name}"
                    );
                }
            }
        }

        // Go's "null part" subcase: a2a-go decodes a JSON null part as a nil
        // *Part and validateReply rejects it with "message parts must not be
        // null"; the Rust Part codec rejects the whole message at the wire
        // layer instead, one level up.
        let wire: Result<Message, _> = serde_json::from_value(json!({
            "messageId": "m-1",
            "role": "ROLE_USER",
            "parts": [Value::Null, {"text": "hi"}],
        }));
        assert!(wire.is_err(), "a null part must fail at the wire layer");
        let well_formed: Message = serde_json::from_value(json!({
            "messageId": "m-1",
            "role": "ROLE_USER",
            "parts": [{"text": "hi"}],
        }))
        .expect("a well-formed message parses");
        assert_eq!(well_formed.parts.len(), 1);
    }

    // Go TestResumeDecision
    #[test]
    fn resume_decision_cases() {
        let fr = |resp: Value| FunctionResponse {
            id: "call-1".to_string(),
            name: "shell".to_string(),
            response: resp.as_object().unwrap().clone(),
        };
        let cases = [
            (
                "approve",
                fr(json!({"decision": "approve"})),
                ResumeRequest::approve(),
            ),
            (
                "approve-in-context",
                fr(json!({"decision": "approve-in-context"})),
                ResumeRequest::approve_tool("shell:cmd=ls*"),
            ),
            (
                "reject with reason",
                fr(json!({"decision": "reject", "reason": "nope"})),
                ResumeRequest::reject("nope"),
            ),
        ];
        for (name, fr, want) in &cases {
            assert_eq!(resume_decision(fr, "shell:cmd=ls*"), *want, "{name}");
        }

        // An empty grant must never become a whole-tool grant.
        let fr = fr(json!({"decision": "approve-in-context"}));
        assert_eq!(
            resume_decision(&fr, ""),
            ResumeRequest::reject(""),
            "an empty grant must never become a whole-tool grant"
        );
    }

    // Go TestApprovalInterceptor_ActivatesExtensionOnlyWhenEnabled
    #[tokio::test]
    async fn approval_interceptor_activates_extension_only_when_enabled() {
        for enabled in [false, true] {
            let server_token = CancellationToken::new();
            let reg = ApprovalRegistry::new(server_token.clone(), enabled);
            let mut call_ctx = CallContext::new(ServiceParams::new([(
                SVC_PARAM_EXTENSIONS_HEADER.to_string(),
                vec![TOOL_APPROVAL_EXTENSION_URI.to_string()],
            )]));
            let interceptor = ApprovalInterceptor::new(reg.clone());
            let msg = Message::new(MessageRole::User, vec![Part::text("hi")]);
            let req = SendMessageRequest {
                message: Some(msg),
                ..Default::default()
            };
            interceptor
                .before(&mut call_ctx, InterceptorPayload::SendMessage(&req))
                .expect("before should succeed");
            assert_eq!(
                call_ctx.extensions().active(&tool_approval_extension()),
                enabled,
                "enabled={enabled}"
            );
            reg.close().await;
        }
    }

    // Go TestApprovalInterceptor_CancelResult
    #[tokio::test]
    async fn approval_interceptor_cancel_result() {
        let server_token = CancellationToken::new();
        let reg = ApprovalRegistry::new(server_token, true);
        let interceptor = ApprovalInterceptor::new(reg.clone());

        let begin = |task_id: &str| {
            let mut call_ctx = CallContext::default();
            let cancel_req = CancelTaskRequest {
                id: task_id.to_string(),
                ..Default::default()
            };
            interceptor
                .before(&mut call_ctx, InterceptorPayload::CancelTask(&cancel_req))
                .expect("before should succeed");
            call_ctx
        };
        let end = |mut call_ctx: CallContext, err: A2aError| {
            let mut resp = InterceptorResponse {
                payload: None,
                err: Some(err),
            };
            interceptor.after(&mut call_ctx, &mut resp);
            resp
        };

        let not_cancelable = || A2aError::new(ErrorKind::TaskNotCancelable, "failed to cancel");
        let queue_closed =
            || A2aError::new(ErrorKind::InternalError, "cancelation failed: queue closed");

        let resp = end(begin("task-1"), not_cancelable());
        assert_eq!(
            resp.err.as_ref().map(|e| e.kind),
            Some(ErrorKind::TaskNotCancelable),
            "no fallback cancel: the failure is genuine"
        );
        assert!(resp.payload.is_none());

        let first = begin("task-1");
        let second = begin("task-1");
        let canceled = Task {
            id: "task-1".to_string(),
            status: crate::types::TaskStatus {
                state: TaskState::Canceled,
                ..Default::default()
            },
            ..Default::default()
        };
        {
            let mut shared = reg.inner.shared.lock().unwrap();
            shared
                .canceled
                .insert("task-1".to_string(), Arc::new(canceled.clone()));
        }

        let resp = end(first, not_cancelable());
        assert!(resp.err.is_none());
        assert_eq!(resp.payload.as_ref(), Some(&canceled));

        let resp = end(second, queue_closed());
        assert!(
            resp.err.is_none(),
            "a request sharing the cancellation gets the fallback too"
        );
        assert_eq!(resp.payload.as_ref(), Some(&canceled));

        {
            let shared = reg.inner.shared.lock().unwrap();
            assert!(
                shared.canceled.is_empty(),
                "the fallback is dropped once its requests end"
            );
            assert!(shared.cancel_calls.is_empty());
        }

        let resp = end(begin("task-1"), not_cancelable());
        assert_eq!(
            resp.err.as_ref().map(|e| e.kind),
            Some(ErrorKind::TaskNotCancelable),
            "a later cancel does not reuse the fallback"
        );

        reg.close().await;
    }
}
