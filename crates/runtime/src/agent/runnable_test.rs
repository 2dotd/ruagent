//! Port of docker-agent `pkg/agent/runnable_test.go`.
//!
//! Go runs under `synctest`; the port pauses tokio's clock and gives the
//! scheduler a clock that follows tokio's virtual time. Adaptations: the
//! `code_mode` row is not ported (`codemode.Wrap` has no `ruagent-tools`
//! counterpart yet); the Rust scheduler recalls into the runtime handed over
//! with `set_runtime` rather than the per-call one, so the test installs the
//! recall runtime there and calls `create_schedule` directly instead of
//! through the tool handler.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::tools::{Capability, ToolRuntime};
use ruagent_core::{Context, Result};
use ruagent_tools::builtin::scheduler::{CreateScheduleArgs, SchedulerToolSet};
use ruagent_tools::named::with_name;
use ruagent_tools::start_coordinator::StartOutcomeKind;
use tokio::sync::mpsc;

use crate::agent::Agent;

/// Go `schedulerRecallRuntime`: supports recall only, forwarding prompts.
struct RecallRuntime {
    recalls: mpsc::Sender<String>,
}

#[async_trait]
impl ToolRuntime for RecallRuntime {
    async fn recall(&self, ctx: &Context, message: &str) -> Result<()> {
        tokio::select! {
            r = self.recalls.send(message.to_string()) => {
                r.map_err(|e| ruagent_core::Error::Other(anyhow::anyhow!(e.to_string())))
            }
            _ = ctx.cancelled() => Err(ruagent_core::Error::Cancelled),
        }
    }
    fn supports(&self, c: Capability) -> bool {
        c == Capability::Recall
    }
}

/// A wall clock that advances with tokio's paused clock.
fn virtual_clock() -> Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> {
    let base = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let start = tokio::time::Instant::now();
    Arc::new(move || base + chrono::Duration::from_std(start.elapsed()).unwrap())
}

/// Go `synctest.Sleep(time.Minute)` plus a small margin: with auto-advance a
/// wake-up landing exactly on the fire instant races the run task.
async fn sleep_minute() {
    tokio::time::sleep(Duration::from_secs(60) + Duration::from_millis(5)).await;
}

async fn agent_owns_scheduler_run(mode: &str) {
    let raw = SchedulerToolSet::with_clock(virtual_clock());
    let ts = with_name(raw.clone(), "scheduler");
    let a = match mode {
        "ordinary" => Agent::builder("root", "").with_tool_sets([ts]).build(),
        "additional" => {
            let a = Agent::new("root", "");
            a.add_tool_set(ts);
            a
        }
        _ => unreachable!(),
    };

    let ctx = Context::background().child();
    for outcome in a.start_tool_sets(&ctx, Duration::from_secs(1)) {
        assert_eq!(
            outcome.await.unwrap().kind,
            StartOutcomeKind::Ready,
            "{mode}"
        );
    }
    ctx.cancel.cancel();

    let (tx, mut rx) = mpsc::channel(2);
    let rt: Arc<dyn ToolRuntime> = Arc::new(RecallRuntime { recalls: tx });
    raw.set_runtime(Some(rt.clone()));
    let result = raw
        .create_schedule(
            &Context::background(),
            CreateScheduleArgs {
                prompt: "check build".into(),
                when: "every:1m".into(),
                name: String::new(),
            },
            rt.as_ref(),
        )
        .await;
    assert!(!result.is_error, "{mode}: {}", result.output);

    sleep_minute().await;
    let prompt = rx
        .try_recv()
        .unwrap_or_else(|_| panic!("{mode}: scheduler did not survive startup cancellation"));
    assert!(prompt.contains("check build"), "{mode}: {prompt}");

    // Go stops with the already-cancelled startup context: the uncontended
    // lifecycle lock still lets the stop through.
    a.stop_tool_sets(&ctx).await.unwrap();
    sleep_minute().await;
    assert!(rx.try_recv().is_err(), "{mode}: no recall after stop");
    a.stop_tool_sets(&Context::background()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn test_agent_owns_scheduler_run_ordinary() {
    agent_owns_scheduler_run("ordinary").await;
}

#[tokio::test(start_paused = true)]
async fn test_agent_owns_scheduler_run_additional() {
    agent_owns_scheduler_run("additional").await;
}
