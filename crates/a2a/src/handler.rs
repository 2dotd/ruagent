//! Port of the a2a-go v2.6.0 server stack `pkg/a2a` wires in `newServer`:
//! `a2asrv.NewJSONRPCHandler(a2asrv.NewHandler(executor, ...))`.
//!
//! Go file → Rust mapping:
//! - `a2asrv/jsonrpc.go` (method dispatch) → [`handle_invoke`] + [`A2aHandler::dispatch`]
//! - `a2asrv/intercepted_handler.go` (`doCall`, `interceptAfter`) → [`A2aHandler::dispatch`]
//! - `a2asrv/handler.go` (`defaultRequestHandler`) → [`A2aHandler`] methods
//! - `a2asrv/agentexec.go` (`factory`, `executor`, `canceler`, `cleaner`,
//!   `processor`) → [`A2aHandler::create_executor`], [`A2aHandler::create_canceler`],
//!   [`Processor`]
//! - `internal/taskexec/local_manager.go` (`localManager`) → [`Manager`] +
//!   [`A2aHandler::handle_execution`] / `handle_cancel*`
//! - `internal/taskexec/execution_handler.go` (`processEvents`,
//!   `runProducerConsumer`) → [`run_producer_consumer`]
//! - `internal/taskexec/subscription.go` (`localSubscription.Events`) →
//!   [`A2aHandler::send_message`]'s event loop
//! - `internal/taskexec/promise.go` → [`Promise`]
//! - `internal/eventpipe/local.go` → [`Pipe`]
//! - `internal/taskupdate/{manager,final}.go` → [`UpdateManager`], [`is_final`]
//! - `a2aevent/event.go` (`ApplyArtifactUpdate`, `ApplyStatusUpdate`) →
//!   [`apply_artifact_update`], [`apply_status_update`]
//!
//! # Deviations from Go
//!
//! - Only the subset `pkg/a2a` exercises: blocking `SendMessage`, `GetTask`,
//!   `ListTasks`, `CancelTask` and the push-config methods. Streaming
//!   (`SendStreamingMessage`, `SubscribeToTask`), the distributed manager,
//!   the concurrency limiter, the inactivity watcher, panic handlers and the
//!   extended agent card are not ported (`newServer` configures none of
//!   them); those methods answer MethodNotFound.
//! - One subscriber per execution: Go's event-queue manager fans out to
//!   every reader; without resubscribe only the request that started the
//!   execution reads, so the queue is a single channel and per-event task
//!   versions are not tracked.
//! - Pushes cannot fail synchronously: [`PushSenderBackend::send_push`]
//!   enqueues (the Rust sender logs delivery failures), so Go's
//!   push-error → failed-task branch has no trigger.
//! - `TaskStoreBackend` updates carry no `Event`/`PrevTask` (the store never
//!   reads them; tasks.rs deviation note).

// `A2aError` is the crate's protocol error and every handler path returns it
// (same scoped allow as `approval::validate_reply`).
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::a2astore;
use crate::a2astore::tasks::{
    ConcurrentModification, StoredTask, TaskStore, TaskVersion, UpdateRequest, TASK_VERSION_MISSING,
};
use crate::approval::{CallContext, CallInterceptor, InterceptorPayload, InterceptorResponse};
use crate::ctx::Ctxt;
use crate::error::{A2aError, ErrorKind};
use crate::executor_wrapper::{AgentExecutor, Execution, ExecutorContext};
use crate::jsonrpc::{
    self, a2a_error_to_rpc, classify_decode_error, ServerRequest, ServerResponse,
    METHOD_MESSAGE_SEND, METHOD_PUSH_CONFIG_DELETE, METHOD_PUSH_CONFIG_GET,
    METHOD_PUSH_CONFIG_LIST, METHOD_PUSH_CONFIG_SET, METHOD_TASKS_CANCEL, METHOD_TASKS_GET,
    METHOD_TASKS_LIST,
};
use crate::pushsender;
use crate::types::{
    new_context_id, new_task_id, AgentCapabilities, CancelTaskRequest, DeleteTaskPushConfigRequest,
    GetTaskPushConfigRequest, GetTaskRequest, ListTaskPushConfigRequest,
    ListTaskPushConfigResponse, ListTasksRequest, ListTasksResponse, PushConfig,
    SendMessageRequest, SendMessageResult, ServiceParams, StreamResponse, Task,
    TaskArtifactUpdateEvent, TaskId, TaskInfo, TaskState, TaskStatus, TaskStatusUpdateEvent,
};

/// Go `taskstore.Store` as the handler and the abandon handler consume it;
/// a trait so tests can wrap persistence
/// (`TestServer_ToolApproval_ShutdownDuringPauseHandoff`'s `releasedTaskStore`).
pub trait TaskStoreBackend: Send + Sync + 'static {
    fn create(&self, ctx: &Ctxt, task: &Task) -> Result<TaskVersion, anyhow::Error>;
    fn get(&self, ctx: &Ctxt, task_id: &str) -> Result<StoredTask, anyhow::Error>;
    fn update(&self, ctx: &Ctxt, req: &UpdateRequest) -> Result<TaskVersion, anyhow::Error>;
    fn list(&self, ctx: &Ctxt, req: &ListTasksRequest) -> Result<ListTasksResponse, anyhow::Error>;
}

impl TaskStoreBackend for TaskStore {
    fn create(&self, ctx: &Ctxt, task: &Task) -> Result<TaskVersion, anyhow::Error> {
        TaskStore::create(self, ctx, task)
    }

    fn get(&self, ctx: &Ctxt, task_id: &str) -> Result<StoredTask, anyhow::Error> {
        TaskStore::get(self, ctx, task_id)
    }

    fn update(&self, ctx: &Ctxt, req: &UpdateRequest) -> Result<TaskVersion, anyhow::Error> {
        TaskStore::update(self, ctx, req)
    }

    fn list(&self, ctx: &Ctxt, req: &ListTasksRequest) -> Result<ListTasksResponse, anyhow::Error> {
        TaskStore::list(self, ctx, req)
    }
}

/// Go `push.Sender`; a trait so tests can wrap delivery
/// (`TestServer_ToolApproval_ShutdownDuringPauseHandoff`'s `releasedPushSender`).
pub trait PushSenderBackend: Send + Sync + 'static {
    fn send_push(&self, config: &PushConfig, event: StreamResponse);
}

impl PushSenderBackend for pushsender::Sender {
    fn send_push(&self, config: &PushConfig, event: StreamResponse) {
        pushsender::Sender::send_push(self, config, event);
    }
}

/// Go `eventqueue.ErrQueueClosed`.
const ERR_QUEUE_CLOSED: &str = "queue is closed";

fn queue_closed() -> A2aError {
    A2aError::new(ErrorKind::InternalError, ERR_QUEUE_CLOSED)
}

