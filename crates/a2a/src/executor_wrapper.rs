//! Port of Go `pkg/a2a/executor_wrapper.go`: wraps the A2A executor with the
//! tool-approval pause/resume/cancel semantics and the A2A-spec artifact fix.
//!
//! Go file → Rust mapping:
//! - `executorWrapper` + `newExecutorWrapper` → [`ExecutorWrapper`]
//! - `Execute` (resume + final-event gating) → [`AgentExecutor::execute`] impl
//! - `takeResume` → [`ExecutorWrapper::take_resume`]
//! - `Cancel` (canceling mark + hooks) → [`AgentExecutor::cancel`] impl
//! - `Cleanup` (handoff/resolve/cancel settlement) → [`AgentExecutor::cleanup`] impl
//! - `isFinalStatus` → [`is_final_status`]
//! - `fixArtifactEvents` → [`fix_artifact_item`] (deviation below)
//! - `approvalExpiredReason` → [`crate::approval::APPROVAL_EXPIRED_REASON`]
//!
//! # Deviations from Go
//!
//! - **No ADK executor**: Go wraps `adka2a.Executor` (ADK SDK). ADK has no
//!   Rust counterpart — [`AgentExecutor`] is the seam trait; the `adapter`
//!   module implements it over the ruagent runtime. The wrapper holds an
//!   `Arc<dyn AgentExecutor>` and layers approval logic on top.
//! - **ctx plumbing → explicit fields**: Go's `withTaskInfo`/`withResume`
//!   context values become [`Execution`] fields (task info is derivable from
//!   the [`ExecutorContext`]; the resume ticket travels out-of-band, same as
//!   [`crate::approval`]).
//! - **`fixArtifactEvents` is structurally a no-op**: Go fixes artifact
//!   events whose `Parts` is nil — the A2A spec requires an array. Rust's
//!   `Artifact.parts` is `Vec<Part>`: nil is unrepresentable and the wire
//!   layer rejects null parts, so [`fix_artifact_item`] has nothing to
//!   replace. The wire-shape guarantee it defends (`"parts":[]` always
//!   emitted, never omitted) lives in [`crate::types::Artifact`]'s serde
//!   attributes and in the ported tests.
//! - **Nil-part guard unreachable**: Go's `slices.Contains(parts, nil)`
//!   check in `takeResume` cannot fire (wire layer rejects null parts).
//! - **`ExecutorContext` field set**: `RelatedTasks` and `ServiceParams` are
//!   omitted — no `pkg/a2a` consumer reads them; the server module adds them
//!   back if the a2asrv handler port needs them. `User` (`*a2asrv.User`)
//!   narrows to the caller name (crate convention: [`crate::ctx::Ctxt`]'s
//!   `call_user`, [`crate::approval::PausedRun`]'s `user`).
//! - **Event items are `Result`**: Go yields `(event, error)` pairs; a Rust
//!   `Err` item is Go's `(nil, err)`.
//! - **Abandoned executions**: dropping the `execute` future without
//!   signalling skips the unused-ticket drain below; the registry's expiry
//!   sweep ([`crate::approval::ApprovalRegistry::evict_expired`]) is the
//!   safety net.
//!
//! [`crate::ctx::Ctxt`]: crate::ctx

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::approval::{
    annotate_approval_parts, function_response, parts_convertible, ApprovalHookPoint,
    ApprovalRegistry, ResumeTicket, APPROVAL_EXPIRED_REASON,
};
use crate::error::A2aError;
use crate::types::{
    Message, MessageRole, Part, SendMessageResult, StreamResponse, Task, TaskId, TaskInfo,
    TaskInfoProvider, TaskState, TaskStatusUpdateEvent,
};

/// Go `a2asrv.ExecutorContext`: information about an incoming A2A request,
/// passed to the executor.
#[derive(Debug, Clone, Default)]
pub struct ExecutorContext {
    /// The message which triggered the execution. Nil for a cancel request.
    pub message: Option<Box<Message>>,
    /// Task ID, or a newly generated UUIDv4 when the message referenced no
    /// task.
    pub task_id: TaskId,
    /// Present when the request message specified a task ID.
    pub stored_task: Option<Task>,
    /// Server-generated context identifier, matching the task's ContextID.
    pub context_id: String,
    /// Metadata of the request which triggered the call.
    pub metadata: Option<Map<String, Value>>,
    /// Go `*a2asrv.User`, narrowed to the caller name owning the task in the
    /// task store (crate convention: `Ctxt::call_user`, `PausedRun::user`).
    pub user: Option<String>,
    /// Optional ID of the agent owner.
    pub tenant: String,
}

impl ExecutorContext {
    /// Go `ExecutorContext.TaskInfo`: information used for associating
    /// events with a task.
    pub fn task_info(&self) -> TaskInfo {
        TaskInfo {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
        }
    }
}

