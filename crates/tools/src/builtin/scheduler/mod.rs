//! Port of `pkg/tools/builtin/scheduler`: session-scoped reminders that
//! re-enter the conversation through the host's recall capability.
//!
//! Go's `ToolSet.Run` is a `tools.Runnable` owned by the caller (the runtime
//! spawns it); the wake channel becomes a [`tokio::sync::Notify`] whose single
//! stored permit matches Go's buffered `chan struct{}` of capacity 1.

use std::any::{Any, TypeId};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Capability, Tool, ToolAnnotations, ToolCallResult, ToolRuntime, ToolSet,
};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::capabilities::{Instructable, Runnable};
use crate::handler::{new_handler, new_runtime_handler};

mod schedule;
mod store;

pub use store::{Schedule, Scheduled, Store};

/// Go `ToolNameCreateSchedule`.
pub const TOOL_NAME_CREATE_SCHEDULE: &str = "create_schedule";
/// Go `ToolNameListSchedules`.
pub const TOOL_NAME_LIST_SCHEDULES: &str = "list_schedules";
/// Go `ToolNameCancelSchedule`.
pub const TOOL_NAME_CANCEL_SCHEDULE: &str = "cancel_schedule";

/// Go `category`.
const CATEGORY: &str = "scheduler";
/// Go `loopMaxWait`.
const LOOP_MAX_WAIT: Duration = Duration::from_secs(60);

/// Go `ToolSet.now`: swappable so tests can pin the clock.
type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Go `CreateScheduleArgs`.
#[derive(Deserialize)]
pub struct CreateScheduleArgs {
    pub prompt: String,
    pub when: String,
    #[serde(default)]
    pub name: String,
}

/// Go `ListSchedulesArgs`.
#[derive(Deserialize)]
pub struct ListSchedulesArgs {}

/// Go `CancelScheduleArgs`.
#[derive(Deserialize)]
pub struct CancelScheduleArgs {
    pub id: String,
}