/// Go `a2a.SendMessageResult` as an execution outcome (`(result, err)`).
type ExecResult = Result<SendMessageResult, A2aError>;

/// Go `taskexec.promise`: the result of an execution or cancelation,
/// observable by every request waiting on it.
struct Promise {
    done: CancellationToken,
    value: Mutex<Option<ExecResult>>,
}

impl Promise {
    fn new() -> Self {
        Self {
            done: CancellationToken::new(),
            value: Mutex::new(None),
        }
    }

    fn set(&self, res: ExecResult) {
        *self.value.lock().unwrap() = Some(res);
    }

    fn signal_done(&self) {
        self.done.cancel();
    }

    async fn wait(&self) -> ExecResult {
        self.done.cancelled().await;
        self.value.lock().unwrap().clone().unwrap_or_else(|| {
            Err(A2aError::new(
                ErrorKind::InternalError,
                "bug: execution ended without a result",
            ))
        })
    }
}

/// Go `eventpipe.Local`: the producer → consumer event pipe of one
/// execution. Writes fail once the pipe is closed; a write after the
/// consumer stopped reading is accepted and dropped (Go's buffer).
struct Pipe {
    tx: mpsc::UnboundedSender<StreamResponse>,
    closed: AtomicBool,
}

impl Pipe {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<StreamResponse>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                tx,
                closed: AtomicBool::new(false),
            }),
            rx,
        )
    }

    fn write(&self, event: StreamResponse) -> Result<(), A2aError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(queue_closed());
        }
        let _ = self.tx.send(event);
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Go `taskexec.localExecution`.
struct LocalExecution {
    tid: TaskId,
    req: SendMessageRequest,
    result: Promise,
    pipe: Arc<Pipe>,
    /// The pipe's read side, taken by the consumer.
    pipe_rx: Mutex<Option<mpsc::UnboundedReceiver<StreamResponse>>>,
    /// Go's event-queue writer (single subscriber, module doc); `None` once
    /// destroyed.
    queue: Mutex<Option<mpsc::UnboundedSender<StreamResponse>>>,
    /// Set once the processor knows the execution is about to finish: a
    /// fast follow-up waits for it instead of failing.
    exiting: AtomicBool,
}

/// Go `taskexec.cancelation`.
struct Cancelation {
    result: Promise,
}

/// Go `localManager`'s execution and cancelation registries.
#[derive(Default)]
struct Manager {
    executions: HashMap<TaskId, Arc<LocalExecution>>,
    cancelations: HashMap<TaskId, Arc<Cancelation>>,
}

/// Go `taskexec.ProcessorResult`.
#[derive(Default)]
struct ProcessorResult {
    execution_result: Option<SendMessageResult>,
    event_override: Option<StreamResponse>,
    failure_cause: Option<A2aError>,
}

/// Go `a2asrv.RequestHandler` behind `a2asrv.InterceptedHandler`: dispatches
/// the JSON-RPC methods on POST `/invoke`.
pub(crate) struct A2aHandler {
    executor: Arc<dyn AgentExecutor>,
    tasks: Arc<dyn TaskStoreBackend>,
    push_configs: Arc<a2astore::Store>,
    push_sender: Arc<dyn PushSenderBackend>,
    capabilities: AgentCapabilities,
    interceptors: Vec<Arc<dyn CallInterceptor>>,
    manager: Mutex<Manager>,
}

