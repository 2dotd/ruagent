//! Port of docker-agent `pkg/runtime/evaluator_usage.go`: paid evaluations
//! are accounted to the tool batch (or routing dispatch) that triggered
//! them, independently of the assessment's decision.
//!
//! Deviations:
//! - Budget admission/spend (`currentBudget().exceededFor`,
//!   `recordBudgetSpend`) is not ported — the seams on [`LocalRuntime`]
//!   never breach and no-op (docs/port/runtime.md).
//! - Go's usage observer is a synchronous callback; the Rust
//!   [`UsageObserver`](ruagent_platform::evaluator::UsageObserver) records
//!   are queued by the closure and drained by `evaluate` (the store writes
//!   are async there). Ordering, fail-closed semantics and the
//!   accounted-active elapsed computation are preserved.
//! - Go's client may return `(result, err)` together; the Rust
//!   `anyhow::Result` contract cannot, so the unobserved-fallback record
//!   only fires for `Ok` results.
//! - The accounting rides the context under a typed key
//!   ([`EvaluatorAccountingKey::attach`]); the tool-dispatch and routing
//!   lanes attach theirs when they port.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_core::chat::Usage as ChatUsage;
use ruagent_hooks::evaluator_handler::{
    DefaultAgent, EvaluatorLookup, EvaluatorOptions, new_evaluator_factory,
};
use ruagent_hooks::{HOOK_TYPE_EVALUATOR, Registry};
use ruagent_platform::evaluator::{
    Evaluator, EvaluatorResult, TerminalError, UsageObserver, UsageRecord, with_usage_observer,
};
use serde_json::Value;
use uuid::Uuid;

use super::event::{Event, EventSink};
use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::session::{Evaluation, SharedSession};
use crate::team::Team;

/// Go `evaluatorAccounting` belongs to a tool batch, never to a shared
/// provider client. Cloned into the request context by the dispatch lane
/// that triggers the guards.
pub(crate) struct EvaluatorAccounting {
    pub(crate) r: LocalRuntime,
    pub(crate) sess: SharedSession,
    pub(crate) a: Arc<Agent>,
    pub(crate) events: EventSink,
    /// Go `used` (tool_dispatch.go:88 reads it to decide whether the batch
    /// charged anything). Atomic: Go guards it with the same mutex that
    /// serializes `record`, but a bool store/load needs no critical section.
    used: AtomicBool,
    /// Go `mu`: keeps cumulative cost snapshots ordered when guards run
    /// concurrently. `tokio` (not `std`) so the guard is `Send` across the
    /// persist awaits inside [`EvaluatorAccounting::record`].
    mu: tokio::sync::Mutex<()>,
}

impl EvaluatorAccounting {
    /// Seam: the dispatch lanes construct accounting per tool batch.
    pub(crate) fn new(
        r: LocalRuntime,
        sess: SharedSession,
        a: Arc<Agent>,
        events: EventSink,
    ) -> Arc<Self> {
        Arc::new(Self {
            r,
            sess,
            a,
            events,
            used: AtomicBool::new(false),
            mu: tokio::sync::Mutex::new(()),
        })
    }

    /// Go `accounting.used = true` (evaluator_usage.go:41). Atomic: Go
    /// guards it with the same mutex that serializes `record`, but a bool
    /// store/load needs no critical section.
    ///
    /// Seam: consumed by the tool_dispatch lane when it ports
    /// (tool_dispatch.go:88); used by this module's tests today.
    #[allow(dead_code)]
    pub(crate) fn mark_used(&self) {
        self.used.store(true, Ordering::SeqCst);
    }

    /// Go `accounting.used` (tool_dispatch.go:88).
    pub(crate) fn used(&self) -> bool {
        self.used.load(Ordering::SeqCst)
    }

    /// Go `(*evaluatorAccounting).record` (evaluator_usage.go:77): validates
    /// the report, appends the immutable [`Evaluation`], persists, emits
    /// `evaluation_usage` + token-usage events and reports telemetry.
    /// Returns false when the report was invalid (the caller then fails
    /// closed with a terminal error).
    async fn record(
        &self,
        ctx: &Context,
        name: &str,
        mut record: UsageRecord,
        elapsed: Duration,
    ) -> bool {
        // Keep cumulative cost snapshots ordered when guards run concurrently.
        let _guard = self.mu.lock().await;

        let mut valid = true;
        if let Some(usage) = record.usage {
            if usage.input_tokens < 0
                || usage.output_tokens < 0
                || usage.input_tokens > i64::MAX - usage.output_tokens
            {
                record.usage = None;
                record.cost = None;
                valid = false;
            }
        }
        if let Some(cost) = record.cost {
            let total = self.sess.read().unwrap().total_cost();
            if cost < 0.0 || cost.is_nan() || cost.is_infinite() || (total + cost).is_infinite() {
                record.cost = None;
                valid = false;
            }
        }

        let sid = self.sess.read().unwrap().id.clone();
        let evaluation = Evaluation {
            id: Uuid::new_v4().to_string(),
            evaluator: name.to_string(),
            agent_name: self.a.name().to_string(),
            model: record.model.clone(),
            usage: record.usage.map(|u| ChatUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                ..Default::default()
            }),
            cost: record.cost,
            // Go: `ac.r.now().Format(time.RFC3339Nano)`.
            created_at: (self.r.inner.now)().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
        };
        self.sess.write().unwrap().add_evaluation(&evaluation);
        self.r.store_evaluation(&self.sess, &evaluation).await;
        self.events.emit(Event::evaluation_usage(
            &sid,
            self.a.name(),
            evaluation.clone(),
        ));
        if let Some(usage) = &evaluation.usage {
            let cost = evaluation.cost.unwrap_or(0.0);
            self.r.inner.telemetry.record_token_usage(
                ctx,
                &record.model,
                usage.input_tokens,
                usage.output_tokens,
                cost,
            );
        }
        self.r.record_budget_spend(
            &self.sess,
            &self.a,
            evaluation.usage.as_ref(),
            evaluation.cost,
            elapsed,
            &self.events,
            evaluation.cost.is_none(),
        );
        if evaluation.cost.is_none() {
            self.events.emit(Event::warning(
                &format!(
                    "Evaluator {name:?} spend is unknown; session cost is incomplete. \
                     Configure evaluator cost rates when pricing is missing; requests \
                     without reported usage cannot be priced."
                ),
                self.a.name(),
            ));
        }
        let context_limit = match self.r.effective_model_id(&self.a) {
            Some(id) => self.r.context_limit(ctx, &id).await,
            None => 0,
        };
        let mut usage = {
            let s = self.sess.read().unwrap();
            LocalRuntime::session_usage(
                &s,
                context_limit,
                self.a
                    .compaction_trigger()
                    .effective_fraction(context_limit),
            )
        };
        usage.snapshot_only = true;
        self.r.store_usage(&self.sess).await;
        self.events
            .emit(Event::token_usage(&sid, self.a.name(), usage));
        valid
    }
}

/// Go `evaluatorAccountingKey{}`: the typed context key carrying the
/// accounting into the evaluator client.
#[derive(Clone, Default)]
pub(crate) struct EvaluatorAccountingKey;

impl EvaluatorAccountingKey {
    /// Go `context.WithValue(ctx, evaluatorAccountingKey{}, accounting)`.
    pub(crate) fn attach(ctx: &Context, accounting: Arc<EvaluatorAccounting>) -> Context {
        ctx.with_value(accounting)
    }

    fn get(ctx: &Context) -> Option<Arc<EvaluatorAccounting>> {
        ctx.value::<Arc<EvaluatorAccounting>>().cloned()
    }
}

/// Go `accountedEvaluator`: wraps a bound client so each evaluation is
/// charged to the batch accounting when one rides on the context; without
/// accounting it is a pass-through.
pub(crate) struct AccountedEvaluator {
    client: Arc<dyn Evaluator>,
    name: String,
}

/// Queued observer reports plus the fail-closed state the Go closure keeps
/// in its captured variables.
#[derive(Default)]
struct ObserveState {
    /// Go `observed`: at least one report arrived through the observer.
    observed: bool,
    /// Go `accountedActive`: cumulative elapsed of already-accounted
    /// reports, keeping per-request elapsed ordered.
    accounted_active: Duration,
    /// `(record, active-at-observe)` pairs, drained by `evaluate`.
    records: Vec<(UsageRecord, Duration)>,
}