/// Go `MustSchemaFor[CreateScheduleArgs]()`.
pub fn create_schedule_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "name": {
                "description": "Optional human-readable label for the schedule",
                "type": "string"
            },
            "prompt": {
                "description": "The instruction to deliver to the agent when the schedule fires",
                "type": "string"
            },
            "when": {
                "description": "When to fire: in:<dur> (e.g. in:10m), at:<RFC3339> (e.g. at:2026-07-14T09:00:00Z), every:<dur> (e.g. every:1h, minimum 1m), or one of minutely, hourly, daily, weekly",
                "type": "string"
            }
        },
        "required": ["prompt", "when"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[ListSchedulesArgs]()`.
pub fn list_schedules_schema() -> Value {
    json!({"additionalProperties": false, "type": "object"})
}

/// Go `MustSchemaFor[CancelScheduleArgs]()`.
pub fn cancel_schedule_schema() -> Value {
    json!({
        "additionalProperties": false,
        "properties": {
            "id": {
                "description": "The id of the schedule to cancel (from create_schedule or list_schedules)",
                "type": "string"
            }
        },
        "required": ["id"],
        "type": "object"
    })
}

/// Go `MustSchemaFor[string]()`, the output schema of all three tools.
pub fn string_schema() -> Value {
    json!({"type": "string"})
}

struct State {
    store: Arc<Store>,
    now: Clock,
    wake: Arc<Notify>,
    /// Go stores the *creating* `tools.Runtime` with each schedule and recalls
    /// to it later. A Rust handler only receives `&dyn ToolRuntime`, a borrow
    /// that cannot outlive the call, so the owner injects the session runtime
    /// with [`SchedulerToolSet::set_runtime`] and every schedule created while
    /// it is set records that owned handle.
    runtime: std::sync::RwLock<Option<Arc<dyn ToolRuntime>>>,
}

impl State {
    fn clock(&self) -> DateTime<Utc> {
        (self.now)()
    }

    /// Go `(*ToolSet).createSchedule`.
    async fn create_schedule(
        &self,
        args: &CreateScheduleArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        if args.prompt.trim().is_empty() {
            return ToolCallResult::error("Error: prompt is required.");
        }
        if !rt.supports(Capability::Recall) {
            return ToolCallResult::error(
                "Error: scheduling requires host recall support, which is unavailable in this session.",
            );
        }

        let sc = match self.store.add(
            &args.name,
            &args.prompt,
            &args.when,
            self.clock(),
            self.runtime(),
        ) {
            Ok(sc) => sc,
            Err(e) => return ToolCallResult::error(format!("Error: {e}")),
        };
        self.signal_wake();

        ToolCallResult::success(store::format_created(&sc))
    }

    /// Go `(*ToolSet).listSchedules`.
    fn list_schedules(&self) -> ToolCallResult {
        ToolCallResult::success(store::format_list(&self.store.list()))
    }

    /// Go `(*ToolSet).cancelSchedule`.
    fn cancel_schedule(&self, args: &CancelScheduleArgs) -> ToolCallResult {
        if self.store.cancel(&args.id) {
            return ToolCallResult::success(format!("Cancelled schedule {}.", args.id));
        }
        ToolCallResult::error(format!("Error: no schedule with id {}.", args.id))
    }

    /// Go `(*ToolSet).fireDue`.
    async fn fire_due(&self, ctx: &Context, now: DateTime<Utc>) {
        for sc in self.store.claim_due(now) {
            let result = match &sc.rt {
                Some(rt) => rt.recall(ctx, &store::format_fire(&sc.schedule)).await,
                // Go nil-dereferences here; the port reports the failure so a
                // schedule created without an injected runtime retries.
                None => Err(ruagent_core::Error::RecallNotSupported),
            };
            let ok = result.is_ok();
            self.store.finish_fire(&sc.schedule.id, now, ok);
            if let Err(e) = result {
                tracing::warn!(
                    schedule_id = %sc.schedule.id,
                    schedule_name = %sc.schedule.name,
                    error = %e,
                    "Failed to enqueue scheduled recall"
                );
            }
        }
    }

    /// Go `(*ToolSet).Run`: delivers due schedules until `ctx` is cancelled.
    /// The caller owns the run and must wait for it before starting another.
    async fn run(&self, ctx: Context) {
        while !ctx.is_cancelled() {
            let mut wait = LOOP_MAX_WAIT;
            if let Some(d) = self.store.until_next(self.clock()) {
                if d < wait {
                    wait = d;
                }
            }
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(wait) => {
                    if ctx.is_cancelled() {
                        return;
                    }
                    let now = self.clock();
                    self.fire_due(&ctx, now).await;
                }
            }
        }
    }

    /// Go `(*ToolSet).signalWake`: drops the signal when one is already queued.
    fn signal_wake(&self) {
        self.wake.notify_one();
    }

    fn runtime(&self) -> Option<Arc<dyn ToolRuntime>> {
        self.runtime.read().unwrap().clone()
    }

    fn set_runtime(&self, rt: Option<Arc<dyn ToolRuntime>>) {
        *self.runtime.write().unwrap() = rt;
    }
}

pub struct SchedulerToolSet {
    state: Arc<State>,
}

fn new_state(clock: Clock) -> Arc<State> {
    Arc::new(State {
        store: Store::new(),
        now: clock,
        wake: Arc::new(Notify::new()),
        runtime: std::sync::RwLock::new(None),
    })
}

impl SchedulerToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Self::with_clock(Arc::new(Utc::now))
    }

    /// Go `New` with an injected clock (Go tests assign `ts.now`).
    pub fn with_clock(clock: Clock) -> Arc<Self> {
        Arc::new(Self {
            state: new_state(clock),
        })
    }

    /// Go `CreateToolSet` (used by the tools registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }

    /// Port addition (no Go counterpart): the owner hands over the owned
    /// session runtime that fired schedules recall into. Go gets it per call;
    /// see [`State::runtime`]. `None` clears it.
    pub fn set_runtime(&self, rt: Option<Arc<dyn ToolRuntime>>) {
        self.state.set_runtime(rt);
    }

    /// Go `(*ToolSet).createSchedule`.
    pub async fn create_schedule(
        &self,
        _ctx: &Context,
        args: CreateScheduleArgs,
        rt: &dyn ToolRuntime,
    ) -> ToolCallResult {
        self.state.create_schedule(&args, rt).await
    }

    /// Go `(*ToolSet).listSchedules`.
    pub fn list_schedules(&self, _ctx: &Context, _args: ListSchedulesArgs) -> ToolCallResult {
        self.state.list_schedules()
    }

    /// Go `(*ToolSet).cancelSchedule`.
    pub fn cancel_schedule(&self, _ctx: &Context, args: CancelScheduleArgs) -> ToolCallResult {
        self.state.cancel_schedule(&args)
    }

    /// Go `(*ToolSet).fireDue`.
    pub async fn fire_due(&self, ctx: &Context, now: DateTime<Utc>) {
        self.state.fire_due(ctx, now).await
    }

    /// The store, for tests and for the runtime that owns [`Runnable::run`].
    pub fn store(&self) -> &Arc<Store> {
        &self.state.store
    }
}

impl Default for SchedulerToolSet {
    fn default() -> Self {
        Self {
            state: new_state(Arc::new(Utc::now)),
        }
    }
}

impl Instructable for SchedulerToolSet {
    /// Go `Instructions`.
    fn instructions(&self) -> String {
        r#"## Scheduler Tool

Use the scheduler to make something happen at a chosen time or on a repeating
cadence during this session.

- create_schedule(prompt, when, name?) registers a schedule. When it fires, its
  prompt is delivered back to you as a message and you carry out the action with
  your normal tools (shell, api, fetch, …).
- when accepts: in:<dur> (in:10m), at:<RFC3339> (at:2026-07-14T09:00:00Z),
  every:<dur> (every:1h), or minutely / hourly / daily / weekly.
- Recurring schedules must be at least 1m apart; each fire costs a turn, so
  prefer the longest cadence that still meets the need.
- list_schedules shows active schedules; cancel_schedule removes one by id.

Schedules only fire while this session is running and are not persisted across
restarts."#
            .to_string()
    }
}

#[async_trait]
impl Runnable for SchedulerToolSet {
    /// Go `(*ToolSet).Run`.
    async fn run(&self, ctx: Context) {
        self.state.run(ctx).await
    }
}

#[async_trait]
impl ToolSet for SchedulerToolSet {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        let create_state = self.state.clone();
        let create = new_runtime_handler(create_schedule_schema(), move |_ctx, args, rt| {
            let state = create_state.clone();
            Box::pin(async move { Ok(state.create_schedule(&args, rt).await) })
        });
        let list_state = self.state.clone();
        let list = new_handler(
            list_schedules_schema(),
            move |_ctx: Context, _: ListSchedulesArgs| {
                let state = list_state.clone();
                async move { Ok(state.list_schedules()) }
            },
        );
        let cancel_state = self.state.clone();
        let cancel = new_handler(
            cancel_schedule_schema(),
            move |_ctx: Context, args: CancelScheduleArgs| {
                let state = cancel_state.clone();
                async move { Ok(state.cancel_schedule(&args)) }
            },
        );

        Ok(vec![
            Tool {
                name: TOOL_NAME_CREATE_SCHEDULE.into(),
                category: CATEGORY.into(),
                description: "Schedule an instruction to be delivered back to you at a specific time or on a recurring interval. When it fires you receive the instruction and act on it with your normal tools.".into(),
                parameters: create_schedule_schema(),
                output_schema: string_schema(),
                handler: Some(create),
                annotations: ToolAnnotations {
                    title: "Create Schedule".into(),
                    ..Default::default()
                },
                add_description_parameter: true,
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_LIST_SCHEDULES.into(),
                category: CATEGORY.into(),
                description: "List all active schedules with their id, spec, and next fire time.".into(),
                parameters: list_schedules_schema(),
                output_schema: string_schema(),
                handler: Some(list),
                annotations: ToolAnnotations {
                    title: "List Schedules".into(),
                    read_only_hint: Some(true),
                    ..Default::default()
                },
                add_description_parameter: true,
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_CANCEL_SCHEDULE.into(),
                category: CATEGORY.into(),
                description: "Cancel a schedule by its id.".into(),
                parameters: cancel_schedule_schema(),
                output_schema: string_schema(),
                handler: Some(cancel),
                annotations: ToolAnnotations {
                    title: "Cancel Schedule".into(),
                    ..Default::default()
                },
                add_description_parameter: true,
                ..Default::default()
            },
        ])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Runnable, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "loop_tests.rs"]
mod loop_tests;
#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod scheduler_tests;

/// Go `testNow` (scheduler_test.go, reused by store_test.go).
#[cfg(test)]
pub(crate) fn test_now() -> chrono::DateTime<Utc> {
    chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 7, 13, 12, 0, 0).unwrap()
}
