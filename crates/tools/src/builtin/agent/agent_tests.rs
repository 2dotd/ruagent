//! Port of `pkg/tools/builtin/agent/agent_test.go` (42 tests).
//!
//! Go's `testing/synctest` bubbles map to `#[tokio::test(start_paused = true)]`
//! plus the `yield_until`/`eventually` helpers below: the paused clock only
//! advances while every task is blocked, exactly like a synctest bubble, and
//! `yield_until` replaces `synctest.Wait()` wherever the test observes a
//! concrete state.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{as_cap, FunctionCall, ToolCall, ToolSet as CoreToolSet};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::capabilities::Instructable;

/// The runtime session is not visible from this crate; the tests stand in
/// with an opaque marker type. `Arc::ptr_eq` reproduces Go's `assert.Same`.
#[derive(Default)]
pub(super) struct TestSessionData;
pub(super) type TestSession = Arc<TestSessionData>;

pub(super) fn new_session() -> TestSession {
    Arc::new(TestSessionData)
}

/// Go `newTestHandler`: a Handler whose runner is nil in Go (list/view/stop
/// never touch it). The port cannot hold a null `Arc`, so any runner call is
/// a loud panic instead of Go's nil-pointer crash.
pub(super) fn new_test_handler() -> Handler<TestSession> {
    Handler::new(Arc::new(PanicRunner))
}

/// Go `newTestHandlerWithRunner(r Runner) *Handler`.
pub(super) fn handler_with_runner(runner: Arc<dyn Runner<TestSession>>) -> Handler<TestSession> {
    Handler::new(runner)
}

struct PanicRunner;

#[async_trait]
impl<S: Clone + Send + Sync + 'static> Runner<S> for PanicRunner {
    fn current_agent_sub_agent_names(&self) -> Vec<String> {
        panic!("test handler has no runner; CurrentAgentSubAgentNames must not be called")
    }

    async fn run_agent(&self, _ctx: &Context, _params: RunParams<S>) -> RunResult {
        panic!("test handler has no runner; RunAgent must not be called")
    }
}

/// Go `mockRunner`: implements `Runner` plus the optional session resolver
/// (`sub_agent_names` returns `Some`), mirroring production LocalRuntime
/// which implements both.
pub(super) struct MockRunner<S> {
    sub_agent_names: Vec<String>,
    run_result: Option<RunResult>,
    /// Go `runDelay`: optional delay to simulate work.
    run_delay: Duration,
    mu: Mutex<MockRunnerState<S>>,
}

struct MockRunnerState<S> {
    /// Go `validatedSess`: session SubAgentNames resolved against.
    validated_sess: Option<S>,
    /// Go `legacyCalls`: CurrentAgentSubAgentNames invocations.
    legacy_calls: usize,
}

// Hand-rolled: the derive would demand `S: Default`.
impl<S> Default for MockRunnerState<S> {
    fn default() -> Self {
        Self {
            validated_sess: None,
            legacy_calls: 0,
        }
    }
}

impl<S> MockRunner<S> {
    pub(super) fn new(sub_agent_names: Vec<String>) -> Self {
        Self {
            sub_agent_names,
            run_result: None,
            run_delay: Duration::ZERO,
            mu: Mutex::new(MockRunnerState::default()),
        }
    }

    fn with_result(mut self, run_result: RunResult) -> Self {
        self.run_result = Some(run_result);
        self
    }
}

#[async_trait]
impl<S: Clone + Send + Sync + 'static> Runner<S> for MockRunner<S> {
    fn current_agent_sub_agent_names(&self) -> Vec<String> {
        let mut state = self.mu.lock().unwrap();
        state.legacy_calls += 1;
        self.sub_agent_names.clone()
    }

    fn sub_agent_names(&self, sess: &S) -> Option<Vec<String>> {
        let mut state = self.mu.lock().unwrap();
        state.validated_sess = Some(sess.clone());
        Some(self.sub_agent_names.clone())
    }

    async fn run_agent(&self, ctx: &Context, params: RunParams<S>) -> RunResult {
        if !self.run_delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(self.run_delay) => {}
                _ = ctx.cancelled() => return RunResult::default(),
            }
        }
        // Call OnContent if result has content, to simulate streaming.
        if let Some(result) = &self.run_result {
            if !result.result.is_empty() {
                if let Some(on_content) = &params.on_content {
                    on_content(&result.result);
                }
            }
            return result.clone();
        }
        RunResult::default()
    }
}