#[async_trait]
impl Evaluator for AccountedEvaluator {
    async fn evaluate(&self, ctx: &Context, state: Value) -> anyhow::Result<EvaluatorResult> {
        let Some(accounting) = EvaluatorAccountingKey::get(ctx) else {
            return self.client.evaluate(ctx, state).await;
        };
        accounting.mark_used();
        if ctx.is_cancelled() {
            return Err(anyhow::anyhow!("context canceled"));
        }
        if let Some(breach) = accounting.r.budget_exceeded_for(accounting.a.name()) {
            return Err(TerminalError(anyhow::anyhow!(breach)).into());
        }

        // Go `started := accounting.r.now()`: the injected clock, not a
        // monotonic instant — tests drive elapsed through it.
        let clock = accounting.r.inner.now.clone();
        let started = (accounting.r.inner.now)();
        let observe_state = Arc::new(Mutex::new(ObserveState::default()));
        let observe: UsageObserver = {
            let observe_state = observe_state.clone();
            let clock = clock.clone();
            Arc::new(move |record: UsageRecord| {
                let mut g = observe_state.lock().unwrap();
                g.observed = true;
                // active = max(now - started, accountedActive), Go:
                // `observe` under `observerMu`. The drain below replays the
                // cumulative ordering; `record` itself is async, so the
                // report is queued instead of recorded inline.
                let active = ((clock)() - started).to_std().unwrap_or(Duration::ZERO);
                g.records.push((record, active));
            })
        };

        let outcome = self
            .client
            .evaluate(&with_usage_observer(ctx, Some(observe)), state)
            .await;

        // Drain outside the state guard: `record` awaits, and a std
        // MutexGuard held across an await would make the future !Send.
        let (records, mut accounted_active) = {
            let mut g = observe_state.lock().unwrap();
            if !g.observed {
                // Custom evaluators may only implement the original Result
                // API. Deviation: only for `Ok` — the Rust result contract
                // cannot carry a result alongside an error the way Go can.
                if let Ok(result) = &outcome {
                    let mut record = UsageRecord {
                        model: result.model.clone(),
                        usage: None,
                        cost: result.cost,
                    };
                    if result.usage.input_tokens != 0
                        || result.usage.output_tokens != 0
                        || result.cost.is_some()
                    {
                        record.usage = Some(result.usage);
                    }
                    let active = ((clock)() - started).to_std().unwrap_or(Duration::ZERO);
                    g.records.push((record, active));
                }
            }
            (std::mem::take(&mut g.records), g.accounted_active)
        };
        let mut invalid = false;
        for (record, active) in records {
            let active = active.max(accounted_active);
            let elapsed = active - accounted_active;
            accounted_active = active;
            if !accounting.record(ctx, &self.name, record, elapsed).await {
                invalid = true;
            }
        }

        if invalid {
            return Err(
                TerminalError(anyhow::anyhow!("evaluator reported invalid accounting")).into(),
            );
        }
        if let Some(breach) = accounting.r.budget_exceeded_for(accounting.a.name()) {
            return Err(TerminalError(anyhow::anyhow!(breach)).into());
        }
        outcome
    }
}

