//! Port of `pkg/tools/builtin/scheduler/scheduler_test.go`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Capability, NoopRuntime, ToolCallResult, ToolRuntime, ToolSet};
use ruagent_core::{Error, Result};
use tokio::sync::Notify;

use super::store::RECALL_RETRY_DELAY;
use super::*;
use crate::capabilities::{Runnable, Startable};
use crate::graph::as_;
use crate::startable::{StartableOpts, StartableToolSet};

/// Go `fakeRuntime`.
#[derive(Default)]
pub(super) struct FakeRuntime {
    pub(super) mu: Mutex<Inner>,
    pub(super) recall_enabled: bool,
    pub(super) recall_err: Option<String>,
    pub(super) recall_fn: Option<Arc<dyn Fn() -> Result<()> + Send + Sync>>,
    /// Go's fake blocks inside `Recall`. `on_start` fires once the recall is
    /// in flight, `gate` is awaited before the recall returns.
    pub(super) on_start: Option<Arc<Notify>>,
    pub(super) gate: Option<Arc<Notify>>,
}

#[derive(Default)]
pub(super) struct Inner {
    recalls: Vec<String>,
}

impl FakeRuntime {
    /// Go `&fakeRuntime{recall: true}`.
    pub(super) fn recalling() -> Self {
        Self {
            recall_enabled: true,
            ..Default::default()
        }
    }

    pub(super) fn messages(&self) -> Vec<String> {
        self.mu.lock().unwrap().recalls.clone()
    }
}

#[async_trait]
impl ToolRuntime for FakeRuntime {
    async fn recall(&self, _ctx: &Context, message: &str) -> Result<()> {
        self.mu.lock().unwrap().recalls.push(message.to_string());
        if let Some(n) = &self.on_start {
            n.notify_one();
        }
        if let Some(n) = &self.gate {
            n.notified().await;
        }
        if let Some(f) = &self.recall_fn {
            return f();
        }
        match &self.recall_err {
            Some(m) => Err(Error::Other(anyhow::anyhow!(m.clone()))),
            None => Ok(()),
        }
    }

    fn supports(&self, capability: Capability) -> bool {
        self.recall_enabled && capability == Capability::Recall
    }
}

/// Go `newTestToolSet`.
fn new_test_tool_set() -> Arc<SchedulerToolSet> {
    SchedulerToolSet::with_clock(Arc::new(test_now))
}

fn hours(n: i64) -> chrono::DateTime<Utc> {
    test_now() + chrono::Duration::hours(n)
}

fn minutes(n: i64) -> chrono::DateTime<Utc> {
    test_now() + chrono::Duration::minutes(n)
}

/// Go `TestCreateAndListSchedule`.
#[tokio::test]
async fn test_create_and_list_schedule() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::recalling());

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "check build".into(),
                when: "every:1h".into(),
                name: "ci".into(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!res.is_error, "{}", res.output);

    let list = ts.list_schedules(&Context::background(), ListSchedulesArgs {});
    assert!(list.output.contains("check build"));
    assert!(list.output.contains("ci"));
}

/// Go `TestCreateScheduleRequiresRecall`.
#[tokio::test]
async fn test_create_schedule_requires_recall() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::default());

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "x".into(),
                when: "hourly".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(res.is_error);
    assert!(res.output.to_lowercase().contains("recall"));
    assert!(ts.store().list().is_empty());
}

/// Go `TestCreateScheduleInvalidWhen`.
#[tokio::test]
async fn test_create_schedule_invalid_when() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::recalling());

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "x".into(),
                when: "whenever".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(res.is_error);
    assert!(ts.store().list().is_empty());
}

/// Go `TestCreateScheduleRequiresPrompt`.
#[tokio::test]
async fn test_create_schedule_requires_prompt() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::recalling());

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "   ".into(),
                when: "hourly".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(res.is_error);
}