/// Go `legacyRunner`: implements only the base `Runner` contract — no
/// session resolver — standing in for out-of-tree Runner implementations
/// that predate the session-aware resolver.
pub(super) struct LegacyRunner {
    sub_agent_names: Vec<String>,
    run_result: Option<RunResult>,
}

#[async_trait]
impl<S: Clone + Send + Sync + 'static> Runner<S> for LegacyRunner {
    fn current_agent_sub_agent_names(&self) -> Vec<String> {
        self.sub_agent_names.clone()
    }

    async fn run_agent(&self, _ctx: &Context, _params: RunParams<S>) -> RunResult {
        self.run_result.clone().unwrap_or_default()
    }
    // `sub_agent_names` keeps the trait default (None) → legacy fallback.
}

/// Go `blockingRunner`: every RunAgent blocks until released or cancelled,
/// tracking start/active/max-active counts.
pub(super) struct BlockingRunner {
    pub(super) started: AtomicI32,
    active: AtomicI32,
    max_active: AtomicI32,
    pub(super) release: CancellationToken,
}

impl BlockingRunner {
    pub(super) fn new(release: CancellationToken) -> Self {
        Self {
            started: AtomicI32::new(0),
            active: AtomicI32::new(0),
            max_active: AtomicI32::new(0),
            release,
        }
    }
}

#[async_trait]
impl<S: Clone + Send + Sync + 'static> Runner<S> for BlockingRunner {
    fn current_agent_sub_agent_names(&self) -> Vec<String> {
        vec!["sub".to_owned()]
    }

    async fn run_agent(&self, ctx: &Context, _params: RunParams<S>) -> RunResult {
        self.started.fetch_add(1, Ordering::SeqCst);
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        loop {
            let max = self.max_active.load(Ordering::SeqCst);
            if active <= max
                || self
                    .max_active
                    .compare_exchange(max, active, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                break;
            }
        }
        tokio::select! {
            _ = self.release.cancelled() => {}
            _ = ctx.cancelled() => {}
        }
        self.active.fetch_sub(1, Ordering::SeqCst);
        RunResult::default()
    }
}

/// Go `insertTask`: a Handler with the given task pre-loaded. Running tasks
/// take an admission slot; finished tasks get their done token closed.
pub(super) fn insert_task(
    h: &Handler<TestSession>,
    id: &str,
    agent_name: &str,
    status: i32,
) -> Arc<Task> {
    let mut admission = h.admission.mu.lock().unwrap();
    let task = Arc::new(Task {
        id: id.to_owned(),
        agent_name: agent_name.to_owned(),
        cancel: CancellationToken::new(),
        done: CancellationToken::new(),
        start_time: tokio::time::Instant::now(),
        status: AtomicI32::new(status),
        result: Mutex::new(String::new()),
        err_msg: Mutex::new(String::new()),
        output: Mutex::new(TaskOutput::default()),
    });
    if status == STATUS_RUNNING {
        admission.active_tasks += 1;
    } else {
        task.done.cancel();
    }
    h.tasks.lock().unwrap().insert(id.to_owned(), task.clone());
    task
}

/// Go `makeToolCall`.
pub(super) fn make_tool_call<T: serde::Serialize>(args: &T) -> ToolCall {
    ToolCall {
        function: FunctionCall {
            name: String::new(),
            arguments: serde_json::to_string(args).expect("args marshal"),
        },
        ..Default::default()
    }
}

