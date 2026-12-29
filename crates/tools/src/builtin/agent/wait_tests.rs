//! Port of `pkg/tools/builtin/agent/wait_test.go` (15 tests).
//!
//! Go's `testing/synctest` bubbles map to `#[tokio::test(start_paused =
//! true)]` plus `yield_until` from the sibling test module; exact
//! `time.Since` assertions hold because the paused clock only advances via
//! the timers under test.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};
use ruagent_platform_ext::worktree::{create as create_worktree, CreateOptions, Worktree};
use tokio_util::sync::CancellationToken;

use super::agent_tests::{
    handler_with_runner, insert_task, make_tool_call, new_session, new_test_handler, yield_until,
    BlockingRunner, MockRunner, TestSession,
};
use super::*;

/// The task's run behaviour as a boxed future. The closure must not hold
/// `&Context` across an await (the future is `'static`), so it clones the
/// cancel token up front — mirroring how the Go closures capture channels.
type RunFuture = Pin<Box<dyn Future<Output = RunResult> + Send>>;
type RunFn = Arc<dyn Fn(&Context, RunParams<TestSession>) -> RunFuture + Send + Sync>;

/// Go `waitRunner`: embeds `mockRunner` (for the sub-agent names) and
/// overrides RunAgent with a caller-supplied function.
struct WaitRunner {
    inner: MockRunner<TestSession>,
    run: RunFn,
}

#[async_trait]
impl Runner<TestSession> for WaitRunner {
    fn current_agent_sub_agent_names(&self) -> Vec<String> {
        self.inner.current_agent_sub_agent_names()
    }

    fn sub_agent_names(&self, sess: &TestSession) -> Option<Vec<String>> {
        self.inner.sub_agent_names(sess)
    }

    async fn run_agent(&self, ctx: &Context, params: RunParams<TestSession>) -> RunResult {
        (self.run)(ctx, params).await
    }
}

/// Go `decodeWaitResult`.
fn decode_wait_result(result: &ToolCallResult) -> WaitResult {
    serde_json::from_str(&result.output).expect("wait output is valid waitResult JSON")
}

/// Go `startWaitTask`.
async fn start_wait_task(h: &Handler<TestSession>, name: &str) -> String {
    let result = h
        .handle_run(
            &Context::background(),
            &new_session(),
            &make_tool_call(&RunBackgroundAgentArgs {
                agent: "sub".into(),
                task: name.into(),
                ..Default::default()
            }),
        )
        .await
        .expect("HandleRun should not error");
    assert!(!result.is_error, "{}", result.output);
    let line = result.output.split('\n').next().unwrap();
    line.strip_prefix("Background agent task started with ID: ")
        .unwrap()
        .to_owned()
}