impl A2aHandler {
    /// Go `a2asrv.NewHandler(executor, WithTaskStore, WithPushNotifications,
    /// WithCapabilityChecks, WithCallInterceptors)`.
    pub(crate) fn new(
        executor: Arc<dyn AgentExecutor>,
        tasks: Arc<dyn TaskStoreBackend>,
        push_configs: Arc<a2astore::Store>,
        push_sender: Arc<dyn PushSenderBackend>,
        capabilities: AgentCapabilities,
        interceptors: Vec<Arc<dyn CallInterceptor>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            executor,
            tasks,
            push_configs,
            push_sender,
            capabilities,
            interceptors,
            manager: Mutex::new(Manager::default()),
        })
    }

    /// The task store resolves the owner from the call context; Go's
    /// unauthenticated `a2asrv.User` has an empty name.
    fn ctxt_from_call(call_ctx: &CallContext) -> Ctxt {
        let mut ctxt = Ctxt::new();
        ctxt.call_user = Some(call_ctx.user.clone().unwrap_or_default());
        ctxt
    }

    fn run_before(
        &self,
        call_ctx: &mut CallContext,
        payload: InterceptorPayload<'_>,
    ) -> Result<(), A2aError> {
        for interceptor in &self.interceptors {
            interceptor.before(call_ctx, payload)?;
        }
        Ok(())
    }

    /// Go `interceptAfter`: interceptors run in reverse order and may replace
    /// the payload or the error.
    fn run_after(
        &self,
        call_ctx: &mut CallContext,
        payload: Option<Task>,
        err: Option<A2aError>,
    ) -> InterceptorResponse {
        let mut resp = InterceptorResponse { payload, err };
        for interceptor in self.interceptors.iter().rev() {
            interceptor.after(call_ctx, &mut resp);
        }
        resp
    }

    /// Go `doCall` per method (`intercepted_handler.go`) + the JSON-RPC
    /// method switch (`jsonrpc.go`).
    async fn dispatch(
        self: &Arc<Self>,
        call_ctx: &mut CallContext,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, A2aError> {
        match method {
            METHOD_MESSAGE_SEND => {
                let req: SendMessageRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::SendMessage(&req))?;
                let res = self.send_message(call_ctx, req).await;
                let (payload, err) = match res {
                    Ok(result) => (Some(result), None),
                    Err(err) => (None, Some(err)),
                };
                let resp = self.run_after(call_ctx, None, err);
                match (payload, resp.err) {
                    (_, Some(err)) => Err(err),
                    (Some(result), None) => to_value(&result),
                    (None, None) => Err(A2aError::new(
                        ErrorKind::InternalError,
                        "missing SendMessage result",
                    )),
                }
            }
            METHOD_TASKS_GET => {
                let req: GetTaskRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self.get_task(call_ctx, &req);
                let resp = self.intercept_task_result(call_ctx, res);
                to_value(&resp?)
            }
            METHOD_TASKS_LIST => {
                let req: ListTasksRequest = parse_params_or_default(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self
                    .tasks
                    .list(&Self::ctxt_from_call(call_ctx), &req)
                    .map_err(|e| wrap_store_err("failed to list tasks", e));
                let resp = self.run_after(call_ctx, None, res.as_ref().err().cloned());
                if let Some(err) = resp.err {
                    return Err(err);
                }
                to_value(&res?)
            }
            METHOD_TASKS_CANCEL => {
                let req: CancelTaskRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::CancelTask(&req))?;
                let res = self.cancel_task(call_ctx, &req).await;
                let resp = self.intercept_task_result(call_ctx, res);
                to_value(&resp?)
            }
            METHOD_PUSH_CONFIG_SET => {
                let req: PushConfig = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self.create_push_config(call_ctx, &req);
                self.intercept_value(call_ctx, res)
            }
            METHOD_PUSH_CONFIG_GET => {
                let req: GetTaskPushConfigRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self.get_push_config(call_ctx, &req);
                self.intercept_value(call_ctx, res)
            }
            METHOD_PUSH_CONFIG_LIST => {
                let req: ListTaskPushConfigRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self.list_push_configs(call_ctx, &req);
                self.intercept_value(call_ctx, res)
            }
            METHOD_PUSH_CONFIG_DELETE => {
                let req: DeleteTaskPushConfigRequest = parse_params(params)?;
                self.run_before(call_ctx, InterceptorPayload::Other)?;
                let res = self
                    .delete_push_config(call_ctx, &req)
                    .map(|()| Value::Null);
                self.intercept_value(call_ctx, res)
            }
            _ => Err(A2aError::kind_only(ErrorKind::MethodNotFound)),
        }
    }

    fn intercept_task_result(
        &self,
        call_ctx: &mut CallContext,
        res: Result<Task, A2aError>,
    ) -> Result<Task, A2aError> {
        let (payload, err) = match res {
            Ok(task) => (Some(task), None),
            Err(err) => (None, Some(err)),
        };
        let resp = self.run_after(call_ctx, payload, err);
        match (resp.payload, resp.err) {
            // Go: a nil payload returns the error alone.
            (None, err) => Err(err.unwrap_or_else(|| {
                A2aError::new(ErrorKind::InternalError, "missing task payload")
            })),
            (Some(_), Some(err)) => Err(err),
            (Some(task), None) => Ok(task),
        }
    }

    fn intercept_value(
        &self,
        call_ctx: &mut CallContext,
        res: Result<Value, A2aError>,
    ) -> Result<Value, A2aError> {
        let resp = self.run_after(call_ctx, None, res.as_ref().err().cloned());
        match resp.err {
            Some(err) => Err(err),
            None => res,
        }
    }

    /// Go `defaultRequestHandler.GetTask`.
    fn get_task(&self, call_ctx: &CallContext, req: &GetTaskRequest) -> Result<Task, A2aError> {
        if req.id.is_empty() {
            return Err(A2aError::new(ErrorKind::InvalidParams, "missing TaskID"));
        }
        let stored = self
            .tasks
            .get(&Self::ctxt_from_call(call_ctx), &req.id)
            .map_err(|e| wrap_store_err("failed to get task", e))?;
        let mut task = stored.task;
        if let Some(limit) = req.history_length {
            if limit <= 0 {
                task.history.clear();
            } else if (limit as usize) < task.history.len() {
                let start = task.history.len() - limit as usize;
                task.history.drain(..start);
            }
        }
        Ok(task)
    }

    /// Go `checkPushNotificationSupport`.
    fn check_push_support(&self) -> Result<(), A2aError> {
        if !self.capabilities.push_notifications {
            return Err(A2aError::kind_only(ErrorKind::PushNotificationNotSupported));
        }
        Ok(())
    }

    /// Go `defaultRequestHandler.CreateTaskPushConfig`.
    fn create_push_config(
        &self,
        call_ctx: &CallContext,
        req: &PushConfig,
    ) -> Result<Value, A2aError> {
        self.check_push_support()?;
        // Authorize: only the task owner can create push configs for it.
        self.tasks
            .get(&Self::ctxt_from_call(call_ctx), &req.task_id)
            .map_err(|e| wrap_store_err("failed to create push config", e))?;
        let saved = self
            .push_configs
            .save(&req.task_id, Some(req))
            .map_err(|e| wrap_store_err("failed to create push config", e))?;
        to_value(&saved)
    }

    /// Go `defaultRequestHandler.GetTaskPushConfig`.
    fn get_push_config(
        &self,
        call_ctx: &CallContext,
        req: &GetTaskPushConfigRequest,
    ) -> Result<Value, A2aError> {
        self.check_push_support()?;
        self.tasks
            .get(&Self::ctxt_from_call(call_ctx), &req.task_id)
            .map_err(|e| wrap_store_err("failed to get push config", e))?;
        let cfg = self
            .push_configs
            .get(&req.task_id, &req.id)
            .map_err(|e| wrap_store_err("failed to get push config", e))?;
        to_value(&cfg)
    }

    /// Go `defaultRequestHandler.ListTaskPushConfigs`.
    fn list_push_configs(
        &self,
        call_ctx: &CallContext,
        req: &ListTaskPushConfigRequest,
    ) -> Result<Value, A2aError> {
        self.check_push_support()?;
        self.tasks
            .get(&Self::ctxt_from_call(call_ctx), &req.task_id)
            .map_err(|e| wrap_store_err("failed to list push configs", e))?;
        let configs = self
            .push_configs
            .list(&req.task_id)
            .map_err(|e| wrap_store_err("failed to list push configs", e))?;
        to_value(&ListTaskPushConfigResponse {
            configs,
            next_page_token: String::new(),
        })
    }

    /// Go `defaultRequestHandler.DeleteTaskPushConfig`.
    fn delete_push_config(
        &self,
        call_ctx: &CallContext,
        req: &DeleteTaskPushConfigRequest,
    ) -> Result<(), A2aError> {
        self.check_push_support()?;
        self.tasks
            .get(&Self::ctxt_from_call(call_ctx), &req.task_id)
            .map_err(|e| wrap_store_err("failed to delete push config", e))?;
        self.push_configs
            .delete(&req.task_id, &req.id)
            .map_err(|e| wrap_store_err("failed to delete push config", e))
    }

    /// Go `defaultRequestHandler.SendMessage` (`handleSendMessage` +
    /// `localSubscription.Events`), non-streaming.
    async fn send_message(
        self: &Arc<Self>,
        call_ctx: &CallContext,
        req: SendMessageRequest,
    ) -> Result<SendMessageResult, A2aError> {
        let Some(msg) = req.message.as_ref() else {
            return Err(A2aError::new(
                ErrorKind::InvalidParams,
                "message is required",
            ));
        };
        if msg.id.is_empty() {
            return Err(A2aError::new(
                ErrorKind::InvalidParams,
                "message ID is required",
            ));
        }
        if msg.parts.is_empty() {
            return Err(A2aError::new(
                ErrorKind::InvalidParams,
                "message parts is required",
            ));
        }
        let (execution, mut events) = self.execute(call_ctx, req).await?;

        let last_event = loop {
            match events.recv().await {
                Some(event) if is_final(&event) => break event,
                Some(_) => {}
                None => {
                    // The queue closed without a final event: fall back to
                    // the execution result.
                    break match execution.result.wait().await? {
                        SendMessageResult::Task(task) => StreamResponse::Task(task),
                        SendMessageResult::Message(msg) => StreamResponse::Message(msg),
                    };
                }
            }
        };
        match last_event {
            StreamResponse::Task(task) => Ok(SendMessageResult::Task(task)),
            StreamResponse::Message(msg) => Ok(SendMessageResult::Message(msg)),
            event => {
                let stored = self
                    .tasks
                    .get(&Self::ctxt_from_call(call_ctx), &event.task_info().task_id)
                    .map_err(|e| {
                        wrap_store_err("failed to load result after execution finished", e)
                    })?;
                Ok(SendMessageResult::Task(Box::new(stored.task)))
            }
        }
    }

    /// Go `localManager.Execute`: registers the execution and starts it
    /// detached from the request.
    async fn execute(
        self: &Arc<Self>,
        call_ctx: &CallContext,
        req: SendMessageRequest,
    ) -> Result<(Arc<LocalExecution>, mpsc::UnboundedReceiver<StreamResponse>), A2aError> {
        let msg_task_id = req
            .message
            .as_ref()
            .map(|m| m.task_id.clone())
            .unwrap_or_default();
        let tid = if msg_task_id.is_empty() {
            new_task_id()
        } else {
            // A fast client may send a follow-up before the execution that
            // answered it is unregistered.
            self.wait_for_exiting(&msg_task_id).await?;
            msg_task_id
        };

        let (execution, events) = self.create_execution(&tid, req).map_err(|e| {
            A2aError::new(
                e.kind,
                format!("create execution failure: {}", e.display_message()),
            )
        })?;

        let handler = Arc::clone(self);
        let exec = Arc::clone(&execution);
        let call_ctx = call_ctx.clone();
        tokio::spawn(async move { handler.handle_execution(&call_ctx, exec).await });
        Ok((execution, events))
    }

    /// Go `localManager.waitForExiting`.
    async fn wait_for_exiting(&self, tid: &str) -> Result<(), A2aError> {
        let exec = self.manager.lock().unwrap().executions.get(tid).cloned();
        let Some(exec) = exec else { return Ok(()) };
        if !exec.exiting.load(Ordering::Acquire) {
            return Err(execution_in_progress());
        }
        let _ = exec.result.wait().await;
        Ok(())
    }

    /// Go `localManager.createExecution` + the event-queue writer/reader.
    #[allow(clippy::type_complexity)]
    fn create_execution(
        &self,
        tid: &str,
        req: SendMessageRequest,
    ) -> Result<(Arc<LocalExecution>, mpsc::UnboundedReceiver<StreamResponse>), A2aError> {
        let mut manager = self.manager.lock().unwrap();
        if manager.executions.contains_key(tid) {
            return Err(execution_in_progress());
        }
        if manager.cancelations.contains_key(tid) {
            return Err(A2aError::new(
                ErrorKind::InternalError,
                "task cancelation is in progress",
            ));
        }
        let (pipe, pipe_rx) = Pipe::new();
        let (queue_tx, queue_rx) = mpsc::unbounded_channel();
        let execution = Arc::new(LocalExecution {
            tid: tid.to_string(),
            req,
            result: Promise::new(),
            pipe,
            pipe_rx: Mutex::new(Some(pipe_rx)),
            queue: Mutex::new(Some(queue_tx)),
            exiting: AtomicBool::new(false),
        });
        manager
            .executions
            .insert(tid.to_string(), Arc::clone(&execution));
        Ok((execution, queue_rx))
    }

    /// Go `localManager.cleanupExecution`.
    fn cleanup_execution(&self, execution: &LocalExecution) {
        execution.queue.lock().unwrap().take();
        execution.pipe.close();
        let mut manager = self.manager.lock().unwrap();
        manager.executions.remove(&execution.tid);
        execution.result.signal_done();
    }

    /// Go `localManager.handleExecution`.
    async fn handle_execution(
        self: Arc<Self>,
        call_ctx: &CallContext,
        execution: Arc<LocalExecution>,
    ) {
        let (exec_ctx, update_manager) = match self.create_executor(call_ctx, &execution) {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(error = %err, "executor setup failed");
                execution.result.set(Err(A2aError::new(
                    err.kind,
                    format!("executor setup failed: {}", err.display_message()),
                )));
                self.cleanup_execution(&execution);
                return;
            }
        };
        let exec_ctx = Arc::new(exec_ctx);
        let mut processor = Processor {
            update_manager,
            handler: Arc::clone(&self),
            task_id: exec_ctx.task_id.clone(),
        };
        let events = execution
            .pipe_rx
            .lock()
            .unwrap()
            .take()
            .expect("execution pipe read once");

        let executor = Arc::clone(&self.executor);
        let pipe = Arc::clone(&execution.pipe);
        let producer_ctx = Arc::clone(&exec_ctx);
        let producer = move |cancel: CancellationToken| async move {
            run_executor(executor, &producer_ctx, cancel, &pipe).await
        };
        let queue = execution.queue.lock().unwrap().clone();
        let mut sink = Sink {
            processor: &mut processor,
            exiting: Some(&execution.exiting),
            process_errors: true,
        };
        let result = run_producer_consumer(producer, events, &mut sink, queue.as_ref()).await;

        let (cleanup_result, cleanup_err) = split_result(&result);
        self.executor
            .cleanup(&exec_ctx, cleanup_result, cleanup_err)
            .await;
        execution.result.set(result);
        self.cleanup_execution(&execution);
    }

    /// Go `factory.CreateExecutor` + `loadExecutionContext`.
    fn create_executor(
        &self,
        call_ctx: &CallContext,
        execution: &LocalExecution,
    ) -> Result<(ExecutorContext, UpdateManager), A2aError> {
        let ctxt = Self::ctxt_from_call(call_ctx);
        let params = &execution.req;
        let message = params
            .message
            .clone()
            .ok_or_else(|| A2aError::new(ErrorKind::InvalidParams, "message is required"))?;
        let tid = execution.tid.clone();

        let (mut exec_ctx, stored) = if message.task_id.is_empty() {
            // Go `createNewExecutionContext` (task retry is not enabled).
            let context_id = if message.context_id.is_empty() {
                new_context_id()
            } else {
                message.context_id.clone()
            };
            let ctx = ExecutorContext {
                message: Some(Box::new(message)),
                task_id: tid,
                stored_task: None,
                context_id,
                metadata: params.metadata.clone(),
                user: None,
                tenant: String::new(),
            };
            (ctx, None)
        } else {
            let stored = self
                .tasks
                .get(&ctxt, &tid)
                .map_err(|e| wrap_store_err("failed to load exec ctx: task loading failed", e))?;
            let mut task = stored.task;
            let mut version = stored.version;
            if !message.context_id.is_empty() && message.context_id != task.context_id {
                return Err(A2aError::new(
                    ErrorKind::InvalidParams,
                    "failed to load exec ctx: message contextID different from task contextID",
                ));
            }
            if task.status.state.terminal() {
                return Err(A2aError::new(
                    ErrorKind::UnsupportedOperation,
                    format!(
                        "failed to load exec ctx: task in a terminal state {:?}",
                        task.status.state.as_str()
                    ),
                ));
            }
            // The message is already in the history when the execution is
            // retried.
            if !task.history.iter().any(|m| m.id == message.id) {
                task.history.push(message.clone());
                version = self
                    .tasks
                    .update(
                        &ctxt,
                        &UpdateRequest {
                            task: task.clone(),
                            prev_version: version,
                        },
                    )
                    .map_err(|e| {
                        wrap_store_err(
                            "failed to load exec ctx: task message history update failed",
                            e,
                        )
                    })?;
            }
            let ctx = ExecutorContext {
                message: Some(Box::new(message)),
                task_id: task.id.clone(),
                stored_task: Some(task.clone()),
                context_id: task.context_id.clone(),
                metadata: params.metadata.clone(),
                user: None,
                tenant: params.tenant.clone(),
            };
            (
                ctx,
                Some(StoredTask {
                    task,
                    version,
                    user: String::new(),
                }),
            )
        };
        exec_ctx.user = ctxt.call_user.clone();
        exec_ctx.tenant = params.tenant.clone();

        if let Some(cfg) = params.config.as_ref().and_then(|c| c.push_config.as_ref()) {
            self.push_configs
                .save(&exec_ctx.task_id, Some(cfg))
                .map_err(|e| {
                    wrap_store_err(
                        &format!("failed to save push config for task {}", exec_ctx.task_id),
                        e,
                    )
                })?;
        }

        let update_manager = UpdateManager {
            info: exec_ctx.task_info(),
            last_stored: stored,
            store: Arc::clone(&self.tasks),
            ctxt,
        };
        Ok((exec_ctx, update_manager))
    }

    /// Go `defaultRequestHandler.CancelTask` + `localManager.Cancel` +
    /// `convertToCancelationResult`.
    async fn cancel_task(
        self: &Arc<Self>,
        call_ctx: &CallContext,
        req: &CancelTaskRequest,
    ) -> Result<Task, A2aError> {
        if req.id.is_empty() {
            return Err(A2aError::kind_only(ErrorKind::InvalidParams));
        }
        let tid = req.id.clone();
        let (cancel, execution, in_progress) = {
            let mut manager = self.manager.lock().unwrap();
            let execution = manager.executions.get(&tid).cloned();
            match manager.cancelations.get(&tid) {
                Some(c) => (Arc::clone(c), execution, true),
                None => {
                    let c = Arc::new(Cancelation {
                        result: Promise::new(),
                    });
                    manager.cancelations.insert(tid.clone(), Arc::clone(&c));
                    (c, execution, false)
                }
            }
        };

        if in_progress {
            tracing::debug!(task_id = %tid, "waiting for existing cancelation result");
        } else {
            let handler = Arc::clone(self);
            let call_ctx = call_ctx.clone();
            let req = req.clone();
            let cancel = Arc::clone(&cancel);
            tokio::spawn(async move {
                match execution {
                    Some(run) => {
                        handler
                            .handle_cancel_with_concurrent_run(&call_ctx, &req, &cancel, run)
                            .await
                    }
                    None => handler.handle_cancel(&call_ctx, &req, &cancel).await,
                }
                let mut manager = handler.manager.lock().unwrap();
                manager.cancelations.remove(&req.id);
                cancel.result.signal_done();
            });
        }

        let fail = |e: A2aError| {
            A2aError::new(e.kind, format!("failed to cancel: {}", e.display_message()))
        };
        match cancel.result.wait().await {
            Err(err) => Err(fail(A2aError::new(
                err.kind,
                format!("cancelation failed: {}", err.display_message()),
            ))),
            Ok(SendMessageResult::Message(_)) => Err(fail(A2aError::new(
                ErrorKind::TaskNotCancelable,
                "bug: execution result was a message",
            ))),
            Ok(SendMessageResult::Task(task)) if task.status.state != TaskState::Canceled => {
                Err(fail(A2aError::new(
                    ErrorKind::TaskNotCancelable,
                    format!(
                        "task was in non-cancelable state: {:?}",
                        task.status.state.as_str()
                    ),
                )))
            }
            Ok(SendMessageResult::Task(task)) => Ok(*task),
        }
    }

    /// Go `factory.CreateCanceler`.
    fn create_canceler(
        &self,
        call_ctx: &CallContext,
        req: &CancelTaskRequest,
    ) -> Result<(ExecutorContext, StoredTask, UpdateManager), A2aError> {
        let ctxt = Self::ctxt_from_call(call_ctx);
        let stored = self
            .tasks
            .get(&ctxt, &req.id)
            .map_err(|e| wrap_store_err("failed to load a task", e))?;
        let task = &stored.task;
        if task.status.state.terminal() && task.status.state != TaskState::Canceled {
            return Err(A2aError::new(
                ErrorKind::TaskNotCancelable,
                format!(
                    "task in non-cancelable state {}",
                    task.status.state.as_str()
                ),
            ));
        }
        let exec_ctx = ExecutorContext {
            message: None,
            task_id: task.id.clone(),
            stored_task: Some(task.clone()),
            context_id: task.context_id.clone(),
            metadata: req.metadata.clone(),
            user: ctxt.call_user.clone(),
            tenant: req.tenant.clone(),
        };
        let update_manager = UpdateManager {
            info: exec_ctx.task_info(),
            last_stored: Some(stored.clone()),
            store: Arc::clone(&self.tasks),
            ctxt,
        };
        Ok((exec_ctx, stored, update_manager))
    }

    /// Go `localManager.handleCancel`: no execution is running, so the
    /// cancel events are processed by a processor of their own.
    async fn handle_cancel(
        self: &Arc<Self>,
        call_ctx: &CallContext,
        req: &CancelTaskRequest,
        cancel: &Cancelation,
    ) {
        let (exec_ctx, stored, update_manager) = match self.create_canceler(call_ctx, req) {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(error = %err, "canceler setup failed");
                cancel.result.set(Err(A2aError::new(
                    err.kind,
                    format!("canceler setup failed: {}", err.display_message()),
                )));
                return;
            }
        };
        let exec_ctx = Arc::new(exec_ctx);
        let (pipe, events) = Pipe::new();
        let mut processor = Processor {
            update_manager,
            handler: Arc::clone(self),
            task_id: exec_ctx.task_id.clone(),
        };
        let executor = Arc::clone(&self.executor);
        let producer_ctx = Arc::clone(&exec_ctx);
        let producer_pipe = Arc::clone(&pipe);
        let task = stored.task;
        let producer = move |_cancel: CancellationToken| async move {
            run_canceler(executor, &producer_ctx, &task, &producer_pipe).await
        };
        let mut sink = Sink {
            processor: &mut processor,
            exiting: None,
            process_errors: false,
        };
        let result = run_producer_consumer(producer, events, &mut sink, None).await;
        pipe.close();

        let (cleanup_result, cleanup_err) = split_result(&result);
        self.executor
            .cleanup(&exec_ctx, cleanup_result, cleanup_err)
            .await;
        cancel.result.set(result);
    }

    /// Go `localManager.handleCancelWithConcurrentRun`: the cancel events go
    /// to the running execution's pipe, and the cancelation resolves to that
    /// execution's result.
    async fn handle_cancel_with_concurrent_run(
        self: &Arc<Self>,
        call_ctx: &CallContext,
        req: &CancelTaskRequest,
        cancel: &Cancelation,
        run: Arc<LocalExecution>,
    ) {
        let (exec_ctx, stored, _) = match self.create_canceler(call_ctx, req) {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(error = %err, "task cancelation setup failed");
                cancel.result.set(Err(A2aError::new(
                    err.kind,
                    format!("setup failed: {}", err.display_message()),
                )));
                return;
            }
        };
        if let Err(err) = run_canceler(
            Arc::clone(&self.executor),
            &exec_ctx,
            &stored.task,
            &run.pipe,
        )
        .await
        {
            self.executor
                .cleanup(&exec_ctx, None, Some(err.clone()))
                .await;
            cancel.result.set(Err(err));
            return;
        }
        tracing::debug!(task_id = %req.id, "waiting for concurrent cancelation result");
        let result = run.result.wait().await;
        let (cleanup_result, cleanup_err) = split_result(&result);
        self.executor
            .cleanup(&exec_ctx, cleanup_result, cleanup_err)
            .await;
        cancel.result.set(result);
    }

    /// Go `processor.sendPushNotifications`.
    fn send_pushes(&self, task_id: &str, event: &StreamResponse) -> Result<(), A2aError> {
        let configs = self
            .push_configs
            .list(task_id)
            .map_err(|e| wrap_store_err("failed to list push configs", e))?;
        for cfg in configs {
            self.push_sender.send_push(&cfg, event.clone());
        }
        Ok(())
    }
}