/// Go `require.Eventually(pred, time.Second, time.Millisecond)` for the
/// real-time (non-synctest) tests.
pub(super) async fn eventually(mut pred: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !pred() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not met within 1s"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The `synctest.Wait()` replacement for paused-clock tests: yield until the
/// predicate holds. Bounded so a bug fails instead of hanging.
pub(super) async fn yield_until(pred: impl Fn() -> bool) {
    for _ in 0..100_000 {
        if pred() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("yield_until: condition not met");
}

// --- newTaskID ---

/// Go `TestNewTaskID_IsUnique`.
#[test]
fn new_task_id_is_unique() {
    let mut ids = HashSet::new();
    for _ in 0..100 {
        let id = Handler::<TestSession>::new_task_id();
        assert!(!id.is_empty());
        assert!(ids.insert(id.clone()), "duplicate task ID: {id}");
    }
}

/// Go `TestNewTaskID_HasPrefix`.
#[test]
fn new_task_id_has_prefix() {
    let id = Handler::<TestSession>::new_task_id();
    assert!(
        id.starts_with("agent_task_"),
        "ID should start with agent_task_ prefix, got: {id}"
    );
}

// --- statusToString ---

/// Go `TestStatusToString`.
#[test]
fn test_status_to_string() {
    let cases = [
        (STATUS_RUNNING, "running"),
        (STATUS_COMPLETED, "completed"),
        (STATUS_STOPPED, "stopped"),
        (STATUS_FAILED, "failed"),
        (99, "unknown"),
    ];
    for (status, expected) in cases {
        assert_eq!(expected, status_to_string(status));
    }
}

// --- runningTaskCount / totalTaskCount ---

/// Go `TestTaskCounts`.
#[test]
fn task_counts() {
    let h = new_test_handler();
    assert_eq!(0, h.running_task_count());
    assert_eq!(0, h.total_task_count());

    insert_task(&h, "t1", "a", STATUS_RUNNING);
    insert_task(&h, "t2", "b", STATUS_RUNNING);
    insert_task(&h, "t3", "c", STATUS_COMPLETED);
    insert_task(&h, "t4", "d", STATUS_FAILED);

    assert_eq!(2, h.running_task_count());
    assert_eq!(4, h.total_task_count());
}

// --- pruneCompleted ---

/// Go `TestPruneCompleted`.
#[test]
fn prune_completed() {
    let h = new_test_handler();
    insert_task(&h, "run1", "a", STATUS_RUNNING);
    insert_task(&h, "done1", "b", STATUS_COMPLETED);
    insert_task(&h, "done2", "c", STATUS_STOPPED);
    insert_task(&h, "fail1", "d", STATUS_FAILED);

    h.prune_completed();

    assert_eq!(1, h.total_task_count());
    let tasks = h.tasks.lock().unwrap();
    assert!(tasks.contains_key("run1"), "running task should be kept");
    assert!(
        !tasks.contains_key("done1"),
        "completed task should be pruned"
    );
}

// --- HandleList ---

/// Go `TestHandleList_Empty`.
#[tokio::test]
async fn handle_list_empty() {
    let h = new_test_handler();
    let result = h
        .handle_list(&Context::background(), &ToolCall::default())
        .await
        .unwrap();
    assert!(result.output.contains("No background agent tasks found"));
}

/// Go `TestHandleList_ShowsTasks`.
#[tokio::test]
async fn handle_list_shows_tasks() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_RUNNING);
    insert_task(&h, "t2", "writer", STATUS_COMPLETED);

    let result = h
        .handle_list(&Context::background(), &ToolCall::default())
        .await
        .unwrap();
    assert!(result.output.contains("researcher"));
    assert!(result.output.contains("writer"));
    assert!(result.output.contains("running"));
    assert!(result.output.contains("completed"));
}

// --- HandleView ---

/// Go `TestHandleView_NotFound`.
#[tokio::test]
async fn handle_view_not_found() {
    let h = new_test_handler();
    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "nonexistent".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("task not found"));
}

/// Go `TestHandleView_Completed`.
#[tokio::test]
async fn handle_view_completed() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_COMPLETED);
    *task.result.lock().unwrap() = "Here is my research.".into();

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("Here is my research."));
    assert!(result.output.contains("completed"));
}

/// Go `TestHandleView_Failed`.
#[tokio::test]
async fn handle_view_failed() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_FAILED);
    *task.err_msg.lock().unwrap() = "model unavailable".into();

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result.output.contains("task failed"));
    assert!(result.output.contains("model unavailable"));
}

/// Go `TestHandleView_Running_NoOutputYet`.
#[tokio::test]
async fn handle_view_running_no_output_yet() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_RUNNING);

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result.output.contains("no output yet"));
}

/// Go `TestHandleView_Running_WithProgress`.
#[tokio::test]
async fn handle_view_running_with_progress() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_RUNNING);
    // Go writes the builder directly without bumping outputBytes; mirror it.
    task.output
        .lock()
        .unwrap()
        .output
        .push_str("Partial research so far...");

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result.output.contains("Partial research so far..."));
    assert!(result.output.contains("still running"));
}