/// Go `TestFireDueCallsRecall`.
#[tokio::test]
async fn test_fire_due_calls_recall() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "run backup".into(),
                when: "every:1h".into(),
                name: "bkp".into(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!res.is_error, "{}", res.output);

    ts.fire_due(&Context::background(), minutes(30)).await;
    assert!(rt.messages().is_empty());

    ts.fire_due(&Context::background(), hours(1)).await;
    let msgs = rt.messages();
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].contains("run backup"));
    assert!(msgs[0].contains("bkp"));
    assert_eq!(ts.store().list().len(), 1);
}

/// Go `TestFireDueRetriesOneShotAfterRecallError`.
#[tokio::test]
async fn test_fire_due_retries_one_shot_after_recall_error() {
    let ts = new_test_tool_set();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = attempts.clone();
    let rt = Arc::new(FakeRuntime {
        recall_fn: Some(Arc::new(move || {
            let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Err(Error::Other(anyhow::anyhow!("host went away")))
            } else {
                Ok(())
            }
        })),
        recall_enabled: true,
        ..Default::default()
    });
    ts.set_runtime(Some(rt.clone()));

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "do once".into(),
                when: "in:10m".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!res.is_error, "{}", res.output);

    let due_at = minutes(10);
    ts.fire_due(&Context::background(), due_at).await;
    assert_eq!(rt.messages().len(), 1);
    assert_eq!(ts.store().list().len(), 1);

    ts.fire_due(&Context::background(), due_at).await;
    assert_eq!(rt.messages().len(), 1, "in flight, so not claimed again");

    let retry_at = due_at + chrono::Duration::from_std(RECALL_RETRY_DELAY).unwrap();
    ts.fire_due(&Context::background(), retry_at).await;
    assert_eq!(rt.messages().len(), 2);
    assert!(ts.store().list().is_empty());
}

/// Go `TestCancelScheduleDuringRecallDoesNotRetry`.
#[tokio::test]
async fn test_cancel_schedule_during_recall_does_not_retry() {
    let ts = new_test_tool_set();
    let started = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let rt = Arc::new(FakeRuntime {
        on_start: Some(started.clone()),
        gate: Some(proceed.clone()),
        recall_err: Some("host went away".into()),
        recall_enabled: true,
        ..Default::default()
    });
    ts.set_runtime(Some(rt.clone()));

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "do once".into(),
                when: "in:10m".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!res.is_error, "{}", res.output);
    let id = ts.store().list()[0].id.clone();

    let ts2 = ts.clone();
    let done = tokio::spawn(async move {
        ts2.fire_due(&Context::background(), minutes(10)).await;
    });
    started.notified().await;

    let cres = ts.cancel_schedule(&Context::background(), CancelScheduleArgs { id });
    assert!(!cres.is_error);
    proceed.notify_one();
    done.await.unwrap();

    assert!(ts.store().list().is_empty());
    let retry_at = minutes(10) + chrono::Duration::from_std(RECALL_RETRY_DELAY).unwrap();
    ts.fire_due(&Context::background(), retry_at).await;
    assert_eq!(rt.messages().len(), 1);
}

/// Go `TestFireDueContinuesAfterRecallError`.
#[tokio::test]
async fn test_fire_due_continues_after_recall_error() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime {
        recall_err: Some("host went away".into()),
        recall_enabled: true,
        ..Default::default()
    });
    ts.set_runtime(Some(rt.clone()));

    for name in ["first", "second"] {
        let res = ts
            .create_schedule(
                &Context::background(),
                CreateScheduleArgs {
                    prompt: format!("do {name}"),
                    when: "every:1h".into(),
                    name: name.into(),
                },
                rt.as_ref(),
            )
            .await;
        assert!(!res.is_error, "{}", res.output);
    }

    ts.fire_due(&Context::background(), hours(1)).await;

    assert_eq!(rt.messages().len(), 2);
}

