//! Port of docker-agent `pkg/runtime/budget_wiring_test.go`.
//!
//! Deviation: Go builds a bare `&LocalRuntime{now: clock}` with a
//! model-less agent; the Rust builder requires every team agent to have a
//! valid model, so the fixture gives each agent a `FakeProvider`. Go's
//! `collectSink` is a synchronous slice; the Rust [`EventSink`] is a
//! channel, drained after the producer side is dropped.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use ruagent_config::latest::BudgetConfig;
use ruagent_config::latest::Duration as BudgetDuration;
use ruagent_core::Context;
use ruagent_core::chat::{MessageRole, Usage};

use super::super::cooldown_manager::Clock;
use super::super::event::{BudgetStatus, Event, EventSink};
use super::super::loop_steps::IterationDecision;
use super::RUN_BUDGET_NAME;
use crate::agent::Agent;
use crate::runtime::LocalRuntime;
use crate::session::Session;
use crate::team::Team;
use crate::testutil::FakeProvider;

/// Go `budgetEpoch` (budget_test.go:15).
fn budget_epoch() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn approx(a: f64, b: f64, delta: f64) -> bool {
    (a - b).abs() < delta
}

fn usage_500_500() -> Usage {
    Usage {
        input_tokens: 500,
        output_tokens: 500,
        ..Default::default()
    }
}

fn budget_agent() -> Arc<Agent> {
    let p = FakeProvider::with_scripts("test/mock-model", vec![]);
    Agent::builder("root", "test").with_model(p).build()
}

/// Go `budgetRuntime`: a fixed clock, the run budget and one named
/// budget. Returns the runtime and the team's root agent.
fn budget_runtime(now: Arc<Mutex<DateTime<Utc>>>) -> (LocalRuntime, Arc<Agent>) {
    let clock: Clock = {
        let now = now.clone();
        Arc::new(move || *now.lock().unwrap())
    };
    let a = budget_agent();
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_session_compaction(false)
        .with_clock(clock)
        .with_budget(BudgetConfig {
            max_cost: 0.05,
            max_tokens: 15_000,
            max_time: BudgetDuration::from_secs(120),
        })
        .with_named_budgets(
            BTreeMap::from([(
                "shell-work".to_string(),
                BudgetConfig {
                    max_cost: 0.03,
                    max_tokens: 8_000,
                    ..Default::default()
                },
            )]),
            BTreeMap::from([("root".to_string(), vec!["shell-work".to_string()])]),
        )
        .build()
        .unwrap();
    (rt, a)
}

/// Go `collectSink.budgetUsages`.
fn budget_usages(events: &[Event]) -> Vec<&Vec<BudgetStatus>> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::BudgetUsage { budgets, .. } => Some(budgets),
            _ => None,
        })
        .collect()
}

async fn drain(mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(e) = rx.recv().await {
        out.push(e);
    }
    out
}

// Go TestNilBudgetTrackerIsInert: Go's tracker is a nilable pointer with
// nil-receiver-safe methods; the Rust equivalent is a runtime with no
// budget installed — every seam short-circuits and emits nothing.
#[tokio::test]
async fn test_runtime_without_budget_is_inert() {
    let a = budget_agent();
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_session_compaction(false)
        .build()
        .unwrap();
    rt.ensure_budget();
    assert!(rt.current_budget().is_none());

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();
    rt.record_budget(
        &sess,
        &a,
        Some(&Usage {
            input_tokens: 10,
            ..Default::default()
        }),
        Some(1.0),
        Duration::from_secs(1),
        &sink,
    );
    assert_eq!(
        rt.enforce_budget(&Context::background(), &sess, &a, &sink)
            .await,
        IterationDecision::Continue
    );
    assert_eq!(rt.budget_exceeded_for("root"), None);
    drop(sink);
    assert!(drain(rx).await.is_empty(), "no events without a budget");
}