/// Go `TestHandleView_Stopped`.
#[tokio::test]
async fn handle_view_stopped() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_STOPPED);

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("stopped"));
    assert!(result.output.contains("task was stopped"));
}

/// Go `TestHandleView_Completed_EmptyResult`.
#[tokio::test]
async fn handle_view_completed_empty_result() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_COMPLETED);

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("no output"));
}

/// Go `TestHandleView_OutputBufferTruncated`.
#[tokio::test]
async fn handle_view_output_buffer_truncated() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_RUNNING);
    {
        let mut out = task.output.lock().unwrap();
        out.output = "x".repeat(MAX_OUTPUT_BYTES);
        out.output_bytes = MAX_OUTPUT_BYTES;
    }

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(
        result.output.contains("truncated"),
        "should show truncation notice when buffer is full"
    );
    assert!(result.output.contains("still running"));
}

/// Go `TestHandleView_InvalidJSON`.
#[tokio::test]
async fn handle_view_invalid_json() {
    let h = new_test_handler();
    let bad = ToolCall {
        function: FunctionCall {
            arguments: "not-json".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = h.handle_view(&Context::background(), &bad).await;
    assert!(result.is_err(), "invalid JSON should return an error");
}

/// Go `TestHandleView_RepeatedPolling_NoNewOutput`.
#[tokio::test]
async fn handle_view_repeated_polling_no_new_output() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_RUNNING);

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });

    // First view should not include poll marker.
    let result1 = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(!result1.output.contains("poll #"));

    // Second view with no new output should include poll marker.
    let result2 = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result2.output.contains("poll #2"));

    // Third view should show poll #3.
    let result3 = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result3.output.contains("poll #3"));

    // Responses should be non-identical.
    assert_ne!(result2.output, result3.output);
}

/// Go `TestHandleView_RepeatedPolling_OutputGrows`.
#[tokio::test]
async fn handle_view_repeated_polling_output_grows() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_RUNNING);

    let tc = make_tool_call(&ViewBackgroundAgentArgs {
        task_id: "t1".into(),
    });

    // First view.
    h.handle_view(&Context::background(), &tc).await.unwrap();

    // Second view with no change → poll #2.
    let result2 = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(result2.output.contains("poll #2"));

    // Simulate new output arriving.
    {
        let mut out = task.output.lock().unwrap();
        out.output.push_str("new progress");
        out.output_bytes += "new progress".len();
    }

    // Third view should reset the poll counter since output changed.
    let result3 = h.handle_view(&Context::background(), &tc).await.unwrap();
    assert!(
        !result3.output.contains("poll #"),
        "poll marker should reset after new output"
    );
    assert!(result3.output.contains("new progress"));
}

// --- HandleStop ---

/// Go `TestHandleStop_NotFound`.
#[tokio::test]
async fn handle_stop_not_found() {
    let h = new_test_handler();
    let tc = make_tool_call(&StopBackgroundAgentArgs {
        task_id: "ghost".into(),
    });
    let result = h.handle_stop(&Context::background(), &tc).await.unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("task not found"));
}

/// Go `TestHandleStop_AlreadyCompleted`.
#[tokio::test]
async fn handle_stop_already_completed() {
    let h = new_test_handler();
    insert_task(&h, "t1", "researcher", STATUS_COMPLETED);

    let tc = make_tool_call(&StopBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_stop(&Context::background(), &tc).await.unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("not running"));
}

/// Go `TestHandleStop_Running`: replaces `tk.cancel` with an observing
/// closure; the port clones the task's cancel token beforehand and checks it
/// afterwards.
#[tokio::test]
async fn handle_stop_running() {
    let h = new_test_handler();
    let task = insert_task(&h, "t1", "researcher", STATUS_RUNNING);
    let cancel = task.cancel.clone();

    let tc = make_tool_call(&StopBackgroundAgentArgs {
        task_id: "t1".into(),
    });
    let result = h.handle_stop(&Context::background(), &tc).await.unwrap();
    assert!(!result.is_error);
    assert!(cancel.is_cancelled());
    assert_eq!(STATUS_STOPPED, task.load_status());
}

