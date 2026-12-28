//! Port of `pkg/tools/builtin/scheduler/loop_test.go`.
//!
//! Go drives these with `testing/synctest` (virtual time, advanced only by the
//! test). The port pauses tokio's clock and turns off auto-advance, so
//! [`tick`] is the exact analogue of `synctest.Sleep`: it moves virtual time
//! by the given amount and then lets every task whose deadline arrived run,
//! without the runtime jumping past the requested instant on its own.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::scheduler_tests::FakeRuntime;
use super::store::RECALL_RETRY_DELAY;
use super::*;
use crate::capabilities::Runnable;

/// A clock that starts at `base` and follows tokio's (virtual) monotonic
/// clock, so paused-clock tests see Go's `synctest` time.
fn virtual_clock(base: DateTime<Utc>) -> Clock {
    let start = tokio::time::Instant::now();
    Arc::new(move || {
        let elapsed = (tokio::time::Instant::now() - start).as_nanos() as u64;
        base + chrono::Duration::from_std(std::time::Duration::from_nanos(elapsed)).unwrap()
    })
}

fn base_now() -> DateTime<Utc> {
    test_now()
}

/// Go `synctest.Sleep(d)`: advance virtual time, then run the tasks whose
/// deadlines arrived.
///
/// Deviation: the steps below use millisecond margins instead of Go's 1 ns
/// ones. Tokio's paused clock auto-advances to the next deadline whenever the
/// runtime is idle, so a step that lands exactly on a fire instant races with
/// the run task; a margin keeps "nothing fires before the deadline" exact
/// without that race.
async fn tick(d: Duration) {
    tokio::time::sleep(d).await;
    // Enough yields for the run task to poll, recall and re-arm. Extra yields
    // cannot move the clock, so they cannot fire anything early.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Go `synctest.Wait()`: let the run task reach its first await.
async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// Starts `Runnable::run` on a task; the returned closure cancels its context
/// (Go's `stop()` also joins the task — with a paused clock the join is
/// implicit, the task's next poll observes the cancellation).
fn start_run(ts: Arc<SchedulerToolSet>) -> impl FnOnce() {
    let ctx = Context::background();
    let token = ctx.cancel.clone();
    tokio::spawn(async move {
        let ts: Arc<dyn Runnable> = ts;
        ts.run(ctx).await;
    });
    move || token.cancel()
}

async fn create(
    ts: &SchedulerToolSet,
    rt: &Arc<FakeRuntime>,
    prompt: &str,
    when: &str,
) -> ToolCallResult {
    ts.create_schedule(
        &Context::background(),
        CreateScheduleArgs {
            prompt: prompt.into(),
            when: when.into(),
            name: String::new(),
        },
        rt.as_ref(),
    )
    .await
}

/// Go `TestLoopFiresAtDeadline`.
#[tokio::test(start_paused = true)]
async fn test_loop_fires_at_deadline() {
    for when in ["in:1m", "every:1m"] {
        let ts = SchedulerToolSet::with_clock(virtual_clock(base_now()));
        let rt = Arc::new(FakeRuntime::recalling());
        ts.set_runtime(Some(rt.clone()));
        let res = create(&ts, &rt, "check build", when).await;
        assert!(!res.is_error, "{}", res.output);

        let stop = start_run(ts.clone());
        settle().await;

        tick(ms(59_999)).await;
        assert!(rt.messages().is_empty(), "{when}");
        tick(ms(2)).await;
        assert_eq!(rt.messages().len(), 1, "{when}");
        assert!(rt.messages()[0].contains("check build"), "{when}");

        tick(ms(59_998)).await;
        assert_eq!(rt.messages().len(), 1, "{when}");
        tick(ms(2)).await;
        if when == "every:1m" {
            assert_eq!(rt.messages().len(), 2, "{when}");
            assert_eq!(ts.store().list().len(), 1, "{when}");
        } else {
            assert_eq!(rt.messages().len(), 1, "{when}");
            assert!(ts.store().list().is_empty(), "{when}");
        }
        stop();
    }
}

/// Go `TestLoopWakesForEarlierSchedule`.
#[tokio::test(start_paused = true)]
async fn test_loop_wakes_for_earlier_schedule() {
    let ts = SchedulerToolSet::with_clock(virtual_clock(base_now()));
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));
    let res = create(&ts, &rt, "later", "in:1m").await;
    assert!(!res.is_error, "{}", res.output);
    let stop = start_run(ts.clone());
    settle().await;

    let res = create(&ts, &rt, "earlier", "in:10s").await;
    assert!(!res.is_error, "{}", res.output);

    tick(ms(9_999)).await;
    assert!(rt.messages().is_empty());
    tick(ms(2)).await;
    assert_eq!(rt.messages().len(), 1);
    assert!(rt.messages()[0].contains("earlier"));

    tick(Duration::from_secs(50)).await;
    assert_eq!(rt.messages().len(), 2);
    assert!(rt.messages()[1].contains("later"));
    assert!(ts.store().list().is_empty());
    stop();
}

/// Go `TestLoopRetriesFailedRecall`.
#[tokio::test(start_paused = true)]
async fn test_loop_retries_failed_recall() {
    let ts = SchedulerToolSet::with_clock(virtual_clock(base_now()));
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts = counter.clone();
    let rt = Arc::new(FakeRuntime {
        recall_enabled: true,
        recall_fn: Some(Arc::new(move || {
            let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Err(ruagent_core::Error::Other(anyhow::anyhow!(
                    "host unavailable"
                )))
            } else {
                Ok(())
            }
        })),
        ..Default::default()
    });
    let _ = counter;
    ts.set_runtime(Some(rt.clone()));
    let res = create(&ts, &rt, "retry", "in:10s").await;
    assert!(!res.is_error, "{}", res.output);
    let stop = start_run(ts.clone());

    tick(Duration::from_secs(10)).await;
    assert_eq!(rt.messages().len(), 1);
    assert_eq!(ts.store().list().len(), 1);
    tick(ms(59_999)).await;
    assert_eq!(rt.messages().len(), 1);
    tick(ms(2)).await;
    assert_eq!(rt.messages().len(), 2);
    assert!(ts.store().list().is_empty());

    tick(RECALL_RETRY_DELAY).await;
    assert_eq!(rt.messages().len(), 2);
    stop();
}

/// Go `TestLoopStopPreventsRecall`.
#[tokio::test(start_paused = true)]
async fn test_loop_stop_prevents_recall() {
    let ts = SchedulerToolSet::with_clock(virtual_clock(base_now()));
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));
    let res = create(&ts, &rt, "stopped", "in:10s").await;
    assert!(!res.is_error, "{}", res.output);
    let stop = start_run(ts.clone());
    settle().await;

    stop();
    tick(Duration::from_secs(60)).await;
    assert!(rt.messages().is_empty());
}

/// Go `TestRunCanceledBeforeStart`.
#[tokio::test(start_paused = true)]
async fn test_run_canceled_before_start() {
    let ts = SchedulerToolSet::with_clock(virtual_clock(base_now()));
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));
    let res = create(&ts, &rt, "stopped", "in:1s").await;
    assert!(!res.is_error, "{}", res.output);
    tick(Duration::from_secs(1)).await;

    let ctx = Context::background();
    ctx.cancel.cancel();
    ts.run(ctx).await;
    assert!(rt.messages().is_empty());
    assert_eq!(ts.store().list().len(), 1);
}