impl TaskInfoProvider for ExecutorContext {
    fn task_info(&self) -> TaskInfo {
        self.task_info()
    }
}

/// What [`ExecutorWrapper`] hands the inner executor for one execution. Go
/// plumbs all of it through `context.Context`; Rust passes it explicitly
/// (module doc above).
pub struct Execution<'a> {
    pub exec_ctx: &'a ExecutorContext,
    /// Go's ctx cancellation: the server's execution-scoped token. The
    /// inner executor must stop producing when it fires.
    pub cancel: CancellationToken,
    /// Go `withResume(ctx, ticket)`: the ticket of a reply resuming a parked
    /// run. `None` for a fresh execution.
    pub resume: Option<Arc<ResumeTicket>>,
}

/// Go's `yield func(a2a.Event, error) bool`: forward one event to the
/// consumer. Returns `false` when the consumer stopped consuming — the
/// executor must then stop producing. The lifetime parameter ties the
/// trait object to the borrow chain it was handed in (a wrapper-layer
/// closure captures the layer below's `emit`).
pub type Emit<'a> = dyn FnMut(Result<StreamResponse, A2aError>) -> bool + Send + 'a;

/// Go `a2asrv.AgentExecutor` + `a2asrv.AgentExecutionCleaner` merged into
/// one trait: this port has a single executor chain (adapter → wrapper →
/// server), so Go's optional-cleaner detection has no consumer. Go's
/// `executorWrapper` asserts both interfaces; [`ExecutorWrapper`] implements
/// all three methods.
#[async_trait]
pub trait AgentExecutor: Send + Sync + 'static {
    /// Go `AgentExecutor.Execute`: run the agent, translate its outputs to
    /// A2A events and emit them. Failures are reported as `Err` items
    /// through `emit` (Go yields `(nil, err)`).
    async fn execute(&self, run: Execution<'_>, emit: &mut Emit<'_>);

    /// Go `AgentExecutor.Cancel`: stop work on a task. The simplest
    /// implementation emits one `TaskStateCanceled` status update.
    async fn cancel(&self, exec_ctx: &ExecutorContext, emit: &mut Emit<'_>);

    /// Go `AgentExecutionCleaner.Cleanup`: called after the execution
    /// completes with either result or an error. The SDK joins the execution
    /// and persists its result before calling it, so no park can follow.
    /// `result` is `None` when the execution failed without one (Go's nil
    /// `a2a.SendMessageResult`).
    async fn cleanup(
        &self,
        exec_ctx: &ExecutorContext,
        result: Option<SendMessageResult>,
        err: Option<A2aError>,
    );
}

/// Go `executorWrapper`: wraps the inner executor, fixes artifact update
/// events for the A2A spec, and layers the tool-approval pause/resume/
/// cancel semantics on top.
pub struct ExecutorWrapper {
    executor: Arc<dyn AgentExecutor>,
    approvals: ApprovalRegistry,
}

impl ExecutorWrapper {
    /// Go `newExecutorWrapper(config, approvals)`. The ADK executor
    /// construction has no Rust counterpart: the caller injects the executor
    /// (the `adapter` module builds it over the ruagent runtime).
    pub fn new(executor: Arc<dyn AgentExecutor>, approvals: ApprovalRegistry) -> Self {
        Self {
            executor,
            approvals,
        }
    }

    /// Go `takeResume`: takes the run parked for the task when the message
    /// answers its pending call.
    fn take_resume(&self, exec_ctx: &ExecutorContext) -> Option<ResumeTicket> {
        let run = self.approvals.pending(&exec_ctx.task_id)?;
        let msg = exec_ctx.message.as_deref()?;
        // Go: `slices.Contains(execCtx.Message.Parts, nil)` — unreachable:
        // the wire layer rejects null parts. Go converts every part through
        // `adka2a.ToGenAIParts` before searching; this port checks
        // convertibility first, then decodes directly (same split as
        // [`crate::approval`]'s `validate_reply`).
        if !parts_convertible(&msg.parts) {
            return None;
        }
        let response = function_response(&msg.parts, &run.call_id)?;
        let run = self.approvals.take(&exec_ctx.task_id, &run.call_id)?;
        Some(ResumeTicket::new(run, response))
    }
}