fn execution_in_progress() -> A2aError {
    A2aError::new(
        ErrorKind::InternalError,
        "task execution is already in progress",
    )
}

fn split_result(result: &ExecResult) -> (Option<SendMessageResult>, Option<A2aError>) {
    match result {
        Ok(res) => (Some(res.clone()), None),
        Err(err) => (None, Some(err.clone())),
    }
}

/// Go `executor.Execute`: forwards the agent's events to the pipe; an `Err`
/// item or a failed write ends the producer with that error.
async fn run_executor(
    executor: Arc<dyn AgentExecutor>,
    exec_ctx: &ExecutorContext,
    cancel: CancellationToken,
    pipe: &Pipe,
) -> Result<(), A2aError> {
    let mut failure = None;
    let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
        if failure.is_some() {
            return false;
        }
        match item.and_then(|event| pipe.write(event)) {
            Ok(()) => true,
            Err(err) => {
                failure = Some(err);
                false
            }
        }
    };
    let run = Execution {
        exec_ctx,
        cancel,
        resume: None,
    };
    executor.execute(run, &mut emit).await;
    failure.map_or(Ok(()), Err)
}

/// Go `canceler.Cancel`: an already canceled task is re-emitted as is.
async fn run_canceler(
    executor: Arc<dyn AgentExecutor>,
    exec_ctx: &ExecutorContext,
    task: &Task,
    pipe: &Pipe,
) -> Result<(), A2aError> {
    if task.status.state == TaskState::Canceled {
        return pipe.write(StreamResponse::Task(Box::new(task.clone())));
    }
    let mut failure = None;
    let mut emit = |item: Result<StreamResponse, A2aError>| -> bool {
        if failure.is_some() {
            return false;
        }
        match item.and_then(|event| pipe.write(event)) {
            Ok(()) => true,
            Err(err) => {
                failure = Some(err);
                false
            }
        }
    };
    executor.cancel(exec_ctx, &mut emit).await;
    failure.map_or(Ok(()), Err)
}