/// Go `TestHandleWait_InvalidArguments`.
#[tokio::test]
async fn handle_wait_invalid_arguments() {
    let cases: Vec<(&str, WaitBackgroundAgentsArgs, &str)> = vec![
        (
            "empty",
            WaitBackgroundAgentsArgs::default(),
            "task_ids must contain",
        ),
        (
            "too many",
            WaitBackgroundAgentsArgs {
                task_ids: vec!["x".into(); MAX_TOTAL_TASKS + 1],
                ..Default::default()
            },
            "task_ids must contain",
        ),
        (
            "blank ID",
            WaitBackgroundAgentsArgs {
                task_ids: vec![" ".into()],
                ..Default::default()
            },
            "must not be empty",
        ),
        (
            "duplicate",
            WaitBackgroundAgentsArgs {
                task_ids: vec!["a".into(), "a".into()],
                ..Default::default()
            },
            "duplicate task ID",
        ),
        (
            "negative timeout",
            WaitBackgroundAgentsArgs {
                task_ids: vec!["a".into()],
                timeout: -1,
            },
            "timeout must be between",
        ),
        (
            "excessive timeout",
            WaitBackgroundAgentsArgs {
                task_ids: vec!["a".into()],
                timeout: MAX_WAIT_TIMEOUT + 1,
            },
            "timeout must be between",
        ),
    ];
    for (name, args, want) in cases {
        let result = new_test_handler()
            .handle_wait(&Context::background(), &make_tool_call(&args))
            .await
            .unwrap();
        assert!(result.is_error, "{name}");
        assert!(result.output.contains(want), "{name}");
    }

    // Go subtest "invalid JSON".
    let bad = ToolCall {
        function: FunctionCall {
            arguments: "not-json".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = new_test_handler()
        .handle_wait(&Context::background(), &bad)
        .await;
    assert!(result.is_err());
}

/// Go `TestHandleWait_AlreadyFinished`.
#[tokio::test]
async fn handle_wait_already_finished() {
    let h = new_test_handler();
    *insert_task(&h, "success", "sub", STATUS_COMPLETED)
        .result
        .lock()
        .unwrap() = "finished work".into();
    *insert_task(&h, "failure", "sub", STATUS_FAILED)
        .err_msg
        .lock()
        .unwrap() = "model unavailable".into();
    insert_task(&h, "stopped", "sub", STATUS_STOPPED);
    insert_task(&h, "empty", "sub", STATUS_COMPLETED);
    let call = make_tool_call(&WaitBackgroundAgentsArgs {
        task_ids: vec![
            "failure".into(),
            "success".into(),
            "stopped".into(),
            "empty".into(),
        ],
        ..Default::default()
    });

    for _ in 0..2 {
        let result = h.handle_wait(&Context::background(), &call).await.unwrap();
        let out = decode_wait_result(&result);
        assert!(!result.is_error);
        assert!(out.all_done);
        assert!(!out.timed_out);
        assert_eq!(
            vec![
                WaitTaskResult {
                    task_id: "failure".into(),
                    status: "failed".into(),
                    done: true,
                    error: "model unavailable".into(),
                    ..Default::default()
                },
                WaitTaskResult {
                    task_id: "success".into(),
                    status: "completed".into(),
                    done: true,
                    output: "finished work".into(),
                    ..Default::default()
                },
                WaitTaskResult {
                    task_id: "stopped".into(),
                    status: "stopped".into(),
                    done: true,
                    ..Default::default()
                },
                WaitTaskResult {
                    task_id: "empty".into(),
                    status: "completed".into(),
                    done: true,
                    ..Default::default()
                },
            ],
            out.tasks
        );
    }
}

/// Go `TestHandleWait_JoinsAllSelectedTasks` (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_joins_all_selected_tasks() {
    let h = Arc::new(handler_with_runner(Arc::new(WaitRunner {
        inner: MockRunner::new(vec!["sub".into()]),
        run: Arc::new(|_ctx: &Context, params: RunParams<TestSession>| {
            let cancel = _ctx.cancel.clone();
            Box::pin(async move {
                match params.task.as_str() {
                    "success" => {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        RunResult {
                            result: "finished work".into(),
                            ..Default::default()
                        }
                    }
                    "failure" => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        RunResult {
                            err_msg: "model unavailable".into(),
                            ..Default::default()
                        }
                    }
                    _ => {
                        cancel.cancelled().await;
                        RunResult::default()
                    }
                }
            })
        }),
    })));
    // Go defer h.StopAll().
    let failure = start_wait_task(&h, "failure").await;
    let success = start_wait_task(&h, "success").await;
    let unrelated = start_wait_task(&h, "unrelated").await;
    let start = tokio::time::Instant::now();
    let result = h
        .handle_wait(
            &Context::background(),
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec![failure, success],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let out = decode_wait_result(&result);
    assert!(!result.is_error);
    assert!(out.all_done);
    assert_eq!(Duration::from_secs(3), start.elapsed());
    assert_eq!("model unavailable", out.tasks[0].error);
    assert_eq!("finished work", out.tasks[1].output);
    let task = h.tasks.lock().unwrap().get(&unrelated).cloned();
    let task = task.expect("unrelated task kept");
    assert_eq!(STATUS_RUNNING, task.load_status());

    h.stop_all().await;
}

/// Go `TestHandleWait_Timeout` (synctest bubbles): default / explicit /
/// maximum budgets, asserting the timeout is shared, not per task.
#[tokio::test(start_paused = true)]
async fn handle_wait_timeout() {
    let cases = [
        ("default", 0, Duration::from_secs(300)),
        ("explicit", 5, Duration::from_secs(5)),
        (
            "maximum",
            MAX_WAIT_TIMEOUT,
            Duration::from_secs(MAX_WAIT_TIMEOUT as u64),
        ),
    ];
    for (name, timeout, want) in cases {
        let release = CancellationToken::new();
        let must_not_cancel = Arc::new(AtomicBool::new(false));
        let h = Arc::new(handler_with_runner(Arc::new(WaitRunner {
            inner: MockRunner::new(vec!["sub".into()]),
            run: {
                let release = release.clone();
                let must_not_cancel = must_not_cancel.clone();
                Arc::new(move |_ctx: &Context, params: RunParams<TestSession>| {
                    let cancel = _ctx.cancel.clone();
                    let release = release.clone();
                    let must_not_cancel = must_not_cancel.clone();
                    Box::pin(async move {
                        if params.task == "fast" {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            return RunResult {
                                result: "fast result".into(),
                                ..Default::default()
                            };
                        }
                        if let Some(on_content) = &params.on_content {
                            on_content("working");
                        }
                        tokio::select! {
                            _ = release.cancelled() => {}
                            _ = cancel.cancelled() => {
                                // Go: t.Error("wait must not cancel workers").
                                must_not_cancel.store(true, Ordering::SeqCst);
                            }
                        }
                        RunResult {
                            result: "slow result".into(),
                            ..Default::default()
                        }
                    })
                })
            },
        })));
        // Go defer h.StopAll().
        let fast = start_wait_task(&h, "fast").await;
        let slow = start_wait_task(&h, "slow").await;
        let call = make_tool_call(&WaitBackgroundAgentsArgs {
            task_ids: vec![fast, slow],
            timeout,
        });
        let start = tokio::time::Instant::now();
        let result = h.handle_wait(&Context::background(), &call).await.unwrap();
        let out = decode_wait_result(&result);
        assert!(!result.is_error, "{name}");
        assert!(!out.all_done, "{name}");
        assert!(out.timed_out, "{name}");
        assert_eq!(
            want,
            start.elapsed(),
            "{name}: the timeout is shared, not per task"
        );
        assert!(out.tasks[0].done, "{name}");
        assert_eq!("working", out.tasks[1].output, "{name}");
        assert_eq!("running", out.tasks[1].status, "{name}");
        assert!(!out.tasks[1].done, "{name}");

        release.cancel();
        let result = h.handle_wait(&Context::background(), &call).await.unwrap();
        let out = decode_wait_result(&result);
        assert!(out.all_done, "{name}");
        assert!(!out.timed_out, "{name}");
        assert_eq!("slow result", out.tasks[1].output, "{name}");
        assert!(
            !must_not_cancel.load(Ordering::SeqCst),
            "{name}: wait must not cancel workers"
        );

        h.stop_all().await;
    }
}

/// Go `TestHandleWait_Cancellation` (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_cancellation() {
    let release = CancellationToken::new();
    let h = Arc::new(handler_with_runner(Arc::new(BlockingRunner::new(
        release.clone(),
    ))));
    // Go defer h.StopAll().
    let id = start_wait_task(&h, "work").await;
    // Go context.WithTimeout(t.Context(), time.Second).
    let ctx = Context::background();
    let timer = {
        let cancel = ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            cancel.cancel();
        })
    };
    let call = make_tool_call(&WaitBackgroundAgentsArgs {
        task_ids: vec![id],
        ..Default::default()
    });
    let result = h.handle_wait(&ctx, &call).await.unwrap();
    let out = decode_wait_result(&result);
    assert!(result.is_error);
    assert!(!out.all_done);
    assert!(!out.timed_out);
    assert!(out.error.contains("Wait cancelled"));
    assert_eq!("running", out.tasks[0].status);

    release.cancel();
    let result = h.handle_wait(&Context::background(), &call).await.unwrap();
    let out = decode_wait_result(&result);
    assert!(out.all_done);
    assert_eq!("completed", out.tasks[0].status);

    timer.await.unwrap();
    h.stop_all().await;
}