// Go TestRecordBudgetEmitsNonZeroReading
#[tokio::test]
async fn test_record_budget_emits_non_zero_reading() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now.clone());
    rt.ensure_budget();

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();

    *now.lock().unwrap() = budget_epoch() + chrono::Duration::seconds(30);
    rt.record_budget(
        &sess,
        &a,
        Some(&Usage {
            input_tokens: 1000,
            output_tokens: 200,
            ..Default::default()
        }),
        Some(0.01),
        Duration::from_secs(30),
        &sink,
    );
    drop(sink);
    let events = drain(rx).await;

    let usages = budget_usages(&events);
    assert_eq!(
        usages.len(),
        1,
        "recordBudget must emit exactly one budget_usage event"
    );

    let by_name: BTreeMap<&str, &BudgetStatus> =
        usages[0].iter().map(|b| (b.name.as_str(), b)).collect();
    assert!(by_name.contains_key(RUN_BUDGET_NAME));
    assert!(by_name.contains_key("shell-work"));

    let run = by_name[RUN_BUDGET_NAME];
    assert!(
        approx(0.01, run.cost, 1e-9),
        "run budget must see the turn's cost"
    );
    assert_eq!(run.tokens, 1200, "run budget must see the turn's tokens");
    assert!(
        approx(30.0, run.elapsed_seconds, 0.001),
        "elapsed must advance with the clock"
    );

    let sw = by_name["shell-work"];
    assert!(approx(0.01, sw.cost, 1e-9));
    assert_eq!(sw.tokens, 1200);

    assert_eq!(run.per_agent.len(), 1);
    assert_eq!(run.per_agent[0].agent_name, "root");
    assert_eq!(run.per_agent[0].tokens, 1200);
}

// Go TestRecordBudgetCacheTokensExceedNamedLimit
#[tokio::test]
async fn test_record_budget_cache_tokens_exceed_named_limit() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now);
    rt.ensure_budget();

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();
    rt.record_budget(
        &sess,
        &a,
        Some(&Usage {
            input_tokens: 100,
            output_tokens: 50,
            cached_input_tokens: 10_000,
            cache_write_tokens: 2_000,
            ..Default::default()
        }),
        Some(0.01),
        Duration::from_secs(1),
        &sink,
    );
    let decision = rt
        .enforce_budget(&Context::background(), &sess, &a, &sink)
        .await;
    drop(sink);
    let events = drain(rx).await;

    assert_eq!(decision, IterationDecision::Stop);

    let usages = budget_usages(&events);
    assert_eq!(usages.len(), 1);
    assert_eq!(usages[0].len(), 2);
    for b in usages[0] {
        assert_eq!(b.tokens, 12_150);
        assert!(approx(0.01, b.cost, 1e-9));
        assert_eq!(b.per_agent.len(), 1);
        assert_eq!(b.per_agent[0].agent_name, "root");
        assert_eq!(b.per_agent[0].tokens, 12_150);
    }

    let exceeded = events
        .iter()
        .find(|e| matches!(e, Event::BudgetExceeded { .. }))
        .expect("enforce_budget must emit budget_exceeded");
    match exceeded {
        Event::BudgetExceeded {
            config_path,
            used,
            max,
            ..
        } => {
            assert_eq!(config_path, "budgets.shell-work.max_tokens");
            assert_eq!(used, "12150 tokens");
            assert_eq!(max, "8000 tokens");
        }
        _ => unreachable!(),
    }
}

// Go TestRecordBudgetAccumulatesAcrossTurns
#[tokio::test]
async fn test_record_budget_accumulates_across_turns() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now.clone());
    rt.ensure_budget();

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();

    for i in 0..3 {
        *now.lock().unwrap() = budget_epoch() + chrono::Duration::seconds(((i + 1) * 10) as i64);
        rt.record_budget(
            &sess,
            &a,
            Some(&Usage {
                input_tokens: 100,
                output_tokens: 100,
                ..Default::default()
            }),
            Some(0.001),
            Duration::from_secs(10),
            &sink,
        );
    }
    drop(sink);
    let events = drain(rx).await;

    let usages = budget_usages(&events);
    assert_eq!(usages.len(), 3);
    for b in usages[2] {
        if b.name != RUN_BUDGET_NAME {
            continue;
        }
        assert_eq!(b.tokens, 600, "3 turns x 200 tokens must accumulate");
        assert!(
            approx(0.003, b.cost, 1e-9),
            "3 turns x $0.001 must accumulate"
        );
        assert!(approx(30.0, b.elapsed_seconds, 0.001));
    }
}