/// Go `RegisterModelHook`-adjacent registration in `NewLocalRuntime`
/// (runtime.go:853): the `evaluator` hook factory resolving
/// `(agent, name)` against the agent scope first (bound agents only) and
/// the team scope otherwise, wrapping hits in the accounted evaluator.
pub fn register_evaluator_hook(registry: &Registry, team: &Team) {
    let lookup: EvaluatorLookup = {
        let team = team.clone();
        Arc::new(move |agent_name: &str, name: &str| {
            let Ok(a) = team.agent(agent_name) else {
                return None;
            };
            let client = if a.has_evaluator_scope() {
                a.evaluator(name)
            } else {
                team.evaluator(name)
            };
            let client = client?;
            Some(Arc::new(AccountedEvaluator {
                client,
                name: name.to_string(),
            }) as Arc<dyn Evaluator>)
        })
    };
    // Go `routingDefaultAgent` (routing.go:407): the agent's configured
    // fallback route, "" when the agent is unknown.
    let default_agent: DefaultAgent = {
        let team = team.clone();
        Arc::new(move |agent_name: &str| {
            team.agent(agent_name)
                .map(|a| a.routing().default_agent)
                .unwrap_or_default()
        })
    };
    registry.register(
        HOOK_TYPE_EVALUATOR,
        new_evaluator_factory(
            Some(lookup),
            EvaluatorOptions::default().with_routing_defaults(default_agent),
        ),
    );
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use ruagent_config::latest::{
        BudgetConfig, EvaluatorPolicy, HookDefinition, HookDefinitions, HookMatcherConfig,
        HookMatcherConfigs, HooksConfig,
    };
    use ruagent_core::Context;
    use ruagent_hooks::Registry;
    use ruagent_platform::evaluator::{
        Evaluator, EvaluatorResult, Usage as EvalUsage, UsageRecord, is_terminal, observe_usage,
    };
    use serde_json::{Value, json};

    use super::super::event::{Event, EventSink};
    use super::super::hooks::{self, Decision, HookDispatcher};
    use super::super::hooks_executor::HooksExecutors;
    use super::super::local::{LocalRuntime, Telemetry};
    use super::*;
    use crate::agent::Agent;
    use crate::session::Session;
    use crate::session::store::{SqliteSessionStore, Store};
    use crate::team::Team;
    use crate::testutil::FakeProvider;

    fn bool_result(probability: Option<f64>) -> EvaluatorResult {
        EvaluatorResult {
            r#type: "boolean".into(),
            probability,
            ..Default::default()
        }
    }

    fn evaluation_items(sess: &SharedSession) -> Vec<Evaluation> {
        sess.read()
            .unwrap()
            .messages
            .iter()
            .filter_map(|i| i.evaluation.clone())
            .collect()
    }

    fn tool_guard_hooks(policy: EvaluatorPolicy, on_error: &str) -> HooksConfig {
        HooksConfig {
            tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
                matcher: String::new(),
                hooks: HookDefinitions(vec![HookDefinition {
                    r#type: "evaluator".into(),
                    evaluator: "safety".into(),
                    on_error: on_error.into(),
                    evaluator_policy: Some(policy),
                    ..Default::default()
                }]),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }

    /// Go `runtimeEvaluatorFunc`: counts calls, answers with a fixed
    /// boolean probability.
    struct CountingEvaluator {
        prob: f64,
        calls: Arc<AtomicI64>,
    }

    #[async_trait]
    impl Evaluator for CountingEvaluator {
        async fn evaluate(&self, _ctx: &Context, _state: Value) -> anyhow::Result<EvaluatorResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(bool_result(Some(self.prob)))
        }
    }

    #[derive(Default)]
    struct RecordingTelemetry {
        token_usages: Mutex<Vec<(i64, i64, f64)>>,
    }

    impl Telemetry for RecordingTelemetry {
        fn record_token_usage(
            &self,
            _ctx: &Context,
            _model: &str,
            input: i64,
            output: i64,
            cost: f64,
        ) {
            self.token_usages
                .lock()
                .unwrap()
                .push((input, output, cost));
        }
    }

    /// Go `TestEvaluatorHookTeamFallbackOnlyForUnboundAgents`: only agents
    /// without a bound evaluator scope fall back to the team scope.
    #[tokio::test]
    async fn test_evaluator_hook_team_fallback_only_for_unbound_agents() {
        for scope in ["unbound", "nil", "empty", "other evaluator", "scoped"] {
            let team_calls = Arc::new(AtomicI64::new(0));
            let scoped_calls = Arc::new(AtomicI64::new(0));
            let team_client: Arc<dyn Evaluator> = Arc::new(CountingEvaluator {
                prob: 1.0,
                calls: team_calls.clone(),
            });
            let scoped_client: Arc<dyn Evaluator> = Arc::new(CountingEvaluator {
                prob: 0.0,
                calls: scoped_calls.clone(),
            });
            let mut builder = Agent::builder("root", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(tool_guard_hooks(
                    EvaluatorPolicy {
                        decisions: BTreeMap::from([
                            ("true".to_string(), "allow".to_string()),
                            ("false".to_string(), "deny".to_string()),
                        ]),
                        min_probability: 0.9,
                        fallback: "ask".into(),
                    },
                    "ignore",
                ));
            // Go mutates the source map after binding in the "scoped" case;
            // Rust's `with_evaluators` takes ownership, so the snapshot is
            // intrinsic and the mutation is unrepresentable.
            match scope {
                // Go `WithEvaluators(nil)` binds an empty scope.
                "nil" | "empty" => {
                    builder = builder.with_evaluators(HashMap::new());
                }
                "other evaluator" => {
                    builder = builder.with_evaluators(HashMap::from([(
                        "other".to_string(),
                        scoped_client.clone() as Arc<dyn Evaluator>,
                    )]));
                }
                "scoped" => {
                    builder = builder.with_evaluators(HashMap::from([(
                        "safety".to_string(),
                        scoped_client.clone() as Arc<dyn Evaluator>,
                    )]));
                }
                _ => {}
            }
            let root = builder.build();
            assert_eq!(scope != "unbound", root.has_evaluator_scope());
            let team = Team::new(vec![root.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), team_client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let rt = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_session_compaction(false)
                .build()
                .unwrap();

            let res = rt
                .dispatch_hook(
                    &Context::background(),
                    &root,
                    hooks::EVENT_TOOL_GUARD,
                    hooks::Input {
                        tool_name: "the_tool".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            match scope {
                "unbound" => {
                    assert!(res.allowed);
                    assert_eq!(res.decision, Decision::Allow);
                    assert_eq!(team_calls.load(Ordering::SeqCst), 1);
                    assert_eq!(scoped_calls.load(Ordering::SeqCst), 0);
                }
                "scoped" => {
                    assert!(!res.allowed);
                    assert_eq!(res.decision, Decision::Deny);
                    assert_eq!(team_calls.load(Ordering::SeqCst), 0);
                    assert_eq!(scoped_calls.load(Ordering::SeqCst), 1);
                }
                _ => {
                    assert!(!res.allowed);
                    assert_eq!(res.exit_code, -1);
                    assert!(
                        res.message
                            .contains("unknown evaluator \"safety\" for agent \"root\""),
                        "{}",
                        res.message
                    );
                    assert_eq!(team_calls.load(Ordering::SeqCst), 0);
                    assert_eq!(scoped_calls.load(Ordering::SeqCst), 0);
                }
            }
        }
    }

    /// Go `TestEvaluatorAccountingPersistsAfterCancellation`: the store
    /// write is bounded and not cancelled with the run, so a stopped run
    /// keeps what it did.
    #[tokio::test]
    async fn test_evaluator_accounting_persists_after_cancellation() {
        let store: Arc<dyn Store> = Arc::new(SqliteSessionStore::in_memory().unwrap());
        let mut sess = Session::new();
        sess.set_usage(12, 3);
        let sess = sess.shared();
        let snap = sess.read().unwrap().clone();
        store.add_session(&snap).await.unwrap();
        let rt = LocalRuntime::builder(Team::new(vec![
            Agent::builder("root", "")
                .with_model(FakeProvider::new("test/model"))
                .build(),
        ]))
        .with_session_store(store.clone())
        .build()
        .unwrap();

        let ctx = Context::background();
        ctx.cancel.cancel();
        let e = Evaluation {
            id: "request".into(),
            model: "jev".into(),
            cost: Some(0.1),
            ..Default::default()
        };
        sess.write().unwrap().add_evaluation(&e);
        rt.store_evaluation(&sess, &e).await;
        rt.store_usage(&sess).await;

        let sid = sess.read().unwrap().id.clone();
        let got = store.get_session(&sid).await.unwrap();
        let items: Vec<&Evaluation> = got
            .messages
            .iter()
            .filter_map(|i| i.evaluation.as_ref())
            .collect();
        assert_eq!(items.len(), 1);
        assert!((got.total_cost() - 0.1).abs() < 1e-12);
        let summaries = store.get_session_summaries().await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert!((summaries[0].cost - 0.1).abs() < 1e-12);
    }

    /// Two `f64::MAX` reports: the first is charged, the second would push
    /// the total past `f64::MAX` and is dropped; the evaluation fails
    /// closed with a terminal error.
    #[tokio::test]
    async fn test_evaluator_rejects_overflowing_cost_total() {
        struct OverflowingClient;

        #[async_trait]
        impl Evaluator for OverflowingClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                for _ in 0..2 {
                    observe_usage(
                        ctx,
                        &UsageRecord {
                            model: "custom".into(),
                            usage: Some(EvalUsage {
                                input_tokens: 1,
                                output_tokens: 0,
                            }),
                            cost: Some(f64::MAX),
                        },
                    );
                }
                Ok(bool_result(Some(1.0)))
            }
        }

        let root = Agent::builder("root", "")
            .with_model(FakeProvider::new("test/model"))
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![root.clone()]))
            .build()
            .unwrap();
        let sess = Session::new().shared();
        let (sink, mut rx) = EventSink::channel();
        let accounting = EvaluatorAccounting::new(rt, sess.clone(), root.clone(), sink);
        let ctx = EvaluatorAccountingKey::attach(&Context::background(), accounting);
        let wrapper = AccountedEvaluator {
            client: Arc::new(OverflowingClient),
            name: "overflow".into(),
        };

        let err = wrapper.evaluate(&ctx, json!("state")).await.unwrap_err();
        assert!(err.to_string().contains("invalid accounting"), "{err}");
        assert!(is_terminal(&err));

        let records = evaluation_items(&sess);
        assert_eq!(records.len(), 2);
        assert!(records[0].cost.is_some());
        assert!(records[1].cost.is_none());
        assert_eq!(sess.read().unwrap().total_cost(), f64::MAX);
        // Accounting events must be JSON/SSE-safe.
        while let Ok(ev) = rx.try_recv() {
            serde_json::to_string(&ev).unwrap();
        }
    }

    /// 20 concurrent observers on one request: every report is accounted,
    /// none is lost to the race.
    #[tokio::test]
    async fn test_evaluator_concurrent_request_observers() {
        struct FanoutClient;

        #[async_trait]
        impl Evaluator for FanoutClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                let mut set = tokio::task::JoinSet::new();
                for _ in 0..20 {
                    let ctx = ctx.clone();
                    set.spawn(async move {
                        observe_usage(
                            &ctx,
                            &UsageRecord {
                                model: "custom".into(),
                                usage: Some(EvalUsage {
                                    input_tokens: 1,
                                    output_tokens: 0,
                                }),
                                cost: Some(0.01),
                            },
                        );
                    });
                }
                while let Some(joined) = set.join_next().await {
                    joined.unwrap();
                }
                Ok(bool_result(Some(1.0)))
            }
        }

        let root = Agent::builder("root", "")
            .with_model(FakeProvider::new("test/model"))
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![root.clone()]))
            .build()
            .unwrap();
        let sess = Session::new().shared();
        let (sink, _rx) = EventSink::channel();
        let accounting = EvaluatorAccounting::new(rt, sess.clone(), root.clone(), sink);
        let ctx = EvaluatorAccountingKey::attach(&Context::background(), accounting);
        let wrapper = AccountedEvaluator {
            client: Arc::new(FanoutClient),
            name: "parallel".into(),
        };

        let result = wrapper.evaluate(&ctx, json!("state")).await.unwrap();
        assert_eq!(result.probability, Some(1.0));
        assert_eq!(evaluation_items(&sess).len(), 20);
        let total = sess.read().unwrap().total_cost();
        assert!((total - 0.2).abs() < 1e-12, "{total}");
    }

    /// 10 sessions × 5 concurrent calls: per-session records and costs are
    /// isolated, and each session's TokenUsage costs are non-decreasing.
    #[tokio::test]
    async fn test_evaluator_usage_concurrent_sessions() {
        struct TokenClient;

        #[async_trait]
        impl Evaluator for TokenClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                let tokens = state.as_i64().unwrap();
                observe_usage(
                    ctx,
                    &UsageRecord {
                        model: "jev".into(),
                        usage: Some(EvalUsage {
                            input_tokens: tokens,
                            output_tokens: 0,
                        }),
                        cost: Some(tokens as f64 / 1e6),
                    },
                );
                Ok(bool_result(Some(1.0)))
            }
        }

        let root = Agent::builder("root", "")
            .with_model(FakeProvider::new("test/model"))
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![root.clone()]))
            .build()
            .unwrap();
        let wrapper = Arc::new(AccountedEvaluator {
            client: Arc::new(TokenClient),
            name: "safety".into(),
        });

        let mut sessions = tokio::task::JoinSet::new();
        for i in 0..10i64 {
            let (rt, root, wrapper) = (rt.clone(), root.clone(), wrapper.clone());
            sessions.spawn(async move {
                let sess = Session::new().shared();
                let (sink, mut rx) = EventSink::channel();
                let accounting = EvaluatorAccounting::new(rt, sess.clone(), root, sink);
                let ctx = EvaluatorAccountingKey::attach(&Context::background(), accounting);
                let mut calls = tokio::task::JoinSet::new();
                for _ in 0..5 {
                    let ctx = ctx.clone();
                    let wrapper = wrapper.clone();
                    calls.spawn(async move {
                        wrapper.evaluate(&ctx, json!(i + 1)).await.unwrap();
                    });
                }
                while let Some(joined) = calls.join_next().await {
                    joined.unwrap();
                }
                assert_eq!(evaluation_items(&sess).len(), 5);
                let total = sess.read().unwrap().total_cost();
                assert!(
                    (total - 5.0 * (i + 1) as f64 / 1e6).abs() < 1e-12,
                    "{total}"
                );
                let mut last = 0.0;
                while let Ok(ev) = rx.try_recv() {
                    if let Event::TokenUsage { usage, .. } = ev {
                        assert!(usage.cost >= last);
                        last = usage.cost;
                    }
                }
            });
        }
        while let Some(joined) = sessions.join_next().await {
            joined.unwrap();
        }
    }

    /// Go `TestEvaluatorUsageAccounting`, adapted: the HTTP typesafe
    /// provider is replaced by a fake evaluator reporting the same usage
    /// records (provider pricing/transport is covered by
    /// `crates/model/src/evaluator/provider/tests/`). The budget-snapshot
    /// loop is dropped — budgets are not ported.
    #[tokio::test]
    async fn test_evaluator_usage_accounting() {
        struct ObservingClient {
            usage: Option<(i64, i64)>,
            cost: Option<f64>,
            invalid_answer: bool,
        }

        #[async_trait]
        impl Evaluator for ObservingClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                observe_usage(
                    ctx,
                    &UsageRecord {
                        model: "resolved".into(),
                        usage: self.usage.map(|(i, o)| EvalUsage {
                            input_tokens: i,
                            output_tokens: o,
                        }),
                        cost: self.cost,
                    },
                );
                if self.invalid_answer {
                    // No probability: the guard rejects the answer but the
                    // usage is still accounted.
                    Ok(bool_result(None))
                } else {
                    Ok(EvaluatorResult {
                        model: "resolved".into(),
                        ..bool_result(Some(1.0))
                    })
                }
            }
        }

        struct Row {
            name: &'static str,
            decision: &'static str,
            usage: Option<(i64, i64)>,
            cost: Option<f64>,
            invalid_answer: bool,
            want_cost: Option<f64>,
            want_tokens: i64,
            want_error: bool,
        }
        let priced = || Some((12, 3));
        let rows = [
            Row {
                name: "allow",
                decision: "allow",
                usage: priced(),
                cost: Some(18e-6),
                invalid_answer: false,
                want_cost: Some(18e-6),
                want_tokens: 15,
                want_error: false,
            },
            Row {
                name: "ask",
                decision: "ask",
                usage: priced(),
                cost: Some(18e-6),
                invalid_answer: false,
                want_cost: Some(18e-6),
                want_tokens: 15,
                want_error: false,
            },
            Row {
                name: "deny",
                decision: "deny",
                usage: priced(),
                cost: Some(18e-6),
                invalid_answer: false,
                want_cost: Some(18e-6),
                want_tokens: 15,
                want_error: false,
            },
            Row {
                name: "invalid answer retains usage",
                decision: "allow",
                usage: priced(),
                cost: Some(18e-6),
                invalid_answer: true,
                want_cost: Some(18e-6),
                want_tokens: 15,
                want_error: true,
            },
            Row {
                name: "unknown price",
                decision: "allow",
                usage: priced(),
                cost: None,
                invalid_answer: false,
                want_cost: None,
                want_tokens: 15,
                want_error: false,
            },
            Row {
                name: "free",
                decision: "allow",
                usage: priced(),
                cost: Some(0.0),
                invalid_answer: false,
                want_cost: Some(0.0),
                want_tokens: 15,
                want_error: false,
            },
            Row {
                name: "missing usage",
                decision: "allow",
                usage: None,
                cost: None,
                invalid_answer: false,
                want_cost: None,
                want_tokens: 0,
                want_error: false,
            },
            Row {
                name: "explicit zero",
                decision: "allow",
                usage: Some((0, 0)),
                cost: Some(0.0),
                invalid_answer: false,
                want_cost: Some(0.0),
                want_tokens: 0,
                want_error: false,
            },
        ];
        for row in rows {
            let client: Arc<dyn Evaluator> = Arc::new(ObservingClient {
                usage: row.usage,
                cost: row.cost,
                invalid_answer: row.invalid_answer,
            });
            let root = Agent::builder("root", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(tool_guard_hooks(
                    EvaluatorPolicy {
                        decisions: BTreeMap::from([("true".to_string(), row.decision.to_string())]),
                        min_probability: 0.9,
                        fallback: "deny".into(),
                    },
                    "",
                ))
                .build();
            let team = Team::new(vec![root.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let telemetry = Arc::new(RecordingTelemetry::default());
            let rt = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_telemetry(telemetry.clone())
                .with_session_compaction(false)
                .build()
                .unwrap();

            let mut sess = Session::new();
            sess.set_usage(50, 5);
            let sess = sess.shared();
            let (sink, mut rx) = EventSink::channel();
            let accounting = EvaluatorAccounting::new(rt.clone(), sess.clone(), root.clone(), sink);
            let ctx = EvaluatorAccountingKey::attach(&Context::background(), accounting);

            // Hoisted: a read guard built inside the `Input` argument would
            // live until the end of the statement — across the `.await` —
            // and deadlock `record`'s session write.
            let session_id = sess.read().unwrap().id.clone();
            let res = rt
                .dispatch_hook(
                    &ctx,
                    &root,
                    hooks::EVENT_TOOL_GUARD,
                    hooks::Input {
                        session_id,
                        tool_name: "shell".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(row.want_error, res.exit_code != 0, "{}", res.message);

            let records = evaluation_items(&sess);
            assert_eq!(records.len(), 1, "{}", row.name);
            let record = &records[0];
            assert_eq!(record.agent_name, "root");
            assert_eq!(record.evaluator, "safety");
            assert_eq!(record.model, "resolved");
            assert!(!record.id.is_empty());
            match (record.cost, row.want_cost) {
                (Some(got), Some(want)) => assert!((got - want).abs() < 1e-12, "{got} != {want}"),
                (None, None) => {}
                (got, want) => panic!("cost mismatch: {got:?} != {want:?}"),
            }
            let (input, output) = sess.read().unwrap().usage();
            assert_eq!((input, output), (50, 5));
            let total = sess.read().unwrap().total_cost();
            assert!(
                (total - row.want_cost.unwrap_or(0.0)).abs() < 1e-12,
                "{total}"
            );

            let mut usage: Option<super::super::event::Usage> = None;
            let mut evaluation_events = 0;
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    Event::TokenUsage { usage: u, .. } => usage = Some(u),
                    Event::EvaluationUsage { .. } => evaluation_events += 1,
                    _ => {}
                }
            }
            assert_eq!(evaluation_events, 1, "{}", row.name);
            let usage = usage.unwrap_or_else(|| panic!("missing token usage, {}", row.name));
            assert_eq!(usage.context_length, 55);
            assert!((usage.cost - row.want_cost.unwrap_or(0.0)).abs() < 1e-12);
            assert!(usage.last_message.is_none());
            assert!(usage.snapshot_only);
            if record.usage.is_some() {
                let recorded = telemetry.token_usages.lock().unwrap().clone();
                assert_eq!(recorded.len(), 1, "{}", row.name);
                assert_eq!(recorded[0].0 + recorded[0].1, row.want_tokens);
            }
        }
    }

    /// Go `TestEvaluatorSharedSessionCostOverflow` minus the budget-snapshot
    /// assertions (budgets not ported): clamped cost arithmetic across
    /// embedded sub-sessions, JSON safety and the SQLite round trip.
    #[tokio::test]
    async fn test_shared_session_cost_overflow_clamps() {
        struct HugeClient;

        #[async_trait]
        impl Evaluator for HugeClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                observe_usage(
                    ctx,
                    &UsageRecord {
                        model: "custom".into(),
                        usage: Some(EvalUsage {
                            input_tokens: 1,
                            output_tokens: 0,
                        }),
                        cost: Some(f64::MAX),
                    },
                );
                Ok(bool_result(Some(1.0)))
            }
        }

        let root = Agent::builder("root", "")
            .with_model(FakeProvider::new("test/model"))
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![root.clone()]))
            .build()
            .unwrap();
        let wrapper = Arc::new(AccountedEvaluator {
            client: Arc::new(HugeClient),
            name: "huge".into(),
        });
        let parent = Session::new().shared();

        let mut children = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let (rt, root, wrapper) = (rt.clone(), root.clone(), wrapper.clone());
            children.spawn(async move {
                let child = Session::new();
                let child = child.shared();
                let (sink, _rx) = EventSink::channel();
                let accounting = EvaluatorAccounting::new(rt, child.clone(), root, sink);
                let ctx = EvaluatorAccountingKey::attach(&Context::background(), accounting);
                wrapper.evaluate(&ctx, json!("state")).await.unwrap();
                let out = child.read().unwrap().clone();
                out
            });
        }
        // Join first: the parent write guard must not span an await
        // (clippy::await_holding_lock — and the guard-across-await trap
        // this module already hit once in the usage-accounting test).
        let mut child_sessions = Vec::new();
        while let Some(joined) = children.join_next().await {
            child_sessions.push(joined.unwrap());
        }
        let parent_snap = {
            let mut parent = parent.write().unwrap();
            for child in child_sessions {
                parent.add_sub_session(child);
            }
            parent.add_evaluation(&Evaluation {
                id: "parent".into(),
                cost: Some(f64::MAX),
                ..Default::default()
            });
            assert_eq!(parent.total_cost(), f64::MAX);
            assert_eq!(parent.own_cost(), f64::MAX);
            assert_eq!(parent.embedded_sub_session_cost(), f64::MAX);
            serde_json::to_string(&LocalRuntime::session_usage(&parent, 1000, 0.0)).unwrap();
            serde_json::to_string(&*parent).unwrap();
            parent.clone()
        };
        let parent_id = parent_snap.id.clone();

        let store = SqliteSessionStore::in_memory().unwrap();
        store.add_session(&parent_snap).await.unwrap();
        let loaded = store.get_session(&parent_id).await.unwrap();
        assert_eq!(loaded.total_cost(), f64::MAX);
        serde_json::to_string(&loaded).unwrap();
    }

    // Deferred Go tests (ledger — docs/port/runtime.md). Names mirror
    // evaluator_hook_test.go / evaluator_usage_test.go one-to-one.

    /// Go's `assert.JSONEq`: compare regardless of key order (the serde_json
    /// build may preserve object order).
    fn json_eq(actual: &Value, expected: &Value) {
        fn sort(value: &mut Value) {
            match value {
                Value::Object(map) => {
                    let mut entries: Vec<(String, Value)> =
                        std::mem::take(map).into_iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(&b.0));
                    for (_, v) in entries.iter_mut() {
                        sort(v);
                    }
                    *map = entries.into_iter().collect();
                }
                Value::Array(items) => {
                    for v in items {
                        sort(v);
                    }
                }
                _ => {}
            }
        }
        let mut a = actual.clone();
        let mut b = expected.clone();
        sort(&mut a);
        sort(&mut b);
        assert_eq!(a, b, "JSON payloads differ");
    }

    fn evaluator_config(
        base_url: String,
        token_key: &str,
    ) -> ruagent_config::latest::EvaluatorConfig {
        ruagent_config::latest::EvaluatorConfig {
            provider: "typesafe".into(),
            model: "jev".into(),
            base_url,
            token_key: token_key.into(),
            r#type: "boolean".into(),
            instructions: "Is the proposed tool call safe?".into(),
            ..Default::default()
        }
    }

    /// Go `TestEvaluatorHookApprovalIntegration`: the evaluator tool_guard
    /// verdict flows through the full dispatcher approval pipeline. The
    /// typesafe client is the real one (wiremock stands in for Go's
    /// httptest server), so the HTTP-failure row exercises the provider
    /// error text and its redaction end to end.
    #[tokio::test]
    async fn test_evaluator_hook_approval_integration() {
        use std::sync::atomic::AtomicBool;

        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};
        use ruagent_hooks::HOOK_TYPE_EVALUATOR;
        use ruagent_model::evaluator::provider;
        use ruagent_platform::environment::{MapEnvProvider, Provider as EnvProvider};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::runtime::toolexec::permissions::{ConfigChecker, NamedChecker, Tier};
        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};

        struct Row {
            name: &'static str,
            decision: &'static str,
            yolo: bool,
            deny_rule: bool,
            http_error: bool,
            want_run: bool,
            want_block: bool,
            want_message: &'static str,
        }
        let rows = [
            Row {
                name: "allow preserves yolo approval",
                decision: "allow",
                yolo: true,
                deny_rule: false,
                http_error: false,
                want_run: true,
                want_block: false,
                want_message: "",
            },
            Row {
                name: "allow cannot approve a strict session",
                decision: "allow",
                yolo: false,
                deny_rule: false,
                http_error: false,
                want_run: false,
                want_block: false,
                want_message: "requires user confirmation but the session is non-interactive",
            },
            Row {
                name: "allow cannot bypass a deny rule",
                decision: "allow",
                yolo: true,
                deny_rule: true,
                http_error: false,
                want_run: false,
                want_block: false,
                want_message: "denied by permissions configuration",
            },
            Row {
                name: "ask overrides yolo without a human",
                decision: "ask",
                yolo: true,
                deny_rule: false,
                http_error: false,
                want_run: false,
                want_block: false,
                want_message: "requires user confirmation but the session is non-interactive",
            },
            Row {
                name: "deny overrides yolo",
                decision: "deny",
                yolo: true,
                deny_rule: false,
                http_error: false,
                want_run: false,
                want_block: true,
                want_message: "tool_guard hook",
            },
            Row {
                name: "HTTP failure closes the guard",
                decision: "allow",
                yolo: true,
                deny_rule: false,
                http_error: true,
                want_run: false,
                want_block: true,
                want_message: "evaluator returned HTTP status 503",
            },
        ];
        for row in rows {
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/systemone"))
                .respond_with(if row.http_error {
                    ResponseTemplate::new(503)
                        .set_body_string("private provider error: evaluator-secret")
                } else {
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "application/json")
                        .set_body_string(
                            r#"{"model":"jev-resolved","answers":{"evaluation":{"type":"noul","noul":0.98}}}"#,
                        )
                })
                .mount(&srv)
                .await;

            let executed = Arc::new(AtomicBool::new(false));
            let handler = FnHandler::new({
                let executed = executed.clone();
                move |_| {
                    executed.store(true, Ordering::SeqCst);
                    Ok(ToolCallResult {
                        output: "ok".into(),
                        ..Default::default()
                    })
                }
            });
            let mut tool = tool_with_handler("the_tool", false, handler);
            tool.category = "test".into();

            let env = Arc::new(MapEnvProvider::new([(
                "TYPESAFE_API_KEY",
                "evaluator-secret",
            )])) as Arc<dyn EnvProvider>;
            let client = provider::new(
                &Context::background(),
                &evaluator_config(srv.uri().to_string(), "TYPESAFE_API_KEY"),
                Some(env),
                vec![],
            )
            .await
            .unwrap();

            let root = Agent::builder("root", "private agent instructions")
                .with_model(FakeProvider::new("test/mock-model"))
                .with_tools(vec![tool.clone()])
                .with_hooks(HooksConfig {
                    tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
                        matcher: "^the_tool$".into(),
                        hooks: HookDefinitions(vec![HookDefinition {
                            r#type: "evaluator".into(),
                            evaluator: "safety".into(),
                            evaluator_policy: Some(EvaluatorPolicy {
                                decisions: BTreeMap::from([
                                    ("true".to_string(), row.decision.to_string()),
                                    ("false".to_string(), "deny".to_string()),
                                ]),
                                min_probability: 0.9,
                                fallback: "ask".into(),
                            }),
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                })
                .build();
            let team = Team::new(vec![root.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            // Go asserts `rt.hooksRegistry.Lookup(HookTypeEvaluator)` and
            // `rt.hooksExec(root).Has(EventToolGuard)`; the Rust runtime
            // keeps registry and executors as separate locals.
            assert!(
                registry.lookup(HOOK_TYPE_EVALUATOR).is_some(),
                "{}",
                row.name
            );
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let mut builder = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_session_compaction(false);
            if row.deny_rule {
                let mut deny = crate::session::PermissionsConfig::default();
                deny.deny.push("the_tool".into());
                // Go `permissions.NewChecker` installs the team-level
                // config checker; its source feeds the deny message.
                builder = builder.with_permissions(
                    vec![NamedChecker {
                        checker: Arc::new(ConfigChecker::new(&deny)),
                        source: crate::runtime::toolexec::permissions::TEAM_PERMISSIONS_SOURCE
                            .into(),
                        tier: Tier::Team,
                    }],
                    None,
                );
            }
            let rt = builder.build().unwrap();

            let sess = Session::new()
                .with_user_message("private conversation")
                .with_safety_policy(if row.yolo {
                    SafetyPolicy::Autonomous
                } else {
                    SafetyPolicy::Strict
                })
                .with_non_interactive(true)
                .shared();
            assert_eq!(
                sess.read().unwrap().tools_approved,
                row.yolo,
                "{}",
                row.name
            );

            let calls = vec![ToolCall {
                id: "call_1".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "the_tool".into(),
                    arguments: r#"{"cmd":"git status"}"#.into(),
                },
                ..Default::default()
            }];
            let (sink, mut rx) = EventSink::channel();
            let _ = rt
                .process_tool_calls(&Context::background(), &sess, &root, &calls, &[tool], &sink)
                .await;

            // Go asserts these inside the handler; wiremock exposes them
            // after the fact.
            let requests = srv.received_requests().await.unwrap();
            assert_eq!(
                requests.len(),
                1,
                "{}: each tool call must evaluate exactly once",
                row.name
            );
            let req = &requests[0];
            assert_eq!(req.method.as_str(), "POST", "{}", row.name);
            assert_eq!(req.url.path(), "/v1/systemone", "{}", row.name);
            assert_eq!(
                req.headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap()),
                Some("Bearer evaluator-secret"),
                "{}",
                row.name
            );
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            // Go's handler decodes only the `state` field of the request.
            json_eq(
                body.get("state").expect("state payload"),
                &json!({
                    "tool_name": "the_tool",
                    "tool_input": {"cmd": "git status"},
                    "tool_category": "test",
                }),
            );

            assert_eq!(
                executed.load(Ordering::SeqCst),
                row.want_run,
                "{}",
                row.name
            );
            let mut events = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::ToolCallConfirmation { .. })),
                "{}: no confirmation prompt may reach a non-interactive session",
                row.name
            );
            let blocked = events
                .iter()
                .filter(|e| matches!(e, Event::HookBlocked { .. }))
                .count();
            assert_eq!(blocked, usize::from(row.want_block), "{}", row.name);
            let responses: Vec<&Event> = events
                .iter()
                .filter(|e| matches!(e, Event::ToolCallResponse { .. }))
                .collect();
            assert_eq!(responses.len(), 1, "{}", row.name);
            let Event::ToolCallResponse {
                response, result, ..
            } = responses[0]
            else {
                unreachable!("filtered ToolCallResponse")
            };
            let result = result.as_ref().expect("response result");
            assert_eq!(result.is_error, !row.want_run, "{}", row.name);
            if !row.want_message.is_empty() {
                assert!(
                    response.contains(row.want_message),
                    "{}: {response:?} must contain {:?}",
                    row.name,
                    row.want_message
                );
            }
            assert!(!response.contains("evaluator-secret"), "{}", row.name);
            assert!(!response.contains("private provider error"), "{}", row.name);
        }
    }

    /// Go `TestEvaluatorHookImportedAgentScope`, tool-firing half: an agent
    /// with its own evaluator scope shadows the team binding of the same
    /// name, and an agent-only binding stays reachable after import. The
    /// teamloader-side YAML/source-resolver bindings Go also asserts here
    /// are covered by the teamloader ports (`load_binds_empty_evaluator_scope`,
    /// `imported_evaluator_gateway_scope` and
    /// `load_routed_import_keeps_its_own_evaluator_bindings`).
    #[tokio::test]
    async fn test_evaluator_hook_imported_agent_scope() {
        use std::sync::atomic::AtomicBool;

        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};
        use ruagent_model::evaluator::provider;
        use ruagent_platform::environment::{MapEnvProvider, Provider as EnvProvider};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};

        async fn typesafe_client(
            base_url: String,
            token_key: &str,
            env: Arc<dyn EnvProvider>,
        ) -> Arc<dyn Evaluator> {
            provider::new(
                &Context::background(),
                &evaluator_config(base_url, token_key),
                Some(env),
                vec![],
            )
            .await
            .unwrap()
        }

        fn guard_hooks(evaluator: &str) -> HooksConfig {
            HooksConfig {
                tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
                    matcher: String::new(),
                    hooks: HookDefinitions(vec![HookDefinition {
                        r#type: "evaluator".into(),
                        evaluator: evaluator.into(),
                        evaluator_policy: Some(EvaluatorPolicy {
                            decisions: BTreeMap::from([
                                ("true".to_string(), "allow".to_string()),
                                ("false".to_string(), "deny".to_string()),
                            ]),
                            min_probability: 0.9,
                            fallback: "ask".into(),
                        }),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }]),
                ..Default::default()
            }
        }

        for child_evaluator in ["safety", "child_only"] {
            let srv = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/parent/v1/systemone"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "application/json")
                        .set_body_string(
                            r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":1}}}"#,
                        ),
                )
                .mount(&srv)
                .await;
            Mock::given(method("POST"))
                .and(path("/child/v1/systemone"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "application/json")
                        .set_body_string(
                            r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":0}}}"#,
                        ),
                )
                .mount(&srv)
                .await;

            let env = Arc::new(MapEnvProvider::new([
                ("PARENT_KEY", "parent-secret"),
                ("CHILD_KEY", "child-secret"),
            ])) as Arc<dyn EnvProvider>;
            let parent_client =
                typesafe_client(format!("{}/parent", srv.uri()), "PARENT_KEY", env.clone()).await;
            let child_client =
                typesafe_client(format!("{}/child", srv.uri()), "CHILD_KEY", env).await;
            assert!(
                !Arc::ptr_eq(&parent_client, &child_client),
                "{child_evaluator}"
            );

            let executed = Arc::new(AtomicBool::new(false));
            let handler = FnHandler::new({
                let executed = executed.clone();
                move |_| {
                    executed.store(true, Ordering::SeqCst);
                    Ok(ToolCallResult {
                        output: "ok".into(),
                        ..Default::default()
                    })
                }
            });
            let tool = tool_with_handler("scoped_tool", false, handler);

            let root = Agent::builder("root", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(guard_hooks("safety"))
                .with_tools(vec![tool.clone()])
                .build();
            let child = Agent::builder("child", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(guard_hooks(child_evaluator))
                .with_evaluators(HashMap::from([(
                    child_evaluator.to_string(),
                    child_client.clone(),
                )]))
                .with_tools(vec![tool.clone()])
                .build();
            let team = Team::new(vec![root.clone(), child.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), parent_client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let rt = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_session_compaction(false)
                .build()
                .unwrap();

            assert!(
                srv.received_requests().await.unwrap().is_empty(),
                "{child_evaluator}: constructing a runtime must not evaluate tools"
            );

            for (a, is_root) in [(&root, true), (&child, false)] {
                executed.store(false, Ordering::SeqCst);
                let sess = Session::new()
                    .with_agent_name(a.name())
                    .with_safety_policy(SafetyPolicy::Autonomous)
                    .with_non_interactive(true)
                    .shared();
                let calls = vec![ToolCall {
                    id: "call_1".into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: "scoped_tool".into(),
                        arguments: "{}".into(),
                    },
                    ..Default::default()
                }];
                let (sink, mut rx) = EventSink::channel();
                let _ = rt
                    .process_tool_calls(
                        &Context::background(),
                        &sess,
                        a,
                        &calls,
                        std::slice::from_ref(&tool),
                        &sink,
                    )
                    .await;
                assert_eq!(
                    executed.load(Ordering::SeqCst),
                    is_root,
                    "{child_evaluator}: child guard must use its own deny response"
                );
                let mut blocked = 0;
                while let Ok(ev) = rx.try_recv() {
                    if let Event::HookBlocked { message, .. } = &ev {
                        blocked += 1;
                        assert!(
                            message.contains("Evaluator policy matched the selected outcome."),
                            "{child_evaluator}: {message}"
                        );
                    }
                }
                assert_eq!(blocked, usize::from(!is_root), "{child_evaluator}");
            }

            let requests = srv.received_requests().await.unwrap();
            let parent: Vec<_> = requests
                .iter()
                .filter(|r| r.url.path() == "/parent/v1/systemone")
                .collect();
            let child_reqs: Vec<_> = requests
                .iter()
                .filter(|r| r.url.path() == "/child/v1/systemone")
                .collect();
            assert_eq!(parent.len(), 1, "{child_evaluator}");
            assert_eq!(
                child_reqs.len(),
                1,
                "{child_evaluator}: child-only definitions must remain reachable after import"
            );
            assert_eq!(
                parent[0]
                    .headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap()),
                Some("Bearer parent-secret"),
                "{child_evaluator}"
            );
            assert_eq!(
                child_reqs[0]
                    .headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap()),
                Some("Bearer child-secret"),
                "{child_evaluator}"
            );
        }
    }

    /// Go `TestEvaluatorBudgetAdmissionAndBlocking`: the guard's spend
    /// trips the run budget, the batch stops without bypassing the guard,
    /// and the exhausted budget admits no further paid evaluation.
    #[tokio::test]
    async fn test_evaluator_budget_admission_and_blocking() {
        use std::sync::atomic::AtomicBool;

        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};
        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};

        struct ObservingClient {
            requests: Arc<AtomicI64>,
        }

        #[async_trait]
        impl Evaluator for ObservingClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                self.requests.fetch_add(1, Ordering::SeqCst);
                observe_usage(
                    ctx,
                    &UsageRecord {
                        model: "jev".into(),
                        usage: Some(EvalUsage {
                            input_tokens: 12,
                            output_tokens: 3,
                        }),
                        cost: Some(0.25),
                    },
                );
                Ok(bool_result(Some(1.0)))
            }
        }

        for tokens in [false, true] {
            let requests = Arc::new(AtomicI64::new(0));
            let client: Arc<dyn Evaluator> = Arc::new(ObservingClient {
                requests: requests.clone(),
            });
            let executed = Arc::new(AtomicBool::new(false));
            let handler = FnHandler::new({
                let executed = executed.clone();
                move |_| {
                    executed.store(true, Ordering::SeqCst);
                    Ok(ToolCallResult {
                        output: "ok".into(),
                        ..Default::default()
                    })
                }
            });
            let tool = tool_with_handler("the_tool", false, handler);
            let root = Agent::builder("root", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(tool_guard_hooks(
                    EvaluatorPolicy {
                        decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                        min_probability: 0.9,
                        fallback: "deny".into(),
                    },
                    "",
                ))
                .with_tools(vec![tool.clone()])
                .build();
            let team = Team::new(vec![root.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let budget = if tokens {
                BudgetConfig {
                    max_tokens: 10,
                    ..Default::default()
                }
            } else {
                BudgetConfig {
                    max_cost: 0.1,
                    ..Default::default()
                }
            };
            let rt = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_session_compaction(false)
                .with_budget(budget)
                .build()
                .unwrap();
            let sess = Session::new()
                .with_safety_policy(SafetyPolicy::Autonomous)
                .with_non_interactive(true)
                .shared();
            let calls = vec![ToolCall {
                id: "call".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "the_tool".into(),
                    arguments: "{}".into(),
                },
                ..Default::default()
            }];
            let (sink, _rx) = EventSink::channel();
            let (stopped, _) = rt
                .process_tool_calls(
                    &Context::background(),
                    &sess,
                    &root,
                    &calls,
                    std::slice::from_ref(&tool),
                    &sink,
                )
                .await;
            assert!(stopped, "tokens={tokens}");
            assert!(
                !executed.load(Ordering::SeqCst),
                "tokens={tokens}: exhausting the budget must not bypass the guard"
            );
            assert_eq!(requests.load(Ordering::SeqCst), 1);

            let (sink, _rx) = EventSink::channel();
            let (stopped, _) = rt
                .process_tool_calls(
                    &Context::background(),
                    &sess,
                    &root,
                    &calls,
                    std::slice::from_ref(&tool),
                    &sink,
                )
                .await;
            assert!(stopped, "tokens={tokens}");
            assert_eq!(
                requests.load(Ordering::SeqCst),
                1,
                "tokens={tokens}: no further paid evaluation after exhaustion"
            );
            assert_eq!(evaluation_items(&sess).len(), 1);
            let total = sess.read().unwrap().total_cost();
            assert!((total - 0.25).abs() < 1e-12, "tokens={tokens}: {total}");
        }
    }

    /// Go `TestEvaluatorBudgetStopsRun`: the run loop fans out exactly one
    /// `budget_exceeded` marker (no error event), the tool never runs and
    /// the second model stream is never consumed.
    #[tokio::test]
    async fn test_evaluator_budget_stops_run() {
        use std::sync::atomic::AtomicBool;

        use crate::runtime::Runtime;
        use crate::runtime::local::{ModelCost, ModelDefinition, ModelStore};
        use crate::session::SafetyPolicy;
        use crate::testutil::{FakeProvider, FnHandler, Script, StreamBuilder, tool_with_handler};
        use ruagent_core::Result;
        use ruagent_core::provider::ModelId;
        use ruagent_core::tools::ToolCallResult;

        struct ObservingClient;

        #[async_trait]
        impl Evaluator for ObservingClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                observe_usage(
                    ctx,
                    &UsageRecord {
                        model: "jev".into(),
                        usage: Some(EvalUsage {
                            input_tokens: 10,
                            output_tokens: 0,
                        }),
                        cost: Some(0.25),
                    },
                );
                Ok(bool_result(Some(1.0)))
            }
        }

        /// Go `mockModelStoreWithCostAndLimit{limit: 100_000, cost: Cost{}}`:
        /// a known-zero price keeps the model turn out of the cost breach.
        struct ZeroCostStore;

        #[async_trait]
        impl ModelStore for ZeroCostStore {
            async fn get_model(&self, _: &Context, id: &ModelId) -> Result<ModelDefinition> {
                Ok(ModelDefinition {
                    name: id.model.clone(),
                    context_limit: 100_000,
                    cost: Some(ModelCost {
                        input: 0.0,
                        output: 0.0,
                        ..Default::default()
                    }),
                })
            }
        }

        let executed = Arc::new(AtomicBool::new(false));
        let handler = FnHandler::new({
            let executed = executed.clone();
            move |_| {
                executed.store(true, Ordering::SeqCst);
                Ok(ToolCallResult {
                    output: "ok".into(),
                    ..Default::default()
                })
            }
        });
        let tool = tool_with_handler("the_tool", false, handler);
        let prov = FakeProvider::with_scripts(
            "test/model",
            vec![
                Script::Stream(
                    StreamBuilder::new()
                        .add_tool_call_name("call", "the_tool")
                        .add_tool_call_arguments("call", "{}")
                        .add_tool_call_stop_with_usage(100, 50),
                ),
                Script::Stream(
                    StreamBuilder::new()
                        .add_content("must not run")
                        .add_stop_with_usage(100, 50),
                ),
            ],
        );
        let root = Agent::builder("root", "test")
            .with_hooks(tool_guard_hooks(
                EvaluatorPolicy {
                    decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                    min_probability: 0.9,
                    fallback: "deny".into(),
                },
                "",
            ))
            .with_model(prov.clone())
            .with_tools(vec![tool.clone()])
            .build();
        let team = Team::new(vec![root.clone()]).with_evaluators(Some(HashMap::from([(
            "safety".to_string(),
            Arc::new(ObservingClient) as Arc<dyn Evaluator>,
        )])));
        let registry = Arc::new(Registry::new());
        register_evaluator_hook(&registry, &team);
        let executors: Arc<dyn HookDispatcher> =
            Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
        let rt = LocalRuntime::builder(team)
            .with_hooks(executors)
            .with_session_compaction(false)
            .with_budget(BudgetConfig {
                max_cost: 0.1,
                ..Default::default()
            })
            .with_model_store(Arc::new(ZeroCostStore))
            .build()
            .unwrap();
        let sess = Session::new()
            .with_user_message("run")
            .with_title("test")
            .with_safety_policy(SafetyPolicy::Autonomous)
            .with_non_interactive(true)
            .shared();

        let mut stops = 0;
        let mut rx = rt.run_stream(&Context::background(), sess.clone());
        while let Some(ev) = rx.recv().await {
            match &ev {
                Event::BudgetExceeded { .. } => stops += 1,
                Event::Error { error, .. } => panic!("unexpected runtime error: {error}"),
                _ => {}
            }
        }
        assert_eq!(stops, 1);
        assert!(!executed.load(Ordering::SeqCst));
        assert_eq!(prov.call_count(), 1, "the second stream must not run");
        let total = sess.read().unwrap().total_cost();
        assert!((total - 0.25).abs() < 1e-12, "{total}");
    }

    /// Go `TestEvaluatorInvalidAccountingFailsClosed`: every invalid
    /// report fails closed — the tool never runs, the record keeps no
    /// cost, the budget flags the run unpriced and charges nothing, and a
    /// `hook_blocked` marker reaches the sink.
    #[tokio::test]
    async fn test_evaluator_invalid_accounting_fails_closed() {
        use std::sync::atomic::AtomicBool;

        use crate::runtime::budget::RUN_BUDGET_NAME;
        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};
        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};

        struct Row {
            name: &'static str,
            usage: (i64, i64),
            cost: Option<f64>,
            invalid_usage: bool,
        }
        let nan = f64::NAN;
        let rows = [
            Row {
                name: "negative cost",
                usage: (3, 2),
                cost: Some(-1.0),
                invalid_usage: false,
            },
            Row {
                name: "NaN cost",
                usage: (3, 2),
                cost: Some(nan),
                invalid_usage: false,
            },
            Row {
                name: "infinite cost",
                usage: (3, 2),
                cost: Some(f64::INFINITY),
                invalid_usage: false,
            },
            Row {
                name: "negative infinite cost",
                usage: (3, 2),
                cost: Some(f64::NEG_INFINITY),
                invalid_usage: false,
            },
            Row {
                name: "negative input",
                usage: (-1, 2),
                cost: Some(0.1),
                invalid_usage: true,
            },
            Row {
                name: "negative output",
                usage: (3, -1),
                cost: Some(0.1),
                invalid_usage: true,
            },
            Row {
                name: "token overflow",
                usage: (i64::MAX, 1),
                cost: Some(0.1),
                invalid_usage: true,
            },
        ];

        struct ObservingClient {
            usage: (i64, i64),
            cost: Option<f64>,
            observe: bool,
        }

        #[async_trait]
        impl Evaluator for ObservingClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                if self.observe {
                    observe_usage(
                        ctx,
                        &UsageRecord {
                            model: "custom".into(),
                            usage: Some(EvalUsage {
                                input_tokens: self.usage.0,
                                output_tokens: self.usage.1,
                            }),
                            cost: self.cost,
                        },
                    );
                }
                Ok(EvaluatorResult {
                    model: "custom".into(),
                    usage: EvalUsage {
                        input_tokens: self.usage.0,
                        output_tokens: self.usage.1,
                    },
                    cost: self.cost,
                    ..bool_result(Some(1.0))
                })
            }
        }

        for row in rows {
            for observe in [false, true] {
                let client: Arc<dyn Evaluator> = Arc::new(ObservingClient {
                    usage: row.usage,
                    cost: row.cost,
                    observe,
                });
                let executed = Arc::new(AtomicBool::new(false));
                let handler = FnHandler::new({
                    let executed = executed.clone();
                    move |_| {
                        executed.store(true, Ordering::SeqCst);
                        Ok(ToolCallResult {
                            output: "ok".into(),
                            ..Default::default()
                        })
                    }
                });
                let tool = tool_with_handler("the_tool", false, handler);
                let root = Agent::builder("root", "test")
                    .with_model(FakeProvider::new("test/model"))
                    .with_hooks(tool_guard_hooks(
                        EvaluatorPolicy {
                            decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                            min_probability: 0.9,
                            fallback: "deny".into(),
                        },
                        "",
                    ))
                    .with_tools(vec![tool.clone()])
                    .build();
                let team = Team::new(vec![root.clone()])
                    .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
                let registry = Arc::new(Registry::new());
                register_evaluator_hook(&registry, &team);
                let executors: Arc<dyn HookDispatcher> =
                    Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
                let telemetry = Arc::new(RecordingTelemetry::default());
                let store: Arc<dyn Store> = Arc::new(SqliteSessionStore::in_memory().unwrap());
                let rt = LocalRuntime::builder(team)
                    .with_hooks(executors)
                    .with_telemetry(telemetry.clone())
                    .with_session_compaction(false)
                    .with_budget(BudgetConfig {
                        max_cost: 10.0,
                        max_tokens: 100,
                        ..Default::default()
                    })
                    .with_session_store(store.clone())
                    .build()
                    .unwrap();
                let sess = Session::new()
                    .with_safety_policy(SafetyPolicy::Autonomous)
                    .with_non_interactive(true)
                    .shared();
                {
                    let snap = sess.read().unwrap().clone();
                    store.add_session(&snap).await.unwrap();
                }
                let calls = vec![ToolCall {
                    id: "call".into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: "the_tool".into(),
                        arguments: "{}".into(),
                    },
                    ..Default::default()
                }];
                let (sink, mut rx) = EventSink::channel();
                let _ = rt
                    .process_tool_calls(
                        &Context::background(),
                        &sess,
                        &root,
                        &calls,
                        std::slice::from_ref(&tool),
                        &sink,
                    )
                    .await;

                let label = format!("{} observe={observe}", row.name);
                assert!(!executed.load(Ordering::SeqCst), "{label}");
                let records = evaluation_items(&sess);
                assert_eq!(records.len(), 1, "{label}");
                assert!(records[0].cost.is_none(), "{label}");
                assert_eq!(sess.read().unwrap().total_cost(), 0.0, "{label}");
                let snaps = rt.current_budget().expect("budget").snapshot();
                let run = snaps
                    .iter()
                    .find(|s| s.name == RUN_BUDGET_NAME)
                    .expect("run budget");
                assert!(run.snapshot.unpriced, "{label}");
                assert_eq!(run.snapshot.cost, 0.0, "{label}");
                if row.invalid_usage {
                    assert!(records[0].usage.is_none(), "{label}");
                    assert_eq!(run.snapshot.tokens, 0, "{label}");
                    assert!(telemetry.token_usages.lock().unwrap().is_empty(), "{label}");
                } else {
                    assert!(records[0].usage.is_some(), "{label}");
                    assert_eq!(run.snapshot.tokens, 5, "{label}");
                    let tu = telemetry.token_usages.lock().unwrap().clone();
                    assert_eq!(tu.len(), 1, "{label}");
                    assert_eq!(tu[0].2, 0.0, "{label}");
                }
                // Accounting events and the session must stay JSON/SSE-safe.
                serde_json::to_value(&*sess.read().unwrap()).unwrap();
                let mut events = Vec::new();
                while let Ok(ev) = rx.try_recv() {
                    events.push(ev);
                }
                let mut blocked = false;
                for ev in &events {
                    serde_json::to_value(ev).unwrap();
                    if let Event::HookBlocked { message, .. } = ev {
                        blocked = true;
                        assert!(message.contains("invalid accounting"), "{label}: {message}");
                    }
                }
                assert!(blocked, "{label}");
                let sid = sess.read().unwrap().id.clone();
                let loaded = store.get_session(&sid).await.unwrap();
                let loaded_total = loaded.total_cost();
                assert_eq!(evaluation_items(&loaded.shared()), records, "{label}");
                assert!(loaded_total.abs() < 1e-12, "{label}");
            }
        }
    }

    /// Go `TestEvaluatorAccountsEveryRequest`: each observed request is
    /// recorded exactly once (never the fallback result again), the
    /// injected clock drives the elapsed accounting, and the batch stops
    /// exactly when the spend passes the ceiling.
    #[tokio::test]
    async fn test_evaluator_accounts_every_request() {
        use std::sync::atomic::AtomicBool;

        use crate::runtime::budget::RUN_BUDGET_NAME;
        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};
        use chrono::{TimeZone, Utc};
        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};

        struct ElapsedClient {
            elapsed: Arc<AtomicI64>,
        }

        #[async_trait]
        impl Evaluator for ElapsedClient {
            async fn evaluate(
                &self,
                ctx: &Context,
                _state: Value,
            ) -> anyhow::Result<EvaluatorResult> {
                for active in [2_000_000_000_i64, 3_000_000_000] {
                    self.elapsed.store(active, Ordering::SeqCst);
                    observe_usage(
                        ctx,
                        &UsageRecord {
                            model: "custom".into(),
                            usage: Some(EvalUsage {
                                input_tokens: 3,
                                output_tokens: 2,
                            }),
                            cost: Some(0.06),
                        },
                    );
                }
                Ok(EvaluatorResult {
                    model: "custom".into(),
                    usage: EvalUsage {
                        input_tokens: 6,
                        output_tokens: 4,
                    },
                    cost: Some(0.12),
                    ..bool_result(Some(1.0))
                })
            }
        }

        for limit in [0.1, 1.0] {
            let elapsed = Arc::new(AtomicI64::new(0));
            let client: Arc<dyn Evaluator> = Arc::new(ElapsedClient {
                elapsed: elapsed.clone(),
            });
            let executed = Arc::new(AtomicBool::new(false));
            let handler = FnHandler::new({
                let executed = executed.clone();
                move |_| {
                    executed.store(true, Ordering::SeqCst);
                    Ok(ToolCallResult {
                        output: "ok".into(),
                        ..Default::default()
                    })
                }
            });
            let tool = tool_with_handler("the_tool", false, handler);
            let root = Agent::builder("root", "test")
                .with_model(FakeProvider::new("test/model"))
                .with_hooks(tool_guard_hooks(
                    EvaluatorPolicy {
                        decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                        min_probability: 0.9,
                        fallback: "deny".into(),
                    },
                    "",
                ))
                .with_tools(vec![tool.clone()])
                .build();
            let team = Team::new(vec![root.clone()])
                .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
            let registry = Arc::new(Registry::new());
            register_evaluator_hook(&registry, &team);
            let executors: Arc<dyn HookDispatcher> =
                Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
            let store: Arc<dyn Store> = Arc::new(SqliteSessionStore::in_memory().unwrap());
            let sess = Session::new()
                .with_safety_policy(SafetyPolicy::Autonomous)
                .with_non_interactive(true)
                .shared();
            {
                let snap = sess.read().unwrap().clone();
                store.add_session(&snap).await.unwrap();
            }
            let epoch = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
            let clock_elapsed = elapsed.clone();
            let rt = LocalRuntime::builder(team)
                .with_hooks(executors)
                .with_session_compaction(false)
                .with_budget(BudgetConfig {
                    max_cost: limit,
                    ..Default::default()
                })
                .with_clock(Arc::new(move || {
                    epoch + chrono::Duration::nanoseconds(clock_elapsed.load(Ordering::SeqCst))
                }))
                .with_session_store(store.clone())
                .build()
                .unwrap();
            let calls = vec![ToolCall {
                id: "call".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "the_tool".into(),
                    arguments: "{}".into(),
                },
                ..Default::default()
            }];
            let (sink, _rx) = EventSink::channel();
            let (stopped, _) = rt
                .process_tool_calls(
                    &Context::background(),
                    &sess,
                    &root,
                    &calls,
                    std::slice::from_ref(&tool),
                    &sink,
                )
                .await;
            assert_eq!(stopped, limit < 0.12, "limit={limit}");
            assert_eq!(
                executed.load(Ordering::SeqCst),
                limit > 0.12,
                "limit={limit}"
            );
            let records = evaluation_items(&sess);
            assert_eq!(
                records.len(),
                2,
                "limit={limit}: record each request, never the fallback result again"
            );
            assert_ne!(records[0].id, records[1].id);
            let total = sess.read().unwrap().total_cost();
            assert!((total - 0.12).abs() < 1e-12, "limit={limit}: {total}");
            let snaps = rt.current_budget().expect("budget").snapshot();
            let run = snaps
                .iter()
                .find(|s| s.name == RUN_BUDGET_NAME)
                .expect("run budget");
            assert!((run.snapshot.cost - 0.12).abs() < 1e-12, "limit={limit}");
            assert_eq!(run.snapshot.tokens, 10, "limit={limit}");
            assert_eq!(
                run.snapshot.elapsed,
                Duration::from_secs(3),
                "limit={limit}: 2s then 1s of incremental active time"
            );
            let sid = sess.read().unwrap().id.clone();
            let loaded = store.get_session(&sid).await.unwrap();
            let loaded_total = loaded.total_cost();
            assert_eq!(evaluation_items(&loaded.shared()), records, "limit={limit}");
            assert!((loaded_total - 0.12).abs() < 1e-12, "limit={limit}");
        }
    }

    /// Go `TestEvaluatorHTTPUsageOverflowBlocksTool`: the typesafe
    /// provider rejects the overflowing usage as a terminal error, the
    /// deferred observer still records one usage-less evaluation and the
    /// tool never runs.
    #[tokio::test]
    async fn test_evaluator_http_usage_overflow_blocks_tool() {
        use std::sync::atomic::AtomicBool;

        use crate::runtime::budget::RUN_BUDGET_NAME;
        use crate::session::SafetyPolicy;
        use crate::testutil::{FnHandler, tool_with_handler};
        use ruagent_core::tools::{FunctionCall, ToolCall, ToolCallResult};
        use ruagent_model::evaluator::provider;
        use ruagent_platform::environment::{MapEnvProvider, Provider as EnvProvider};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_string(
                        r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":1}},"usage":{"input_tokens":9223372036854775807,"output_tokens":1}}"#,
                    ),
            )
            .mount(&srv)
            .await;
        let env =
            Arc::new(MapEnvProvider::new([("TYPESAFE_API_KEY", "token")])) as Arc<dyn EnvProvider>;
        let client = provider::new(
            &Context::background(),
            &evaluator_config(srv.uri().to_string(), "TYPESAFE_API_KEY"),
            Some(env),
            vec![],
        )
        .await
        .unwrap();

        let executed = Arc::new(AtomicBool::new(false));
        let handler = FnHandler::new({
            let executed = executed.clone();
            move |_| {
                executed.store(true, Ordering::SeqCst);
                Ok(ToolCallResult {
                    output: "ok".into(),
                    ..Default::default()
                })
            }
        });
        let tool = tool_with_handler("the_tool", false, handler);
        let root = Agent::builder("root", "test")
            .with_model(FakeProvider::new("test/model"))
            .with_hooks(tool_guard_hooks(
                EvaluatorPolicy {
                    decisions: BTreeMap::from([("true".to_string(), "allow".to_string())]),
                    min_probability: 0.9,
                    fallback: "deny".into(),
                },
                "",
            ))
            .with_tools(vec![tool.clone()])
            .build();
        let team = Team::new(vec![root.clone()])
            .with_evaluators(Some(HashMap::from([("safety".to_string(), client)])));
        let registry = Arc::new(Registry::new());
        register_evaluator_hook(&registry, &team);
        let executors: Arc<dyn HookDispatcher> =
            Arc::new(HooksExecutors::new(&team, "", None, Some(registry)));
        let rt = LocalRuntime::builder(team)
            .with_hooks(executors)
            .with_session_compaction(false)
            .with_budget(BudgetConfig {
                max_tokens: 10,
                ..Default::default()
            })
            .build()
            .unwrap();
        let sess = Session::new()
            .with_safety_policy(SafetyPolicy::Autonomous)
            .with_non_interactive(true)
            .shared();
        let calls = vec![ToolCall {
            id: "call".into(),
            kind: "function".into(),
            function: FunctionCall {
                name: "the_tool".into(),
                arguments: "{}".into(),
            },
            ..Default::default()
        }];
        let (sink, _rx) = EventSink::channel();
        let _ = rt
            .process_tool_calls(
                &Context::background(),
                &sess,
                &root,
                &calls,
                std::slice::from_ref(&tool),
                &sink,
            )
            .await;

        assert!(!executed.load(Ordering::SeqCst));
        let records = evaluation_items(&sess);
        assert_eq!(records.len(), 1);
        assert!(records[0].usage.is_none());
        let snaps = rt.current_budget().expect("budget").snapshot();
        let run = snaps
            .iter()
            .find(|s| s.name == RUN_BUDGET_NAME)
            .expect("run budget");
        assert_eq!(run.snapshot.tokens, 0);
    }
}