#[async_trait]
impl AgentExecutor for ExecutorWrapper {
    /// Go `executorWrapper.Execute`.
    async fn execute(&self, mut run: Execution<'_>, emit: &mut Emit<'_>) {
        if !self.approvals.tool_approval() {
            // Go: fix artifact events, forward everything else unchanged.
            let mut fixed = |item: Result<StreamResponse, A2aError>| -> bool {
                let mut item = item;
                fix_artifact_item(&mut item);
                emit(item)
            };
            self.executor.execute(run, &mut fixed).await;
            return;
        }

        // Go: a reply to a parked INPUT_REQUIRED run resumes it.
        let mut ticket = None;
        if let Some(task) = &run.exec_ctx.stored_task {
            if task.status.state == TaskState::InputRequired {
                match self.take_resume(run.exec_ctx) {
                    Some(t) => ticket = Some(Arc::new(t)),
                    None => {
                        // The parked run expired or was lost in a restart:
                        // nothing can resume it, and starting a new model
                        // turn would answer a question nobody asked.
                        let info = run.exec_ctx.task_info();
                        let msg = Message::for_task(
                            MessageRole::Agent,
                            &info,
                            vec![Part::text(APPROVAL_EXPIRED_REASON)],
                        );
                        let event =
                            TaskStatusUpdateEvent::new_event(&info, TaskState::Failed, Some(msg));
                        let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
                        return;
                    }
                }
            }
        }
        run.resume = ticket.clone();

        // Go: fixed artifact events + final-event gating.
        let approvals = self.approvals.clone();
        let task_id = run.exec_ctx.task_id.clone();
        let mut gated = |item: Result<StreamResponse, A2aError>| -> bool {
            let mut item = item;
            fix_artifact_item(&mut item);
            let is_final = match &item {
                Ok(event) => is_final_status(event),
                Err(_) => false,
            };
            if is_final {
                // A concurrent CancelTask writes CANCELED to this execution's
                // queue; a final event published first would win and strand
                // the task.
                let canceling = {
                    let mut canceling = false;
                    if let Ok(StreamResponse::StatusUpdate(update)) = &mut item {
                        canceling = approvals.is_canceling(&task_id);
                        if !canceling {
                            annotate_approval_parts(update, &approvals);
                        }
                    }
                    canceling
                };
                let ok = if canceling { true } else { emit(item) };
                approvals.run_hook(ApprovalHookPoint::AfterFinalEvent, &task_id);
                return ok;
            }
            emit(item)
        };
        self.executor.execute(run, &mut gated).await;

        // Go's defer: an unused ticket means the run was never resumed —
        // cancel and drain it instead of leaking the parked runtime.
        if let Some(ticket) = &ticket {
            if !ticket.is_used() {
                self.approvals.cancel_and_drain(&ticket.run).await;
            }
        }
    }

    /// Go `executorWrapper.Cancel`.
    async fn cancel(&self, exec_ctx: &ExecutorContext, emit: &mut Emit<'_>) {
        if !self.approvals.tool_approval() {
            self.executor.cancel(exec_ctx, emit).await;
            return;
        }
        // Mark the task canceling before the executor emits CANCELED, so an
        // execution about to pause publishes nothing final. The parked run,
        // if any, is released in `cleanup` once the outcome is known.
        self.approvals.mark_canceling(&exec_ctx.task_id);
        self.approvals
            .run_hook(ApprovalHookPoint::BeforeCancelEvent, &exec_ctx.task_id);
        let approvals = self.approvals.clone();
        let task_id = exec_ctx.task_id.clone();
        let mut hooked = |item: Result<StreamResponse, A2aError>| -> bool {
            let ok = emit(item);
            approvals.run_hook(ApprovalHookPoint::AfterCancelEvent, &task_id);
            ok
        };
        self.executor.cancel(exec_ctx, &mut hooked).await;
    }

    /// Go `executorWrapper.Cleanup`.
    async fn cleanup(
        &self,
        exec_ctx: &ExecutorContext,
        result: Option<SendMessageResult>,
        err: Option<A2aError>,
    ) {
        if self.approvals.tool_approval() {
            // Go's zero-value state is Unspecified; only a Task result
            // carries one.
            let state = match &result {
                Some(SendMessageResult::Task(task)) => task.status.state,
                _ => TaskState::Unspecified,
            };
            if exec_ctx.message.is_some() {
                self.approvals
                    .end_handoff(&exec_ctx.task_id, state == TaskState::InputRequired)
                    .await;
            }
            if exec_ctx.message.is_none() {
                self.approvals
                    .resolve_cancel(&exec_ctx.task_id, state == TaskState::Canceled)
                    .await;
            } else if state != TaskState::InputRequired {
                self.approvals.cancel(&exec_ctx.task_id).await;
            }
        }
        self.executor.cleanup(exec_ctx, result, err).await;
    }
}

/// Go `isFinalStatus`: reports whether the event ends the execution.
pub(crate) fn is_final_status(event: &StreamResponse) -> bool {
    match event {
        StreamResponse::StatusUpdate(update) => {
            update.status.state.terminal() || update.status.state == TaskState::InputRequired
        }
        _ => false,
    }
}