/// Go `TestHandleStop_InvalidJSON`.
#[tokio::test]
async fn handle_stop_invalid_json() {
    let h = new_test_handler();
    let bad = ToolCall {
        function: FunctionCall {
            arguments: "not-json".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = h.handle_stop(&Context::background(), &bad).await;
    assert!(result.is_err(), "invalid JSON should return an error");
}

// --- StopAll waits for goroutines ---

/// Go `TestStopAll_WaitsForGoroutines`.
#[tokio::test]
async fn stop_all_waits_for_goroutines() {
    let h = Arc::new(new_test_handler());

    let goroutine_exited = Arc::new(AtomicBool::new(false));
    let task = insert_task(&h, "t1", "researcher", STATUS_RUNNING);
    let release = CancellationToken::new();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();

    // The goroutine only finishes once the test releases it, so StopAll
    // returning proves it waited rather than raced ahead.
    {
        let exited = goroutine_exited.clone();
        let cancel = task.cancel.clone();
        let release = release.clone();
        h.tracker.spawn(async move {
            cancel.cancelled().await;
            let _ = tx.send(());
            release.cancelled().await;
            exited.store(true, Ordering::SeqCst);
        });
    }

    let stopper = {
        let h = h.clone();
        tokio::spawn(async move {
            h.stop_all().await;
        })
    };

    rx.await.unwrap(); // StopAll has cancelled the task
    release.cancel();
    tokio::time::timeout(Duration::from_secs(5), stopper)
        .await
        .expect("StopAll hung")
        .unwrap();
    assert!(
        goroutine_exited.load(Ordering::SeqCst),
        "StopAll should wait for goroutine to exit"
    );
}

// --- HandleRun: input validation ---

/// Go `TestHandleRun_EmptyAgent`.
#[tokio::test]
async fn handle_run_empty_agent() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: String::new(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("agent name must not be empty"));
}

/// Go `TestHandleRun_EmptyTask`.
#[tokio::test]
async fn handle_run_empty_task() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: String::new(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("task must not be empty"));
}

/// Go `TestHandleRun_InvalidSubAgent`.
#[tokio::test]
async fn handle_run_invalid_sub_agent() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "nonexistent".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("not in the sub-agents list"));
}

/// Go `TestHandleRun_NoSubAgents`.
#[tokio::test]
async fn handle_run_no_sub_agents() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec![])));
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "some-agent".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("no sub-agents configured"));
}

/// Go `TestHandleRun_ConcurrencyCapEnforced`.
#[tokio::test]
async fn handle_run_concurrency_cap_enforced() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));

    for i in 0..MAX_CONCURRENT_TASKS {
        insert_task(
            &h,
            &format!("fake{}", (b'a' + i as u8) as char),
            "sub",
            STATUS_RUNNING,
        );
    }

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("maximum concurrent"));
}

/// Go `TestHandleRun_ConcurrentAdmissionEnforcesCap` (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_run_concurrent_admission_enforces_cap() {
    let runner = Arc::new(BlockingRunner::new(CancellationToken::new()));
    let h = Arc::new(handler_with_runner(runner.clone()));
    // Go t.Cleanup(h.StopAll): every admitted task drains below.
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "work".into(),
        ..Default::default()
    });

    let barrier = Arc::new(tokio::sync::Barrier::new(2 * MAX_CONCURRENT_TASKS + 1));
    let (tx, mut rx) = tokio::sync::mpsc::channel(2 * MAX_CONCURRENT_TASKS);
    let mut calls = Vec::new();
    for _ in 0..2 * MAX_CONCURRENT_TASKS {
        let h = h.clone();
        let barrier = barrier.clone();
        let tx = tx.clone();
        let tc = tc.clone();
        calls.push(tokio::spawn(async move {
            barrier.wait().await;
            let result = h
                .handle_run(&Context::background(), &new_session(), &tc)
                .await
                .unwrap();
            tx.send(result).await.unwrap();
        }));
    }
    drop(tx);
    barrier.wait().await;
    for call in calls {
        call.await.unwrap();
    }

    let mut admitted = 0;
    while admitted < 2 * MAX_CONCURRENT_TASKS {
        let Some(result) = rx.recv().await else { break };
        if !result.is_error {
            admitted += 1;
        }
    }
    assert_eq!(MAX_CONCURRENT_TASKS, admitted);
    // synctest.Wait(): let the admitted runner tasks start.
    yield_until(|| runner.started.load(Ordering::SeqCst) == MAX_CONCURRENT_TASKS as i32).await;
    assert!(runner.max_active.load(Ordering::SeqCst) <= MAX_CONCURRENT_TASKS as i32);
    assert_eq!(MAX_CONCURRENT_TASKS, h.total_task_count());

    runner.release.cancel();
    h.wait_tasks().await;
}