/// Go `runProducerConsumer` + `executionHandler.processEvents`. The producer
/// runs in its own task (it may block in test hooks while the consumer
/// keeps going); its token is cancelled once the consumer returns or the
/// producer fails (Go's errgroup context). Both are joined before the
/// result is returned.
async fn run_producer_consumer<P, F>(
    producer: P,
    mut events: mpsc::UnboundedReceiver<StreamResponse>,
    sink: &mut Sink<'_>,
    queue: Option<&mpsc::UnboundedSender<StreamResponse>>,
) -> ExecResult
where
    P: FnOnce(CancellationToken) -> F,
    F: Future<Output = Result<(), A2aError>> + Send + 'static,
{
    let group = CancellationToken::new();
    let producer_group = group.clone();
    let fut = producer(group.clone());
    let producer_task = tokio::spawn(async move {
        let res = fut.await;
        if res.is_err() {
            producer_group.cancel();
        }
        res
    });

    // Go `processEvents`: events already in the pipe are handled before a
    // cancelled group is noticed.
    let consumer: Result<SendMessageResult, A2aError> = async {
        loop {
            let event = tokio::select! {
                biased;
                ev = events.recv() => ev,
                _ = group.cancelled() => None,
            };
            let Some(event) = event else {
                let cause = A2aError::new(ErrorKind::InternalError, "context canceled");
                return sink.handle_error(cause);
            };
            let result = sink.handle_event(&event).map_err(|e| {
                A2aError::new(e.kind, format!("processor error: {}", e.display_message()))
            })?;
            if let Some(queue) = queue {
                let _ = queue.send(result.event_override.clone().unwrap_or(event));
            }
            if let Some(res) = result.execution_result {
                // The failure cause reaches the cleaner only through the
                // overridden result (Go returns processorResult, nil).
                let _ = result.failure_cause;
                return Ok(res);
            }
        }
    }
    .await;
    group.cancel();
    let producer_res = producer_task.await.unwrap_or_else(|e| {
        Err(A2aError::new(
            ErrorKind::InternalError,
            format!("event producer panic: {e}"),
        ))
    });

    match consumer {
        Ok(res) => Ok(res),
        Err(err) => match producer_res {
            // Go: the first group error wins; a producer failure is what
            // cancelled the consumer.
            Err(producer_err) => Err(producer_err),
            Ok(()) => Err(err),
        },
    }
}