/// Go `TestHandleWait_StopWaitsForExecutionToExit`, "stop task" subtest
/// (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_stop_waits_for_execution_to_exit_stop_task() {
    stop_waits_for_execution_to_exit(false).await;
}

/// Go `TestHandleWait_StopWaitsForExecutionToExit`, "shutdown" subtest
/// (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_stop_waits_for_execution_to_exit_shutdown() {
    stop_waits_for_execution_to_exit(true).await;
}

/// Shared body of the two `TestHandleWait_StopWaitsForExecutionToExit`
/// subtests: a stopped task's runner keeps executing for 2s after the
/// cancel; the task stays joinable until the runner exits, and pruning must
/// not drop it.
async fn stop_waits_for_execution_to_exit(shutdown: bool) {
    let entered = Arc::new(AtomicBool::new(false));
    let h = Arc::new(handler_with_runner(Arc::new(WaitRunner {
        inner: MockRunner::new(vec!["sub".into()]),
        run: {
            let entered = entered.clone();
            Arc::new(move |_ctx: &Context, _params: RunParams<TestSession>| {
                let cancel = _ctx.cancel.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    cancel.cancelled().await;
                    // synctest.Wait() anchor: the runner is now inside its
                    // 2s exit delay.
                    entered.store(true, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    RunResult::default()
                })
            })
        },
    })));
    // Go defer h.StopAll().
    let id = start_wait_task(&h, "work").await;
    if shutdown {
        let h = h.clone();
        tokio::spawn(async move {
            h.stop_all().await;
        });
    } else {
        let result = h
            .handle_stop(
                &Context::background(),
                &make_tool_call(&StopBackgroundAgentArgs {
                    task_id: id.clone(),
                }),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
    }
    yield_until(|| entered.load(Ordering::SeqCst)).await;
    h.prune_completed();
    assert_eq!(
        1,
        h.total_task_count(),
        "stopping tasks must remain joinable"
    );
    let start = tokio::time::Instant::now();
    let call = make_tool_call(&WaitBackgroundAgentsArgs {
        task_ids: vec![id.clone()],
        timeout: 1,
    });
    let result = h.handle_wait(&Context::background(), &call).await.unwrap();
    let out = decode_wait_result(&result);
    assert!(!out.all_done);
    assert!(out.timed_out);
    assert_eq!("stopped", out.tasks[0].status);
    assert!(!out.tasks[0].done);

    let call = make_tool_call(&WaitBackgroundAgentsArgs {
        task_ids: vec![id],
        ..Default::default()
    });
    let result = h.handle_wait(&Context::background(), &call).await.unwrap();
    let out = decode_wait_result(&result);
    assert!(out.all_done);
    assert_eq!(Duration::from_secs(2), start.elapsed());
    assert!(out.tasks[0].done);

    h.stop_all().await;
}