/// Go `TestHandleRun_RejectsAdmissionDuringShutdown`.
#[tokio::test]
async fn handle_run_rejects_admission_during_shutdown() {
    let runner = Arc::new(BlockingRunner::new(CancellationToken::new()));
    let h = Arc::new(handler_with_runner(runner.clone()));
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "work".into(),
        ..Default::default()
    });

    let first = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(!first.is_error);
    eventually(|| runner.started.load(Ordering::SeqCst) == 1).await;

    let stopped = {
        let h = h.clone();
        tokio::spawn(async move {
            h.stop_all().await;
        })
    };

    eventually(|| h.admission.mu.lock().unwrap().stopping).await;

    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("stopping"));
    tokio::time::timeout(Duration::from_secs(1), stopped)
        .await
        .expect("StopAll did not finish")
        .unwrap();
    assert_eq!(1, runner.started.load(Ordering::SeqCst));
}

/// Go `TestHandleRun_InvalidJSON`.
#[tokio::test]
async fn handle_run_invalid_json() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));
    let bad = ToolCall {
        function: FunctionCall {
            arguments: "not-json".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = h
        .handle_run(&Context::background(), &new_session(), &bad)
        .await;
    assert!(result.is_err(), "invalid JSON should return an error");
}

/// Go `TestHandleRun_StartsTask`.
#[tokio::test]
async fn handle_run_starts_task() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()]).with_result(
        RunResult {
            result: "done".into(),
            ..Default::default()
        },
    )));

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "write a poem".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("agent_task_"));
    assert!(result.output.contains("sub"));

    h.wait_tasks().await; // Go h.wg.Wait()

    assert_eq!(1, h.total_task_count());
    for task in h.tasks.lock().unwrap().values() {
        assert_eq!(STATUS_COMPLETED, task.load_status());
    }
}

/// Go `TestHandleRun_ProviderError_TaskFails`.
#[tokio::test]
async fn handle_run_provider_error_task_fails() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()]).with_result(
        RunResult {
            err_msg: "model unavailable".into(),
            ..Default::default()
        },
    )));

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(
        !result.is_error,
        "HandleRun should start successfully before provider error"
    );

    h.wait_tasks().await;

    for task in h.tasks.lock().unwrap().values() {
        assert_eq!(
            STATUS_FAILED,
            task.load_status(),
            "task should be marked failed on provider error"
        );
        assert!(!task.err_msg.lock().unwrap().is_empty());
    }
}

/// Go `TestHandleRun_WithExpectedOutput`.
#[tokio::test]
async fn handle_run_with_expected_output() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()]).with_result(
        RunResult {
            result: "result".into(),
            ..Default::default()
        },
    )));

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "summarize the document".into(),
        expected_output: "A one-paragraph summary".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(!result.is_error);

    h.wait_tasks().await;

    for task in h.tasks.lock().unwrap().values() {
        assert_eq!(STATUS_COMPLETED, task.load_status());
    }
}

/// Go `TestHandleRun_ValidatesAgainstCallingSession` pins the #3886
/// contract: target validation receives the calling session, so the Runner
/// can resolve a pinned background caller instead of shared current-agent
/// state.
#[tokio::test]
async fn handle_run_validates_against_calling_session() {
    let m = Arc::new(MockRunner::new(vec!["sub".into()]).with_result(RunResult {
        result: "done".into(),
        ..Default::default()
    }));
    let h = handler_with_runner(m.clone());

    let sess = new_session();
    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &sess, &tc)
        .await
        .unwrap();
    assert!(!result.is_error);

    h.wait_tasks().await;

    let state = m.mu.lock().unwrap();
    assert!(
        Arc::ptr_eq(
            &sess,
            state.validated_sess.as_ref().expect("validated session")
        ),
        "HandleRun must validate the target against the calling session"
    );
    assert_eq!(
        0, state.legacy_calls,
        "the session-aware resolver must be preferred over the legacy method"
    );
}