/// Go `executionHandler`'s `handleEventFn` / `handleErrorFn` pair: the
/// execution flags `exiting` once it knows it ends and turns a cancelled
/// read into a failed task; a cancelation only reports the error.
struct Sink<'a> {
    processor: &'a mut Processor,
    exiting: Option<&'a AtomicBool>,
    process_errors: bool,
}

impl Sink<'_> {
    fn handle_event(&mut self, event: &StreamResponse) -> Result<ProcessorResult, A2aError> {
        let res = self.processor.process(event);
        if let Some(exiting) = self.exiting {
            let ends = match &res {
                Err(_) => true,
                Ok(r) => r.execution_result.is_some(),
            };
            exiting.store(ends, Ordering::Release);
        }
        res
    }

    fn handle_error(&mut self, cause: A2aError) -> ExecResult {
        if self.process_errors {
            self.processor.process_error(cause)
        } else {
            Err(cause)
        }
    }
}

/// Go `a2asrv.processor`.
struct Processor {
    update_manager: UpdateManager,
    handler: Arc<A2aHandler>,
    task_id: TaskId,
}

impl Processor {
    /// Go `processor.Process`.
    fn process(&mut self, event: &StreamResponse) -> Result<ProcessorResult, A2aError> {
        let versioned = match self.update_manager.process(event) {
            Ok(v) => v,
            Err(err) if err.downcast_ref::<ConcurrentModification>().is_some() => {
                tracing::debug!("occ conflict detected, reloading task");
                let stored = self
                    .update_manager
                    .store
                    .get(&self.update_manager.ctxt, &self.task_id)
                    .map_err(|e| {
                        A2aError::new(
                            ErrorKind::InternalError,
                            format!("failed to load a task: {e}: {err}"),
                        )
                    })?;
                if !stored.task.status.state.terminal() {
                    return Err(A2aError::new(
                        ErrorKind::InternalError,
                        format!("parallel active execution: {err}"),
                    ));
                }
                return Ok(ProcessorResult {
                    execution_result: Some(SendMessageResult::Task(Box::new(stored.task.clone()))),
                    event_override: Some(StreamResponse::Task(Box::new(stored.task))),
                    failure_cause: Some(to_a2a(err)),
                });
            }
            Err(err) => return self.set_task_failed(event, to_a2a(err)),
        };

        if let StreamResponse::Message(msg) = event {
            self.handler.send_pushes(&self.task_id, event)?;
            return Ok(ProcessorResult {
                execution_result: Some(SendMessageResult::Message(msg.clone())),
                ..Default::default()
            });
        }
        if let Err(err) = self.handler.send_pushes(&self.task_id, event) {
            return self.set_task_failed(event, err);
        }
        let mut result = ProcessorResult::default();
        if is_final(event) {
            if let Some(stored) = versioned {
                result.execution_result = Some(SendMessageResult::Task(Box::new(stored.task)));
            }
        }
        Ok(result)
    }