/// Go `fixArtifactEvents`' per-event fix (`executor_wrapper.go:157-172`): an
/// artifact update event with nil `Parts` gets an empty slice — the A2A spec
/// requires `"parts":[]`, never null. Rust's `Artifact.parts` is `Vec<Part>`:
/// nil is unrepresentable (and the wire layer rejects null parts), so there
/// is nothing to replace. The wire shape it defends is pinned by
/// [`crate::types::Artifact`]'s serde attributes and the ported tests below.
fn fix_artifact_item(item: &mut Result<StreamResponse, A2aError>) {
    if let Ok(StreamResponse::ArtifactUpdate(_)) = item {
        // Go: `artifactEvent.Artifact.Parts = a2a.ContentParts{}` when nil.
        // Rust: `Vec<Part>` is never nil — nothing to replace.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalHook, PausedRun};
    use crate::error::ErrorKind;
    use crate::types::{Artifact, MetadataCarrier, TaskArtifactUpdateEvent, TaskStatus};
    use ruagent_runtime::runtime::Event;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;
    use tokio::sync::mpsc;

    /// Go's `sourceOf` + `collect` + `fixArtifactEvents` adapter chain: the
    /// source yields items (stopping when the consumer returns `false`),
    /// [`fix_artifact_item`] is applied to each, and the results are
    /// collected. In production the same fix lives inside the wrapper's emit
    /// closures (see [`ExecutorWrapper::execute`]).
    fn fix_artifact_events(
        source: impl FnOnce(&mut (dyn FnMut(Result<StreamResponse, A2aError>) -> bool + Send)),
    ) -> Vec<Result<StreamResponse, A2aError>> {
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            let mut item = item;
            fix_artifact_item(&mut item);
            collected.push(item);
            true
        };
        source(&mut emit);
        collected
    }

    /// The standard execution context of the Go fixtures.
    fn exec_ctx() -> ExecutorContext {
        ExecutorContext {
            task_id: "test-task".to_string(),
            context_id: "test-context".to_string(),
            ..Default::default()
        }
    }

    // A2aError is the crate's standard protocol error (~128B); same rationale
    // as approval.rs's validate_reply — boxing it here would churn every
    // script item for no gain.
    #[allow(clippy::result_large_err)]
    fn working_event(info: &TaskInfo) -> Result<StreamResponse, A2aError> {
        Ok(StreamResponse::StatusUpdate(Box::new(
            TaskStatusUpdateEvent::new_event(info, TaskState::Working, None),
        )))
    }

    /// A task stored in INPUT_REQUIRED (Go: the stored task of a paused run).
    fn input_required_task(task_id: &str, context_id: &str) -> Task {
        Task {
            id: task_id.to_string(),
            context_id: context_id.to_string(),
            status: TaskStatus {
                message: None,
                state: TaskState::InputRequired,
                timestamp: None,
            },
            ..Default::default()
        }
    }

    /// A client reply answering `call_id`: a `function_response` data part
    /// (the wire shape `approval.rs`'s `validate_reply` pins).
    fn reply_message(info: &TaskInfo, call_id: &str) -> Message {
        let mut part = Part::data(json!({
            "id": call_id,
            "name": "shell",
            "response": { "decision": "approve" },
        }));
        part.meta_mut().insert(
            "adk_type".to_string(),
            Value::String("function_response".to_string()),
        );
        Message::for_task(MessageRole::User, info, vec![part])
    }

    /// Builds a paused run with a closed (already drained) event stream and
    /// a cancellation token the test asserts on — mirrors `approval.rs`'s
    /// private test helper.
    fn test_paused_run(task_id: &str, call_id: &str) -> (PausedRun, CancellationToken) {
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel::<Event>(1);
        drop(tx);
        (
            PausedRun {
                task_id: task_id.to_string(),
                context_id: "ctx".to_string(),
                rt: None,
                sess: None,
                events: Mutex::new(Some(rx)),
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

    /// Test double for Go's `adka2a.Executor` (no Rust counterpart — module
    /// doc): `execute` replays a scripted item list (stopping when the
    /// consumer returns `false`), `cancel` emits the single Canceled status
    /// update Go's TestExecutorWrapper_Cancel relies on, `cleanup` records
    /// its call.
    struct FakeExecutor {
        script: Vec<Result<StreamResponse, A2aError>>,
        /// Go: the executor takes the resume ticket (marks it used) when it
        /// resumes a parked run.
        takes_resume: bool,
        executes: Arc<AtomicUsize>,
        seen_resume: Arc<AtomicBool>,
        cleaned: Arc<AtomicUsize>,
    }

    impl FakeExecutor {
        fn new(script: Vec<Result<StreamResponse, A2aError>>) -> Self {
            Self {
                script,
                takes_resume: false,
                executes: Arc::new(AtomicUsize::new(0)),
                seen_resume: Arc::new(AtomicBool::new(false)),
                cleaned: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn taking_resume(mut self) -> Self {
            self.takes_resume = true;
            self
        }
    }

    #[async_trait]
    impl AgentExecutor for FakeExecutor {
        async fn execute(&self, run: Execution<'_>, emit: &mut Emit<'_>) {
            self.executes.fetch_add(1, Ordering::SeqCst);
            if let Some(ticket) = &run.resume {
                self.seen_resume.store(true, Ordering::SeqCst);
                if self.takes_resume {
                    ticket.mark_used();
                }
            }
            for item in self.script.clone() {
                if !emit(item) {
                    return;
                }
            }
        }

        async fn cancel(&self, exec_ctx: &ExecutorContext, emit: &mut Emit<'_>) {
            let event =
                TaskStatusUpdateEvent::new_event(&exec_ctx.task_info(), TaskState::Canceled, None);
            let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
        }

        async fn cleanup(
            &self,
            _exec_ctx: &ExecutorContext,
            _result: Option<SendMessageResult>,
            _err: Option<A2aError>,
        ) {
            self.cleaned.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A source that never stops producing (Go's `for { yield(...) }` loop),
    /// counting each emit. The cap keeps a broken stop-propagation a failed
    /// assert instead of a hung suite.
    struct InfiniteExecutor {
        emits: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AgentExecutor for InfiniteExecutor {
        async fn execute(&self, run: Execution<'_>, emit: &mut Emit<'_>) {
            let event = StreamResponse::StatusUpdate(Box::new(TaskStatusUpdateEvent::new_event(
                &run.exec_ctx.task_info(),
                TaskState::Working,
                None,
            )));
            for _ in 0..1000 {
                self.emits.fetch_add(1, Ordering::SeqCst);
                if !emit(Ok(event.clone())) {
                    return;
                }
            }
        }

        async fn cancel(&self, _exec_ctx: &ExecutorContext, _emit: &mut Emit<'_>) {}

        async fn cleanup(
            &self,
            _exec_ctx: &ExecutorContext,
            _result: Option<SendMessageResult>,
            _err: Option<A2aError>,
        ) {
        }
    }

    // Go TestFixArtifactEvents_NilParts. Rust's `Artifact.parts` cannot be
    // nil (`Vec<Part>`), so the test pins what the fix defended: the wire
    // shape — `"parts":[]` always present, never omitted.
    #[test]
    fn fix_artifact_events_nil_parts() {
        let event = StreamResponse::ArtifactUpdate(Box::new(TaskArtifactUpdateEvent {
            append: true,
            artifact: Artifact {
                artifact_id: "test-artifact".to_string(),
                parts: Vec::new(),
                ..Default::default()
            },
            context_id: "test-context".to_string(),
            task_id: "test-task".to_string(),
            ..Default::default()
        }));
        let events = fix_artifact_events(|emit| {
            let _ = emit(Ok(event));
        });
        assert_eq!(events.len(), 1);
        let fixed = match &events[0] {
            Ok(StreamResponse::ArtifactUpdate(update)) => update.artifact.clone(),
            other => panic!("expected an artifact update, got {other:?}"),
        };
        // Go: NotNil + Empty on the fixed Parts.
        assert!(fixed.parts.is_empty());
        // Go: json.Marshal → `{"artifactId":"test-artifact","parts":[]}`.
        let value = serde_json::to_value(&fixed).expect("artifact serializes");
        assert_eq!(value, json!({"artifactId": "test-artifact", "parts": []}));
    }

    // Go TestFixArtifactEvents_WithParts.
    #[test]
    fn fix_artifact_events_with_parts() {
        let event = StreamResponse::ArtifactUpdate(Box::new(TaskArtifactUpdateEvent {
            append: true,
            artifact: Artifact {
                artifact_id: "test-artifact".to_string(),
                parts: vec![Part::text("Hello")],
                ..Default::default()
            },
            context_id: "test-context".to_string(),
            task_id: "test-task".to_string(),
            ..Default::default()
        }));
        let events = fix_artifact_events(|emit| {
            let _ = emit(Ok(event));
        });
        assert_eq!(events.len(), 1);
        let fixed = match &events[0] {
            Ok(StreamResponse::ArtifactUpdate(update)) => update.artifact.clone(),
            other => panic!("expected an artifact update, got {other:?}"),
        };
        assert_eq!(fixed.parts.len(), 1);
        assert_eq!(fixed.parts[0].text_content(), "Hello");
    }

    // Go TestFixArtifactEvents_NonArtifactEvent (assert.Same → identity;
    // Rust: structural equality of the same event).
    #[test]
    fn fix_artifact_events_non_artifact_event() {
        let info = TaskInfo {
            task_id: "test-task".to_string(),
            context_id: "test-context".to_string(),
        };
        let event = TaskStatusUpdateEvent::new_event(&info, TaskState::Completed, None);
        let expected = event.clone();
        let events = fix_artifact_events(|emit| {
            let _ = emit(Ok(StreamResponse::StatusUpdate(Box::new(event))));
        });
        assert_eq!(events.len(), 1);
        match &events[0] {
            Ok(StreamResponse::StatusUpdate(update)) => assert_eq!(**update, expected),
            other => panic!("the event passed through unchanged, got {other:?}"),
        }
    }

    // Go TestFixArtifactEvents_ErrorPassthrough (require.ErrorIs —
    // A2aError has no PartialEq, kind + message identify it).
    #[test]
    fn fix_artifact_events_error_passthrough() {
        let events = fix_artifact_events(|emit| {
            let _ = emit(Err(A2aError::new(
                ErrorKind::InternalError,
                "agent run failed",
            )));
        });
        assert_eq!(events.len(), 1);
        match &events[0] {
            Err(err) => {
                assert_eq!(err.kind, ErrorKind::InternalError);
                assert_eq!(err.message, "agent run failed");
            }
            Ok(event) => panic!("the error passes through with no event, got {event:?}"),
        }
    }

    // Go TestFixArtifactEvents_StopsSourceWhenConsumerStops — mapped at the
    // wrapper level: the disabled-path emit closure IS the production
    // `fixArtifactEvents`, so the stop signal travels source → wrapper fix
    // → consumer exactly like Go's iterator chain. (Channels are push-
    // based; the synchronous emit chain reproduces Go's pull bool.)
    #[tokio::test]
    async fn stops_source_when_consumer_stops() {
        let emits = Arc::new(AtomicUsize::new(0));
        let wrapper = ExecutorWrapper::new(
            Arc::new(InfiniteExecutor {
                emits: emits.clone(),
            }),
            ApprovalRegistry::new(CancellationToken::new(), false),
        );
        let exec_ctx = exec_ctx();
        let mut consumed = 0;
        let mut emit = |_item: Result<StreamResponse, A2aError>| -> bool {
            consumed += 1;
            false // the consumer stops after the first event
        };
        wrapper
            .execute(
                Execution {
                    exec_ctx: &exec_ctx,
                    cancel: CancellationToken::new(),
                    resume: None,
                },
                &mut emit,
            )
            .await;
        assert_eq!(emits.load(Ordering::SeqCst), 1);
        assert_eq!(consumed, 1);
    }

    // Go TestExecutorWrapper_Cancel — `testApprovals` is a DISABLED registry
    // (adapter_run_test.go:214), so this pins the pure-delegation path: the
    // inner executor's simplest Cancel (one Canceled status update) reaches
    // the consumer unchanged.
    #[tokio::test]
    async fn executor_wrapper_cancel() {
        let wrapper = ExecutorWrapper::new(
            Arc::new(FakeExecutor::new(vec![])),
            ApprovalRegistry::new(CancellationToken::new(), false),
        );
        let exec_ctx = exec_ctx();
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            collected.push(item);
            true
        };
        wrapper.cancel(&exec_ctx, &mut emit).await;
        assert_eq!(collected.len(), 1);
        match &collected[0] {
            Ok(StreamResponse::StatusUpdate(update)) => {
                assert_eq!(update.status.state, TaskState::Canceled);
                assert_eq!(update.task_id, "test-task");
            }
            other => panic!("cancel emits one Canceled status update, got {other:?}"),
        }
    }

    // Edge: the enabled Cancel path marks the task canceling before the
    // inner runs and fires the hooks around every yielded event (Go
    // executorWrapper.Cancel's approval branch).
    #[tokio::test]
    async fn cancel_marks_canceling_and_runs_hooks() {
        let approvals = ApprovalRegistry::new(CancellationToken::new(), true);
        let hooks: Arc<Mutex<Vec<(ApprovalHookPoint, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let recorder = {
            let hooks = hooks.clone();
            Arc::new(move |point: ApprovalHookPoint, task_id: &str| {
                hooks.lock().unwrap().push((point, task_id.to_string()));
            }) as ApprovalHook
        };
        approvals.set_hook(recorder);
        let wrapper = ExecutorWrapper::new(Arc::new(FakeExecutor::new(vec![])), approvals.clone());
        let exec_ctx = exec_ctx();
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            collected.push(item);
            true
        };
        wrapper.cancel(&exec_ctx, &mut emit).await;
        assert!(approvals.is_canceling("test-task"));
        assert_eq!(
            *hooks.lock().unwrap(),
            vec![
                (
                    ApprovalHookPoint::BeforeCancelEvent,
                    "test-task".to_string()
                ),
                (ApprovalHookPoint::AfterCancelEvent, "test-task".to_string()),
            ]
        );
        // The Canceled event still reached the consumer.
        assert_eq!(collected.len(), 1);
    }

    // Edge: an INPUT_REQUIRED stored task whose parked run is gone (expired
    // or lost in a restart) fails with the approval-expired reason; the
    // inner executor never runs (Go executorWrapper.Execute's takeResume
    // failure branch).
    #[tokio::test]
    async fn execute_expired_resume_emits_failed() {
        let inner = FakeExecutor::new(vec![]);
        let executes = inner.executes.clone();
        let wrapper = ExecutorWrapper::new(
            Arc::new(inner),
            ApprovalRegistry::new(CancellationToken::new(), true),
        );
        let mut exec_ctx = exec_ctx();
        exec_ctx.stored_task = Some(input_required_task("test-task", "test-context"));
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            collected.push(item);
            true
        };
        wrapper
            .execute(
                Execution {
                    exec_ctx: &exec_ctx,
                    cancel: CancellationToken::new(),
                    resume: None,
                },
                &mut emit,
            )
            .await;
        assert_eq!(
            executes.load(Ordering::SeqCst),
            0,
            "the inner executor must not run"
        );
        assert_eq!(collected.len(), 1);
        match &collected[0] {
            Ok(StreamResponse::StatusUpdate(update)) => {
                assert_eq!(update.status.state, TaskState::Failed);
                let msg = update.status.message.as_ref().expect("failure reason");
                assert_eq!(msg.parts.len(), 1);
                assert_eq!(msg.parts[0].text_content(), APPROVAL_EXPIRED_REASON);
            }
            other => panic!("expected a FAILED status update, got {other:?}"),
        }
    }

    // Edge: a reply answering the pending call resumes the parked run — the
    // wrapper hands the ticket to the inner executor and, because the run
    // was taken, leaves it alive (Go's defer only drains UNUSED tickets).
    #[tokio::test]
    async fn execute_resume_taken_keeps_run_alive() {
        let approvals = ApprovalRegistry::new(CancellationToken::new(), true);
        let (run, cancel) = test_paused_run("task-1", "call-1");
        approvals.park(Arc::new(run)).await;
        let info = TaskInfo {
            task_id: "task-1".to_string(),
            context_id: "ctx".to_string(),
        };
        let inner = FakeExecutor::new(vec![working_event(&info)]).taking_resume();
        let seen_resume = inner.seen_resume.clone();
        let wrapper = ExecutorWrapper::new(Arc::new(inner), approvals.clone());
        let mut exec_ctx = ExecutorContext {
            task_id: info.task_id.clone(),
            context_id: info.context_id.clone(),
            ..Default::default()
        };
        exec_ctx.stored_task = Some(input_required_task("task-1", "ctx"));
        exec_ctx.message = Some(Box::new(reply_message(&info, "call-1")));
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            collected.push(item);
            true
        };
        wrapper
            .execute(
                Execution {
                    exec_ctx: &exec_ctx,
                    cancel: CancellationToken::new(),
                    resume: None,
                },
                &mut emit,
            )
            .await;
        assert!(
            seen_resume.load(Ordering::SeqCst),
            "execute received the resume ticket"
        );
        assert!(
            !cancel.is_cancelled(),
            "a taken run is not drained (Go's defer skips used tickets)"
        );
        // The inner's WORKING event passed through the gating unchanged.
        assert_eq!(collected.len(), 1);
        match &collected[0] {
            Ok(StreamResponse::StatusUpdate(update)) => {
                assert_eq!(update.status.state, TaskState::Working);
            }
            other => panic!("expected the WORKING event, got {other:?}"),
        }
    }

    // Edge: the reply did not resume the run (the executor ignored the
    // ticket): Go's defer cancelAndDrains it — the parked runtime must not
    // leak.
    #[tokio::test]
    async fn execute_resume_unused_ticket_drains_run() {
        let approvals = ApprovalRegistry::new(CancellationToken::new(), true);
        let (run, cancel) = test_paused_run("task-1", "call-1");
        approvals.park(Arc::new(run)).await;
        let info = TaskInfo {
            task_id: "task-1".to_string(),
            context_id: "ctx".to_string(),
        };
        let inner = FakeExecutor::new(vec![working_event(&info)]); // never takes the ticket
        let wrapper = ExecutorWrapper::new(Arc::new(inner), approvals.clone());
        let mut exec_ctx = ExecutorContext {
            task_id: info.task_id.clone(),
            context_id: info.context_id.clone(),
            ..Default::default()
        };
        exec_ctx.stored_task = Some(input_required_task("task-1", "ctx"));
        exec_ctx.message = Some(Box::new(reply_message(&info, "call-1")));
        let mut emit = |_item: Result<StreamResponse, A2aError>| -> bool { true };
        wrapper
            .execute(
                Execution {
                    exec_ctx: &exec_ctx,
                    cancel: CancellationToken::new(),
                    resume: None,
                },
                &mut emit,
            )
            .await;
        assert!(
            cancel.is_cancelled(),
            "the unused ticket's run is cancelled and drained"
        );
        assert!(approvals.pending("task-1").is_none());
    }

    // Edge: a CancelTask racing the execution's final event — the CANCELED
    // write wins, the final event is suppressed, but the AfterFinalEvent
    // hook still fires (Go executorWrapper.Execute's gating branch).
    #[tokio::test]
    async fn final_event_suppressed_while_canceling() {
        let approvals = ApprovalRegistry::new(CancellationToken::new(), true);
        let hooks: Arc<Mutex<Vec<ApprovalHookPoint>>> = Arc::new(Mutex::new(Vec::new()));
        let recorder = {
            let hooks = hooks.clone();
            Arc::new(move |point: ApprovalHookPoint, _task_id: &str| {
                hooks.lock().unwrap().push(point);
            }) as ApprovalHook
        };
        approvals.set_hook(recorder);
        let info = TaskInfo {
            task_id: "task-1".to_string(),
            context_id: "ctx".to_string(),
        };
        let completed = TaskStatusUpdateEvent::new_event(&info, TaskState::Completed, None);
        let inner = FakeExecutor::new(vec![Ok(StreamResponse::StatusUpdate(Box::new(completed)))]);
        let wrapper = ExecutorWrapper::new(Arc::new(inner), approvals.clone());
        approvals.mark_canceling("task-1");
        let exec_ctx = ExecutorContext {
            task_id: info.task_id.clone(),
            context_id: info.context_id.clone(),
            ..Default::default()
        };
        let mut collected = Vec::new();
        let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
            collected.push(item);
            true
        };
        wrapper
            .execute(
                Execution {
                    exec_ctx: &exec_ctx,
                    cancel: CancellationToken::new(),
                    resume: None,
                },
                &mut emit,
            )
            .await;
        assert!(
            collected.is_empty(),
            "the final event is suppressed while canceling"
        );
        assert_eq!(
            *hooks.lock().unwrap(),
            vec![ApprovalHookPoint::AfterFinalEvent]
        );
    }

    // Edge: Go `isFinalStatus` — terminal states and INPUT_REQUIRED end the
    // execution; everything else does not. (Deliberately differs from
    // pushsender's terminal-only `is_final`, which also accepts Task
    // variants.)
    #[test]
    fn is_final_status_matches_go() {
        let info = TaskInfo {
            task_id: "t".to_string(),
            context_id: "c".to_string(),
        };
        for state in [
            TaskState::Unspecified,
            TaskState::Submitted,
            TaskState::Working,
            TaskState::AuthRequired,
        ] {
            let event = StreamResponse::StatusUpdate(Box::new(TaskStatusUpdateEvent::new_event(
                &info, state, None,
            )));
            assert!(!is_final_status(&event), "{state} is not final");
        }
        for state in [
            TaskState::InputRequired,
            TaskState::Completed,
            TaskState::Canceled,
            TaskState::Failed,
            TaskState::Rejected,
        ] {
            let event = StreamResponse::StatusUpdate(Box::new(TaskStatusUpdateEvent::new_event(
                &info, state, None,
            )));
            assert!(is_final_status(&event), "{state} is final");
        }
        // Non-status events never end an execution.
        let msg = StreamResponse::Message(Box::new(Message::for_task(
            MessageRole::Agent,
            &info,
            vec![],
        )));
        assert!(!is_final_status(&msg));
    }

    // Edge: Cleanup settles the approval bookkeeping (all no-ops with
    // nothing parked) and always delegates to the inner executor.
    #[tokio::test]
    async fn cleanup_delegates_to_inner() {
        let inner = FakeExecutor::new(vec![]);
        let cleaned = inner.cleaned.clone();
        let wrapper = ExecutorWrapper::new(
            Arc::new(inner),
            ApprovalRegistry::new(CancellationToken::new(), true),
        );
        let mut exec_ctx = exec_ctx();
        exec_ctx.message = Some(Box::new(Message::for_task(
            MessageRole::User,
            &exec_ctx.task_info(),
            vec![],
        )));
        let result = SendMessageResult::Task(Box::new(Task {
            id: exec_ctx.task_id.clone(),
            context_id: exec_ctx.context_id.clone(),
            status: TaskStatus {
                message: None,
                state: TaskState::Completed,
                timestamp: None,
            },
            ..Default::default()
        }));
        wrapper.cleanup(&exec_ctx, Some(result), None).await;
        assert_eq!(cleaned.load(Ordering::SeqCst), 1);
    }
}