/// Go `TestHandleRun_LegacyRunnerFallback` pins source compatibility: a
/// Runner without the session resolver still validates and dispatches
/// through the legacy `current_agent_sub_agent_names` fallback.
#[tokio::test]
async fn handle_run_legacy_runner_fallback() {
    let h = handler_with_runner(Arc::new(LegacyRunner {
        sub_agent_names: vec!["sub".into()],
        run_result: Some(RunResult {
            result: "done".into(),
            ..Default::default()
        }),
    }));

    // The fallback is the only source of names, so a rejected unknown
    // target proves validation flowed through it.
    let bad = make_tool_call(&RunBackgroundAgentArgs {
        agent: "nonexistent".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &bad)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.output.contains("not in the sub-agents list"));

    let good = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &good)
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains("agent_task_"));

    h.wait_tasks().await;

    for task in h.tasks.lock().unwrap().values() {
        assert_eq!(STATUS_COMPLETED, task.load_status());
    }
}

/// Go `TestHandleRun_TotalCapAutoPruneAdmits`.
#[tokio::test]
async fn handle_run_total_cap_auto_prune_admits() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()]).with_result(
        RunResult {
            result: "done".into(),
            ..Default::default()
        },
    )));

    for i in 0..MAX_TOTAL_TASKS {
        insert_task(&h, &format!("done{i}"), "sub", STATUS_COMPLETED);
    }
    assert_eq!(MAX_TOTAL_TASKS, h.total_task_count());

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(
        !result.is_error,
        "task should be admitted after auto-prune of completed tasks"
    );

    h.wait_tasks().await;
}

/// Go `TestHandleRun_TotalCapExhaustion_ConcurrencyCapFiresFirst`.
#[tokio::test]
async fn handle_run_total_cap_exhaustion_concurrency_cap_fires_first() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec!["sub".into()])));

    for i in 0..MAX_CONCURRENT_TASKS {
        insert_task(&h, &format!("run{i}"), "sub", STATUS_RUNNING);
    }

    let tc = make_tool_call(&RunBackgroundAgentArgs {
        agent: "sub".into(),
        task: "do something".into(),
        ..Default::default()
    });
    let result = h
        .handle_run(&Context::background(), &new_session(), &tc)
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(
        result.output.contains("maximum concurrent"),
        "concurrency cap should fire before total cap can be exhausted non-prunably"
    );
}

// --- Concurrent handler access ---

/// Go `TestHandler_ConcurrentAccess` (run with -race).
#[tokio::test]
async fn handler_concurrent_access() {
    let h = Arc::new(new_test_handler());

    for i in 0..10 {
        let task = insert_task(&h, &format!("task{i}"), "researcher", STATUS_RUNNING);
        {
            let mut out = task.output.lock().unwrap();
            out.output.push_str("some progress output");
            out.output_bytes = "some progress output".len();
        }
    }

    let mut joins = Vec::new();
    for _ in 0..5 {
        let h = h.clone();
        joins.push(tokio::spawn(async move {
            let _ = h
                .handle_list(&Context::background(), &ToolCall::default())
                .await;
        }));
    }
    for i in 0..5 {
        let h = h.clone();
        let tc = make_tool_call(&ViewBackgroundAgentArgs {
            task_id: format!("task{}", i % 10),
        });
        joins.push(tokio::spawn(async move {
            let _ = h.handle_view(&Context::background(), &tc).await;
        }));
    }
    for i in 0..3 {
        let h = h.clone();
        let tc = make_tool_call(&StopBackgroundAgentArgs {
            task_id: format!("task{i}"),
        });
        joins.push(tokio::spawn(async move {
            let _ = h.handle_stop(&Context::background(), &tc).await;
        }));
    }

    for join in joins {
        join.await.unwrap();
    }
    assert!(h.running_task_count() <= 10);
}

// --- Tools ---

/// Go `TestNewToolSet_ReturnsFiveTools`.
#[tokio::test]
async fn new_tool_set_returns_five_tools() {
    let ts = AgentToolSet::new();
    let tools_list = ts.tools(&Context::background()).await.unwrap();
    assert_eq!(5, tools_list.len());

    let names: Vec<&str> = tools_list.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&TOOL_NAME_RUN_BACKGROUND_AGENT));
    assert!(names.contains(&TOOL_NAME_LIST_BACKGROUND_AGENTS));
    assert!(names.contains(&TOOL_NAME_VIEW_BACKGROUND_AGENT));
    assert!(names.contains(&TOOL_NAME_STOP_BACKGROUND_AGENT));
    assert!(names.contains(&TOOL_NAME_WAIT_BACKGROUND_AGENTS));
}