    /// Go `processor.ProcessError`.
    fn process_error(&mut self, cause: A2aError) -> ExecResult {
        let stored = self
            .update_manager
            .set_task_failed(&cause)
            .map_err(to_a2a)?;
        tracing::warn!(cause = %cause, "task moved to failed state due to an error");
        Ok(SendMessageResult::Task(Box::new(stored.task)))
    }

    /// Go `processor.setTaskFailed`.
    fn set_task_failed(
        &mut self,
        _event: &StreamResponse,
        cause: A2aError,
    ) -> Result<ProcessorResult, A2aError> {
        let stored = self
            .update_manager
            .set_task_failed(&cause)
            .map_err(to_a2a)?;
        tracing::warn!(cause = %cause, "task moved to failed state due to a processor error");
        Ok(ProcessorResult {
            execution_result: Some(SendMessageResult::Task(Box::new(stored.task.clone()))),
            event_override: Some(StreamResponse::Task(Box::new(stored.task))),
            failure_cause: Some(cause),
        })
    }
}

/// Go `taskupdate.maxCancelationAttempts`.
const MAX_CANCELATION_ATTEMPTS: usize = 10;

/// Go `taskupdate.Manager`: applies agent events to the stored task.
struct UpdateManager {
    info: TaskInfo,
    last_stored: Option<StoredTask>,
    store: Arc<dyn TaskStoreBackend>,
    ctxt: Ctxt,
}

impl UpdateManager {
    /// Go `Manager.SetTaskFailed`: the cause is not stored in the status so
    /// it is not disclosed to clients.
    fn set_task_failed(&mut self, cause: &A2aError) -> Result<StoredTask, anyhow::Error> {
        let Some(last) = &self.last_stored else {
            return Err(anyhow::anyhow!(
                "execution failed before a task was created: {cause}"
            ));
        };
        let mut task = last.task.clone();
        task.status = TaskStatus {
            state: TaskState::Failed,
            ..Default::default()
        };
        self.save_task(task)
            .map_err(|e| anyhow::anyhow!("failed to store failed task state: {e}: {cause}"))
    }

    /// Go `Manager.Process`.
    fn process(&mut self, event: &StreamResponse) -> Result<Option<StoredTask>, anyhow::Error> {
        if let StreamResponse::Message(_) = event {
            if self.last_stored.is_some() {
                return Err(invalid_agent_response(
                    "message not allowed after task was stored",
                ));
            }
            return Ok(None);
        }

        if let Some(last) = &self.last_stored {
            if last.task.status.state.terminal() {
                // Idempotency for the final task state.
                if let StreamResponse::Task(task) = event {
                    if **task == last.task {
                        return Ok(Some(last.clone()));
                    }
                }
                return Err(invalid_agent_response(&format!(
                    "{:?} task state updates are not allowed",
                    last.task.status.state.as_str()
                )));
            }
        }

        if let StreamResponse::Task(task) = event {
            self.validate(&task.task_info())?;
            return self.save_task((**task).clone()).map(Some);
        }

        let Some(last) = self.last_stored.clone() else {
            return Err(invalid_agent_response(
                "first event must be a Task or a message",
            ));
        };

        match event {
            StreamResponse::ArtifactUpdate(ev) => {
                self.validate(&ev.task_info())?;
                if ev.artifact.parts.is_empty() {
                    return Err(invalid_agent_response("artifact cannot be empty"));
                }
                let task = apply_artifact_update(&last.task, ev)?;
                self.save_task(task).map(Some)
            }
            StreamResponse::StatusUpdate(ev) => {
                self.validate(&ev.task_info())?;
                self.update_status(last, ev).map(Some)
            }
            _ => unreachable!("handled above"),
        }
    }

    /// Go `Manager.updateStatus`: a CANCELED update retries on concurrent
    /// modification until the task is canceled or reaches another terminal
    /// state.
    fn update_status(
        &mut self,
        mut last: StoredTask,
        event: &TaskStatusUpdateEvent,
    ) -> Result<StoredTask, anyhow::Error> {
        for _ in 0..MAX_CANCELATION_ATTEMPTS {
            let task = apply_status_update(&last.task, event);
            match self.save_versioned_task(task, last.version) {
                Ok(v) => return Ok(v),
                Err(err) => {
                    if err.downcast_ref::<ConcurrentModification>().is_none()
                        || event.status.state != TaskState::Canceled
                    {
                        return Err(err);
                    }
                }
            }
            let stored = self
                .store
                .get(&self.ctxt, &event.task_id)
                .map_err(|e| anyhow::anyhow!("failed to get task: {e}"))?;
            if stored.task.status.state == TaskState::Canceled {
                self.last_stored = Some(stored.clone());
                return Ok(stored);
            }
            if stored.task.status.state.terminal() {
                return Err(anyhow::Error::new(ConcurrentModification).context(format!(
                    "task moved to {:?} before it could be cancelled",
                    stored.task.status.state.as_str()
                )));
            }
            last = stored;
        }
        Err(anyhow::anyhow!("max task cancelation attempts reached"))
    }