// Go TestRecordBudgetNilUsageIsNotSilentZero
#[tokio::test]
async fn test_record_budget_nil_usage_is_not_silent_zero() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now);
    rt.ensure_budget();

    let (sink, rx) = EventSink::channel();
    rt.record_budget(
        &Session::new().shared(),
        &a,
        None,
        None,
        Duration::from_secs(1),
        &sink,
    );
    drop(sink);
    let events = drain(rx).await;

    let usages = budget_usages(&events);
    assert_eq!(usages.len(), 1);
    for b in usages[0] {
        assert_eq!(b.tokens, 0);
    }
}

// Go TestBudgetSurvivesAcrossMessages
#[tokio::test]
async fn test_budget_survives_across_messages() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now.clone());

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();

    rt.ensure_budget();
    *now.lock().unwrap() = budget_epoch() + chrono::Duration::seconds(10);
    rt.record_budget(
        &sess,
        &a,
        Some(&usage_500_500()),
        Some(0.02),
        Duration::from_secs(10),
        &sink,
    );

    // ensure_budget is idempotent: the second call must not reinstall.
    rt.ensure_budget();
    *now.lock().unwrap() = budget_epoch() + chrono::Duration::seconds(20);
    rt.record_budget(
        &sess,
        &a,
        Some(&usage_500_500()),
        Some(0.02),
        Duration::from_secs(10),
        &sink,
    );
    drop(sink);
    let events = drain(rx).await;

    let usages = budget_usages(&events);
    let last = usages[usages.len() - 1];
    for b in last {
        if b.name != RUN_BUDGET_NAME {
            continue;
        }
        assert_eq!(
            b.tokens, 2000,
            "spend from earlier messages in the same session must still count"
        );
        assert!(
            approx(0.04, b.cost, 1e-9),
            "a budget that resets per message lets a session spend the ceiling on every turn"
        );
    }
}

// Go TestEnforceBudgetEmitsCanonicalStopMessage: budget_exceeded embeds
// the assistant stop message, the session records the same canonical
// message right after, and message_added follows the marker.
#[tokio::test]
async fn test_enforce_budget_emits_canonical_stop_message() {
    let now = Arc::new(Mutex::new(budget_epoch()));
    let (rt, a) = budget_runtime(now);
    rt.ensure_budget();

    let sess = Session::new().shared();
    let (sink, rx) = EventSink::channel();
    rt.record_budget(
        &sess,
        &a,
        Some(&Usage {
            input_tokens: 100,
            output_tokens: 100,
            ..Default::default()
        }),
        Some(0.03),
        Duration::from_secs(1),
        &sink,
    );

    let decision = rt
        .enforce_budget(&Context::background(), &sess, &a, &sink)
        .await;
    drop(sink);
    let events = drain(rx).await;

    assert_eq!(decision, IterationDecision::Stop);

    let exceeded_idx = events
        .iter()
        .position(|e| matches!(e, Event::BudgetExceeded { .. }))
        .expect("enforceBudget must emit budget_exceeded");
    let added_idx = events
        .iter()
        .position(|e| matches!(e, Event::MessageAdded { .. }))
        .expect("enforceBudget must emit message_added");
    assert!(
        exceeded_idx < added_idx,
        "the marker precedes the stop message"
    );

    let Event::BudgetExceeded {
        message,
        stop_message,
        ..
    } = &events[exceeded_idx]
    else {
        unreachable!()
    };
    let stop = stop_message
        .as_ref()
        .expect("stop message must be embedded");
    assert_eq!(stop.agent_name, "root");
    assert_eq!(stop.message.role, MessageRole::Assistant);
    assert_eq!(message, &stop.message.content);
    assert_eq!(stop.message.created_at, "2026-01-01T00:00:00Z");
    let stop_content = stop.message.content.clone();

    let messages = sess.read().unwrap().get_all_messages();
    assert_eq!(messages.len(), 1);
    let recorded = &messages[0];
    assert_eq!(
        recorded.agent_name, "root",
        "event and session must carry the same stop message"
    );
    assert_eq!(recorded.message.role, MessageRole::Assistant);
    assert_eq!(recorded.message.content, stop_content);
    assert_eq!(recorded.message.created_at, "2026-01-01T00:00:00Z");
    match &events[added_idx] {
        Event::MessageAdded { message, .. } => {
            let added: &Option<crate::session::Message> = message;
            assert_eq!(added.as_ref().unwrap(), recorded);
        }
        _ => unreachable!(),
    }
}