/// Go `TestNewToolSet_Instructions`.
#[tokio::test]
async fn new_tool_set_instructions() {
    let ts: Arc<dyn CoreToolSet> = AgentToolSet::new();
    let instructable = as_cap::<dyn Instructable>(&ts)
        .expect("AgentToolSet should provide the Instructable capability");
    let instructions = instructable.instructions();
    assert!(!instructions.is_empty());
    assert!(instructions.contains("run_background_agent"));
    assert!(instructions.contains("list_background_agents"));
    assert!(instructions.contains("view_background_agent"));
    assert!(instructions.contains("stop_background_agent"));
    assert!(instructions.contains("wait_background_agents"));
}

/// Go `TestHasActiveTasksCoversAdmissionAndRelease`.
#[tokio::test]
async fn has_active_tasks_covers_admission_and_release() {
    let h = handler_with_runner(Arc::new(MockRunner::new(vec![])));
    assert!(!h.has_active_tasks());
    // Admission precedes goroutine/RunStream startup; release follows runner
    // teardown.
    h.admission.mu.lock().unwrap().active_tasks += 1;
    assert!(h.has_active_tasks());
    h.release_admission();
    assert!(!h.has_active_tasks());
}

/// Port addition (no Go counterpart): the four `MustSchemaFor` schemas match
/// the jsonschema-go ground-truth dump generated from the Go module
/// (property order = struct declaration order).
#[test]
fn schemas_match_go_ground_truth() {
    let ground_truth: [(&str, Value); 4] = [
        (
            "run_background_agent",
            serde_json::from_str(r#"{"additionalProperties":false,"properties":{"worktree":{"description":"Run in a new isolated git worktree branched from the calling session current HEAD. Uncommitted changes are not copied. The worktree and branch are retained for the caller to inspect and merge.","type":"boolean"},"agent":{"description":"The name of the sub-agent to run in the background.","type":"string"},"task":{"description":"A clear and concise description of the task the agent should achieve.","type":"string"},"expected_output":{"description":"The expected output from the agent (optional).","type":"string"}},"required":["agent","task"],"type":"object"}"#).unwrap(),
        ),
        (
            "view_background_agent",
            serde_json::from_str(r#"{"additionalProperties":false,"properties":{"task_id":{"description":"The ID of the background agent task to view.","type":"string"}},"required":["task_id"],"type":"object"}"#).unwrap(),
        ),
        (
            "stop_background_agent",
            serde_json::from_str(r#"{"additionalProperties":false,"properties":{"task_id":{"description":"The ID of the background agent task to stop.","type":"string"}},"required":["task_id"],"type":"object"}"#).unwrap(),
        ),
        (
            "wait_background_agents",
            serde_json::from_str(r#"{"additionalProperties":false,"properties":{"task_ids":{"description":"IDs returned by run_background_agent. Provide 1 to 100 distinct task IDs.","items":{"type":"string"},"type":["null","array"]},"timeout":{"description":"Maximum seconds to wait for the whole group (default 300; 0 uses the default; maximum 3600). Unfinished tasks keep running after a timeout.","type":"integer"}},"required":["task_ids"],"type":"object"}"#).unwrap(),
        ),
    ];
    let schemas = [
        (
            TOOL_NAME_RUN_BACKGROUND_AGENT,
            run_background_agent_schema(),
        ),
        (
            TOOL_NAME_VIEW_BACKGROUND_AGENT,
            view_background_agent_schema(),
        ),
        (
            TOOL_NAME_STOP_BACKGROUND_AGENT,
            stop_background_agent_schema(),
        ),
        (
            TOOL_NAME_WAIT_BACKGROUND_AGENTS,
            wait_background_agents_schema(),
        ),
    ];
    for (name, schema) in schemas {
        let expected = ground_truth
            .iter()
            .find(|(n, _)| *n == name)
            .expect("ground truth for schema")
            .1
            .clone();
        assert_eq!(&expected, &schema, "{name} schema mismatch");
    }
}