    fn save_task(&mut self, task: Task) -> Result<StoredTask, anyhow::Error> {
        let version = self
            .last_stored
            .as_ref()
            .map_or(TASK_VERSION_MISSING, |s| s.version);
        self.save_versioned_task(task, version)
    }

    /// Go `Manager.saveVersionedTask`.
    fn save_versioned_task(
        &mut self,
        task: Task,
        prev_version: TaskVersion,
    ) -> Result<StoredTask, anyhow::Error> {
        let version = if self.last_stored.is_none() {
            self.store.create(&self.ctxt, &task)
        } else {
            self.store.update(
                &self.ctxt,
                &UpdateRequest {
                    task: task.clone(),
                    prev_version,
                },
            )
        }
        .map_err(|e| e.context("failed to save task state"))?;
        let stored = StoredTask {
            task,
            version,
            user: self.ctxt.call_user.clone().unwrap_or_default(),
        };
        self.last_stored = Some(stored.clone());
        Ok(stored)
    }

    /// Go `Manager.validate`.
    fn validate(&self, info: &TaskInfo) -> Result<(), anyhow::Error> {
        if self.info.task_id != info.task_id {
            return Err(anyhow::anyhow!(
                "task IDs don't match: {} != {}",
                info.task_id,
                self.info.task_id
            ));
        }
        if self.info.context_id != info.context_id {
            return Err(anyhow::anyhow!(
                "context IDs don't match: {} != {}",
                info.context_id,
                self.info.context_id
            ));
        }
        Ok(())
    }
}

fn invalid_agent_response(msg: &str) -> anyhow::Error {
    A2aError::new(ErrorKind::InvalidAgentResponse, msg).into_anyhow()
}

/// Go `taskupdate.IsFinal`.
pub(crate) fn is_final(event: &StreamResponse) -> bool {
    let state = match event {
        StreamResponse::Message(_) => return true,
        StreamResponse::StatusUpdate(ev) => ev.status.state,
        StreamResponse::Task(task) => task.status.state,
        StreamResponse::ArtifactUpdate(_) => return false,
    };
    state.terminal() || state == TaskState::InputRequired
}

/// Go `a2aevent.applyArtifactUpdate`.
fn apply_artifact_update(
    base: &Task,
    event: &TaskArtifactUpdateEvent,
) -> Result<Task, anyhow::Error> {
    let mut task = base.clone();
    let artifact = event.artifact.clone();
    let idx = task
        .artifacts
        .iter()
        .position(|a| a.artifact_id == artifact.artifact_id);
    match idx {
        None if event.append => Err(anyhow::anyhow!("no artifact found for update")),
        None => {
            task.artifacts.push(artifact);
            Ok(task)
        }
        Some(i) if !event.append => {
            task.artifacts[i] = artifact;
            Ok(task)
        }
        Some(i) => {
            let existing = &mut task.artifacts[i];
            existing.parts.extend(artifact.parts);
            if let Some(meta) = artifact.metadata {
                existing
                    .metadata
                    .get_or_insert_with(Default::default)
                    .extend(meta);
            }
            Ok(task)
        }
    }
}

/// Go `a2aevent.applyStatusUpdate`: the previous status message moves to
/// the history.
fn apply_status_update(base: &Task, event: &TaskStatusUpdateEvent) -> Task {
    let mut task = base.clone();
    if let Some(msg) = task.status.message.take() {
        task.history.push(*msg);
    }
    if let Some(meta) = &event.metadata {
        task.metadata
            .get_or_insert_with(Default::default)
            .extend(meta.clone());
    }
    task.status = event.status.clone();
    task
}

fn to_a2a(err: anyhow::Error) -> A2aError {
    A2aError::from_chain(&err)
        .map(|e| A2aError::new(e.kind, err.to_string()))
        .unwrap_or_else(|| A2aError::new(ErrorKind::InternalError, err.to_string()))
}

/// `fmt.Errorf("<context>: %w", err)` over a store error: the A2A kind
/// (e.g. TaskNotFound) survives the wrapping.
fn wrap_store_err(context: &str, err: anyhow::Error) -> A2aError {
    let kind = A2aError::kind_of(&err);
    A2aError::new(kind, format!("{context}: {err}"))
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, A2aError> {
    serde_json::to_value(v).map_err(|err| {
        A2aError::new(
            ErrorKind::InternalError,
            format!("failed to serialize response: {err}"),
        )
    })
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Option<Value>) -> Result<T, A2aError> {
    serde_json::from_value(params.unwrap_or(Value::Null)).map_err(|e| classify_decode_error(&e))
}

fn parse_params_or_default<T: serde::de::DeserializeOwned + Default>(
    params: Option<Value>,
) -> Result<T, A2aError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        Some(val) => parse_params(Some(val)),
    }
}

/// Go `a2asrv.ServiceParams` from the request headers (jsonrpc.go).
fn service_params_from_headers(headers: &HeaderMap) -> ServiceParams {
    let mut pairs: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in headers {
        if let Ok(v) = value.to_str() {
            pairs.push((name.as_str().to_string(), vec![v.to_string()]));
        }
    }
    ServiceParams::new(pairs)
}

/// Axum handler for POST `/invoke` (Go `a2asrv.NewJSONRPCHandler`).
pub(crate) async fn handle_invoke(
    State(handler): State<Arc<A2aHandler>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let req: ServerRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(err) => {
            let err = classify_decode_error(&err);
            return Json(ServerResponse::err(Value::Null, a2a_error_to_rpc(&err))).into_response();
        }
    };
    if req.jsonrpc != jsonrpc::VERSION || !req.id_is_valid() {
        let err = A2aError::kind_only(ErrorKind::InvalidRequest);
        return Json(ServerResponse::err(Value::Null, a2a_error_to_rpc(&err))).into_response();
    }

    let id = req.id.clone();
    let mut call_ctx = CallContext::new(service_params_from_headers(&headers));
    match handler
        .dispatch(&mut call_ctx, &req.method, req.params)
        .await
    {
        Ok(val) => Json(ServerResponse::ok(id, val)).into_response(),
        Err(err) => Json(ServerResponse::err(id, a2a_error_to_rpc(&err))).into_response(),
    }
}