/// Go `TestFireDueRecallsEachScheduleToItsCreator`.
///
/// Go passes the creating runtime per call; the port injects it per schedule
/// with [`SchedulerToolSet::set_runtime`] (see the module docs), which keeps
/// the observable behaviour: each reminder goes back to its own creator.
#[tokio::test]
async fn test_fire_due_recalls_each_schedule_to_its_creator() {
    let ts = new_test_tool_set();
    let first = Arc::new(FakeRuntime::recalling());
    let second = Arc::new(FakeRuntime::recalling());

    for (name, rt) in [("first", first.clone()), ("second", second.clone())] {
        ts.set_runtime(Some(rt.clone()));
        let res = ts
            .create_schedule(
                &Context::background(),
                CreateScheduleArgs {
                    prompt: format!("do {name}"),
                    when: "in:10m".into(),
                    name: name.into(),
                },
                rt.as_ref(),
            )
            .await;
        assert!(!res.is_error, "{}", res.output);
    }

    ts.fire_due(&Context::background(), minutes(10)).await;

    assert_eq!(first.messages().len(), 1);
    assert!(first.messages()[0].contains("do first"));
    assert_eq!(second.messages().len(), 1);
    assert!(second.messages()[0].contains("do second"));
}

/// Go `TestCancelScheduleTool`.
#[tokio::test]
async fn test_cancel_schedule_tool() {
    let ts = new_test_tool_set();
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));

    let res = ts
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "x".into(),
                when: "hourly".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!res.is_error);
    let id = ts.store().list()[0].id.clone();

    let cres = ts.cancel_schedule(
        &Context::background(),
        CancelScheduleArgs { id: id.clone() },
    );
    assert!(!cres.is_error);
    assert!(ts.store().list().is_empty());

    let cres2 = ts.cancel_schedule(
        &Context::background(),
        CancelScheduleArgs { id: id.clone() },
    );
    assert!(cres2.is_error);
}

/// Go `TestToolSetImplementsInterfaces`.
#[tokio::test]
async fn test_toolset_implements_interfaces() {
    let ts: Arc<dyn ToolSet> = SchedulerToolSet::new();

    assert!(
        as_::<dyn Runnable>(&ts).is_some(),
        "must implement tools.Runnable"
    );
    assert!(
        as_::<dyn Startable>(&ts).is_none(),
        "Run must be owned by the caller"
    );
    assert!(
        as_::<dyn Instructable>(&ts).is_some(),
        "must implement tools.Instructable"
    );

    let toolz = ts.tools(&Context::background()).await.unwrap();
    assert_eq!(toolz.len(), 3);
}

/// Go `TestStartStopIsClean`.
#[tokio::test]
async fn test_start_stop_is_clean() {
    let ts = StartableToolSet::new(SchedulerToolSet::new(), StartableOpts::default());
    ts.start(&Context::background()).await.unwrap();
    ts.stop(&Context::background()).await.unwrap();
}

/// Go does not cover: the three tools' wire shape (descriptions, schemas,
/// annotations, the added `description` parameter).
#[tokio::test]
async fn tool_definitions_match_go() {
    let ts = SchedulerToolSet::new();
    let tools = ts.tools(&Context::background()).await.unwrap();

    assert_eq!(tools[0].name, "create_schedule");
    assert_eq!(tools[0].category, "scheduler");
    assert_eq!(tools[0].annotations.title, "Create Schedule");
    assert!(tools[0].add_description_parameter);
    assert_eq!(tools[0].parameters, create_schedule_schema());
    assert_eq!(tools[0].output_schema, string_schema());

    assert_eq!(tools[1].name, "list_schedules");
    assert_eq!(tools[1].annotations.title, "List Schedules");
    assert_eq!(tools[1].annotations.read_only_hint, Some(true));

    assert_eq!(tools[2].name, "cancel_schedule");
    assert_eq!(tools[2].annotations.title, "Cancel Schedule");

    // The handlers are wired: list/cancel need no runtime, create does.
    let listed = tools[1]
        .handler
        .as_ref()
        .unwrap()
        .call(
            &Context::background(),
            &ruagent_core::tools::ToolCall::function("1", "list_schedules", "{}"),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert_eq!(listed.output, "No active schedules.");

    let cancelled: ToolCallResult = tools[2]
        .handler
        .as_ref()
        .unwrap()
        .call(
            &Context::background(),
            &ruagent_core::tools::ToolCall::function("2", "cancel_schedule", r#"{"id":"nope"}"#),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(cancelled.is_error);
    assert_eq!(cancelled.output, "Error: no schedule with id nope.");
}