/// Go `TestHandleWait_ConcurrentWaitersAndPruning` (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_concurrent_waiters_and_pruning() {
    let h = Arc::new(new_test_handler());
    let task = insert_task(&h, "work", "sub", STATUS_RUNNING);
    let call = make_tool_call(&WaitBackgroundAgentsArgs {
        task_ids: vec!["work".into()],
        ..Default::default()
    });
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(2);
    let (rtx, mut rrx) = tokio::sync::mpsc::channel::<ToolCallResult>(2);
    for _ in 0..2 {
        let h = h.clone();
        let call = call.clone();
        let tx = tx.clone();
        let rtx = rtx.clone();
        tokio::spawn(async move {
            // The send resolves before handle_wait's first await, and the
            // task-pin inside handle_wait is synchronous, so once the test
            // sees both sends both waiters hold pinned references — the
            // port equivalent of synctest.Wait() here.
            tx.send(()).await.unwrap();
            let result = h.handle_wait(&Context::background(), &call).await.unwrap();
            rtx.send(result).await.unwrap();
        });
    }
    drop(tx);
    drop(rtx);
    rx.recv().await.unwrap();
    rx.recv().await.unwrap();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    *task.result.lock().unwrap() = "finished".into();
    task.store_status(STATUS_COMPLETED);
    task.done.cancel();
    h.prune_completed();
    assert_eq!(0, h.total_task_count());
    for _ in 0..2 {
        let result = rrx.recv().await.unwrap();
        let out = decode_wait_result(&result);
        assert!(out.all_done);
        assert_eq!("finished", out.tasks[0].output);
    }
}

/// Go `TestHandleWait_UnknownAndPrunedTasks` (synctest bubble).
#[tokio::test(start_paused = true)]
async fn handle_wait_unknown_and_pruned_tasks() {
    let h = Arc::new(new_test_handler());
    insert_task(&h, "pruned", "sub", STATUS_COMPLETED);
    h.prune_completed();
    let task = insert_task(&h, "work", "sub", STATUS_RUNNING);
    tokio::spawn({
        let task = task.clone();
        async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            *task.result.lock().unwrap() = "finished".into();
            task.store_status(STATUS_COMPLETED);
            task.done.cancel();
        }
    });
    let result = h
        .handle_wait(
            &Context::background(),
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec!["unknown".into(), "work".into(), "pruned".into()],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let out = decode_wait_result(&result);
    assert!(result.is_error);
    assert!(!out.all_done);
    assert_eq!("not_found", out.tasks[0].status);
    assert!(!out.tasks[0].done);
    assert_eq!("finished", out.tasks[1].output);
    assert!(out.tasks[1].done);
    assert_eq!("not_found", out.tasks[2].status);

    h.stop_all().await;
}

/// Go `TestHandleWait_BoundedOutput`.
#[tokio::test]
async fn handle_wait_bounded_output() {
    let h = new_test_handler();
    let long = "界".repeat(MAX_WAIT_OUTPUT_BYTES);
    *insert_task(&h, "success", "sub", STATUS_COMPLETED)
        .result
        .lock()
        .unwrap() = long.clone();
    *insert_task(&h, "failure", "sub", STATUS_FAILED)
        .err_msg
        .lock()
        .unwrap() = long.clone();
    insert_task(&h, "running", "sub", STATUS_RUNNING).write_output(&long);
    let ctx = Context::background();
    ctx.cancel.cancel();
    let result = h
        .handle_wait(
            &ctx,
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec!["success".into(), "failure".into(), "running".into()],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let out = decode_wait_result(&result);
    for entry in &out.tasks {
        assert!(entry.truncated);
        assert!(entry.output.len() + entry.error.len() <= MAX_WAIT_OUTPUT_BYTES);
        // Decoding into `String` fields already proves valid UTF-8 (Go's
        // utf8.ValidString guard): truncate_utf8_bytes never splits a rune.
    }
    let result = h
        .handle_view(
            &Context::background(),
            &make_tool_call(&ViewBackgroundAgentArgs {
                task_id: "success".into(),
            }),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains(&long),
        "waiting must not truncate the stored result"
    );
}

/// Go `TestHandleWorktreeMetadata`.
#[tokio::test]
async fn handle_worktree_metadata() {
    for status in [
        STATUS_RUNNING,
        STATUS_COMPLETED,
        STATUS_FAILED,
        STATUS_STOPPED,
    ] {
        let h = new_test_handler();
        let task = insert_task(&h, "task", "sub", status);
        task.set_worktree(&Worktree {
            dir: PathBuf::from("/repo/task"),
            branch: "worktree-task".into(),
            name: String::new(),
            source_dir: PathBuf::new(),
            base_commit: "base".into(),
            warnings: vec![],
        });
        let entry = task.wait_result();
        assert_eq!("/repo/task", entry.worktree);
        assert_eq!("worktree-task", entry.branch);
        assert_eq!("base", entry.base_commit);
        let view = h
            .handle_view(
                &Context::background(),
                &make_tool_call(&ViewBackgroundAgentArgs {
                    task_id: "task".into(),
                }),
            )
            .await
            .unwrap();
        assert!(view.output.contains("/repo/task"));
        assert!(view.output.contains("worktree-task"));
        let list = h
            .handle_list(&Context::background(), &ToolCall::default())
            .await
            .unwrap();
        assert!(list.output.contains("worktree-task"));
    }
}

/// Go `TestHandleRunWorktreeOption`.
#[tokio::test]
async fn handle_run_worktree_option() {
    // Go: buffered `chan bool` of capacity 1; mpsc matches and is Send+Sync
    // (the RunFn bound requires Sync).
    let (tx, mut rx) = tokio::sync::mpsc::channel::<bool>(1);
    let h = Arc::new(handler_with_runner(Arc::new(WaitRunner {
        inner: MockRunner::new(vec!["sub".into()]),
        run: Arc::new(move |_ctx: &Context, params: RunParams<TestSession>| {
            let tx = tx.clone();
            Box::pin(async move {
                let _ = tx.send(params.worktree).await;
                if let Some(on_worktree) = &params.on_worktree {
                    on_worktree(&Worktree {
                        dir: PathBuf::from("/isolated"),
                        branch: "worktree-isolated".into(),
                        name: String::new(),
                        source_dir: PathBuf::new(),
                        base_commit: "base".into(),
                        warnings: vec![],
                    });
                }
                RunResult {
                    result: "finished".into(),
                    ..Default::default()
                }
            })
        }),
    })));
    // Go defer h.StopAll().
    let result = h
        .handle_run(
            &Context::background(),
            &new_session(),
            &make_tool_call(&RunBackgroundAgentArgs {
                agent: "sub".into(),
                task: "code".into(),
                worktree: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(rx.recv().await.unwrap());
    let line = result.output.split('\n').next().unwrap();
    let id = line
        .strip_prefix("Background agent task started with ID: ")
        .unwrap()
        .to_owned();
    let result = h
        .handle_wait(
            &Context::background(),
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec![id],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let out = decode_wait_result(&result);
    assert!(out.all_done);
    assert_eq!(1, out.tasks.len());
    assert_eq!("/isolated", out.tasks[0].worktree);
    assert_eq!("worktree-isolated", out.tasks[0].branch);
    assert_eq!("base", out.tasks[0].base_commit);

    h.stop_all().await;
}

/// Go `TestStoppedTaskKeepsStatusWhenSetupReturnsError`.
#[tokio::test]
async fn stopped_task_keeps_status_when_setup_returns_error() {
    let entered = Arc::new(AtomicBool::new(false));
    let h = Arc::new(handler_with_runner(Arc::new(WaitRunner {
        inner: MockRunner::new(vec!["sub".into()]),
        run: {
            let entered = entered.clone();
            Arc::new(move |_ctx: &Context, _params: RunParams<TestSession>| {
                let cancel = _ctx.cancel.clone();
                let entered = entered.clone();
                Box::pin(async move {
                    entered.store(true, Ordering::SeqCst);
                    cancel.cancelled().await;
                    // Go: ctx.Err().Error() == "context canceled".
                    RunResult {
                        err_msg: "context canceled".into(),
                        ..Default::default()
                    }
                })
            })
        },
    })));
    // Go defer h.StopAll().
    let id = start_wait_task(&h, "setup").await;
    yield_until(|| entered.load(Ordering::SeqCst)).await;
    let result = h
        .handle_stop(
            &Context::background(),
            &make_tool_call(&StopBackgroundAgentArgs {
                task_id: id.clone(),
            }),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    let result = h
        .handle_wait(
            &Context::background(),
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec![id],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let joined = decode_wait_result(&result);
    assert!(joined.all_done);
    assert_eq!("stopped", joined.tasks[0].status);

    h.stop_all().await;
}

/// Go `TestWorktreeMetadataOwnsItsSnapshot`.
#[test]
fn worktree_metadata_owns_its_snapshot() {
    let task = Task::default();
    let mut source = Worktree {
        dir: PathBuf::from("initial"),
        ..worktree_empty()
    };
    task.set_worktree(&source);
    source.dir = PathBuf::from("mutated");
    assert_eq!(
        PathBuf::from("initial"),
        task.worktree_snapshot().unwrap().dir
    );
    let mut snapshot = task.worktree_snapshot().unwrap();
    snapshot.dir = PathBuf::from("also mutated");
    assert_eq!(
        PathBuf::from("initial"),
        task.worktree_snapshot().unwrap().dir
    );
}

/// Go `TestWorktreeWarningsVisibleAfterCompletion`.
#[test]
fn worktree_warnings_visible_after_completion() {
    let task = Task {
        id: "task".into(),
        ..Default::default()
    };
    *task.result.lock().unwrap() = "done".into();
    task.set_worktree(&Worktree {
        dir: PathBuf::from("checkout"),
        warnings: vec!["copy failed".into()],
        ..worktree_empty()
    });
    for status in [STATUS_RUNNING, STATUS_COMPLETED, STATUS_FAILED] {
        task.store_status(status);
        assert!(task
            .format_view(status, Duration::ZERO)
            .contains("Warning: copy failed"));
        assert_eq!(vec!["copy failed".to_owned()], task.wait_result().warnings);
    }
}

/// Go `TestWorktreeWarningBudgetInTaskMetadata`: a real git repository whose
/// worktree creation trips the .agentsignore/.worktreeinclude warning budget.
#[tokio::test]
async fn worktree_warning_budget_in_task_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let write = |name: &str, content: &str| {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    git(&["init"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "commit.gpgsign", "false"]);
    write(".gitignore", "protected/\n*.env\n");
    write("target", "target");
    if std::os::unix::fs::symlink("target", dir.join("link")).is_err() {
        // Go: t.Skipf("symlink: %v", err).
        eprintln!("symlink unsupported; skipping");
        return;
    }
    git(&["add", ".gitignore", "target", "link"]);
    git(&["commit", "-m", "base"]);
    git(&["branch", "base"]);
    std::fs::remove_file(dir.join("link")).unwrap();
    write(".gitignore", "protected/\n*.env\n*.key\n");
    write(".worktreeinclude", "protected/\n*.env\n*.key\n");
    write(".agentsignore", "protected/\nlink/hidden-name.env\n");
    write("link/hidden-name.env", "hidden-content");
    write("link/unprotected.env", "other");
    write("safe.env", "safe");
    for i in 0..100 {
        write(&format!("protected/hidden-{i:03}.env"), "secret");
        write(&format!("exposed-{i:03}.key"), "secret");
    }
    let root = tempfile::tempdir().unwrap();
    let wt = create_worktree(
        &Context::background(),
        dir,
        "metadata",
        CreateOptions::new()
            .with_root(&root.path().to_string_lossy())
            .with_base("base"),
    )
    .await
    .expect("worktree create");
    assert!(wt.dir.join("safe.env").exists());
    let h = new_test_handler();
    let task = insert_task(&h, "task", "sub", STATUS_COMPLETED);
    task.set_worktree(&wt);
    let view = h
        .handle_view(
            &Context::background(),
            &make_tool_call(&ViewBackgroundAgentArgs {
                task_id: "task".into(),
            }),
        )
        .await
        .unwrap();
    let list = h
        .handle_list(&Context::background(), &ToolCall::default())
        .await
        .unwrap();
    let wait = h
        .handle_wait(
            &Context::background(),
            &make_tool_call(&WaitBackgroundAgentsArgs {
                task_ids: vec!["task".into()],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    let joined = decode_wait_result(&wait);
    assert_eq!(wt.warnings, joined.tasks[0].warnings);
    for output in [view.output, list.output, wait.output] {
        assert!(output.contains("skipped 101 files protected by .agentsignore"));
        assert!(output.contains("additional warnings omitted"));
        assert!(!output.contains("hidden-name"));
        assert!(!output.contains("hidden-content"));
        assert!(output.len() < 12000);
    }
}

/// A `Worktree` with only the fields the metadata tests care about filled
/// in; `Worktree` has no `Default` in platform-ext.
fn worktree_empty() -> Worktree {
    Worktree {
        dir: PathBuf::new(),
        branch: String::new(),
        name: String::new(),
        source_dir: PathBuf::new(),
        base_commit: String::new(),
        warnings: vec![],
    }
}
