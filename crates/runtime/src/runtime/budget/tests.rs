//! Port of docker-agent `pkg/runtime/budget_test.go`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ruagent_config::latest::BudgetConfig;
use ruagent_config::latest::Duration as BudgetDuration;
use ruagent_core::chat::{Usage, UsageAttempt};

use super::*;

fn usage(input: i64, output: i64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        ..Default::default()
    }
}

fn cost(v: f64) -> Option<f64> {
    Some(v)
}

fn approx(a: f64, b: f64, delta: f64) -> bool {
    (a - b).abs() < delta
}

// Go TestNewBudgetTrackerNilWhenNoLimitSet
#[test]
fn test_new_budget_tracker_nil_when_no_limit_set() {
    let cases: Vec<(&str, Option<BudgetConfig>)> = vec![
        ("nil config", None),
        ("empty config", Some(BudgetConfig::default())),
        (
            "all zero",
            Some(BudgetConfig {
                max_cost: 0.0,
                max_tokens: 0,
                ..Default::default()
            }),
        ),
    ];
    for (name, cfg) in cases {
        assert!(
            new_budget_tracker(cfg.as_ref()).is_none(),
            "{name}: a config with no ceilings must leave the run unbudgeted"
        );
    }
}

// Go TestBudgetMaxCost
#[test]
fn test_budget_max_cost() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 0.50,
        ..Default::default()
    }))
    .expect("a cost ceiling must install a tracker");

    b.record(
        "root",
        Some(&usage(100, 0)),
        cost(0.20),
        Duration::from_secs(1),
    );
    assert!(b.exceeded().is_none(), "under budget must not trip");

    b.record(
        "root",
        Some(&usage(100, 0)),
        cost(0.20),
        Duration::from_secs(1),
    );
    assert!(b.exceeded().is_none(), "$0.40 of $0.50 must not trip");

    b.record(
        "root",
        Some(&usage(100, 0)),
        cost(0.15),
        Duration::from_secs(1),
    );
    let breach = b.exceeded().expect("$0.55 of $0.50 must trip");
    assert_eq!(breach.limit, BudgetLimit::Cost);
    assert_eq!(breach.used, "$0.55");
    assert_eq!(breach.max, "$0.50");
    assert!(breach.message().contains("budget.max_cost"));
}

// Go TestBudgetTripsOnExactLimit
#[test]
fn test_budget_trips_on_exact_limit() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 0.50,
        ..Default::default()
    }))
    .unwrap();
    b.record(
        "root",
        Some(&usage(0, 0)),
        cost(0.50),
        Duration::from_secs(1),
    );
    assert!(b.exceeded().is_some());
}

// Go TestBudgetMaxTokens
#[test]
fn test_budget_max_tokens() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_tokens: 1000,
        ..Default::default()
    }))
    .unwrap();

    b.record("root", Some(&usage(400, 100)), None, Duration::from_secs(1));
    assert!(b.exceeded().is_none(), "500 of 1000 must not trip");

    b.record("root", Some(&usage(400, 200)), None, Duration::from_secs(1));
    let breach = b.exceeded().expect("1100 of 1000 must trip");
    assert_eq!(breach.limit, BudgetLimit::Tokens);
    assert_eq!(breach.used, "1100 tokens");
    assert_eq!(breach.max, "1000 tokens");
}

// Go TestBudgetTokensIncludeCache
#[test]
fn test_budget_tokens_include_cache() {
    let cases: &[(&str, Usage, i64)] = &[
        ("fresh input and output", usage(100, 50), 150),
        (
            "cache read only",
            Usage {
                cached_input_tokens: 1000,
                ..Default::default()
            },
            1000,
        ),
        (
            "cache write only",
            Usage {
                cache_write_tokens: 1000,
                ..Default::default()
            },
            1000,
        ),
        (
            "mixed input buckets",
            Usage {
                input_tokens: 100,
                output_tokens: 50,
                cached_input_tokens: 10000,
                cache_write_tokens: 2000,
                ..Default::default()
            },
            12150,
        ),
        (
            "reasoning already included in output",
            Usage {
                input_tokens: 100,
                output_tokens: 50,
                cached_input_tokens: 10000,
                cache_write_tokens: 2000,
                reasoning_tokens: 40,
                ..Default::default()
            },
            12150,
        ),
    ];
    for (name, u, tokens) in cases {
        let b = new_budget_tracker(Some(&BudgetConfig {
            max_tokens: *tokens,
            ..Default::default()
        }))
        .unwrap();
        b.record("root", Some(u), None, Duration::from_secs(1));

        let snapshot = b.snapshot();
        assert_eq!(snapshot.tokens, *tokens, "{name}");
        assert_eq!(snapshot.per_agent.len(), 1, "{name}");
        assert_eq!(snapshot.per_agent[0].agent_name, "root");
        assert_eq!(snapshot.per_agent[0].tokens, *tokens);

        let breach = b
            .exceeded()
            .unwrap_or_else(|| panic!("{name}: reaching the token limit must trip the budget"));
        assert_eq!(breach.limit, BudgetLimit::Tokens);
    }
}

// Go TestBudgetTokensAreMonotonicAndCountBothDirections
#[test]
fn test_budget_tokens_are_monotonic_and_count_both_directions() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_tokens: 100,
        ..Default::default()
    }))
    .unwrap();
    for _ in 0..10 {
        b.record("root", Some(&usage(3, 2)), None, Duration::from_secs(1));
    }
    assert_eq!(
        b.snapshot().tokens,
        50,
        "10 turns x (3 in + 2 out) must accumulate to 50"
    );
    assert!(b.exceeded().is_none());

    for _ in 0..11 {
        b.record("root", Some(&usage(3, 2)), None, Duration::from_secs(1));
    }
    assert_eq!(b.snapshot().tokens, 105);
    assert!(b.exceeded().is_some());
}

// Go TestBudgetMaxTime
#[test]
fn test_budget_max_time() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_time: BudgetDuration::from_secs(10 * 60),
        ..Default::default()
    }))
    .unwrap();

    b.record(
        "root",
        Some(&usage(0, 0)),
        None,
        Duration::from_secs(9 * 60),
    );
    assert!(
        b.exceeded().is_none(),
        "9m of active work in a 10m budget must not trip"
    );

    b.record(
        "root",
        Some(&usage(0, 0)),
        None,
        Duration::from_secs(2 * 60),
    );
    let breach = b
        .exceeded()
        .expect("11m of active work must trip a 10m budget");
    assert_eq!(breach.limit, BudgetLimit::Time);
    assert_eq!(breach.used, "11m0s");
    assert_eq!(breach.max, "10m0s");
}

// Go TestBudgetMaxTimeIgnoresIdleTime
#[test]
fn test_budget_max_time_ignores_idle_time() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_time: BudgetDuration::from_secs(60),
        ..Default::default()
    }))
    .unwrap();
    b.record("root", Some(&usage(0, 0)), None, Duration::from_secs(2));
    b.record("root", Some(&usage(0, 0)), None, Duration::from_secs(3));
    assert_eq!(
        b.snapshot().elapsed,
        Duration::from_secs(5),
        "only active turn time counts, not wall-clock since the session began"
    );
    assert!(b.exceeded().is_none());
}

// Go TestBudgetUnsetLimitsNeverTrip
#[test]
fn test_budget_unset_limits_never_trip() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_time: BudgetDuration::from_secs(3600),
        ..Default::default()
    }))
    .unwrap();
    b.record(
        "root",
        Some(&usage(1_000_000, 1_000_000)),
        cost(999.0),
        Duration::from_secs(1),
    );
    assert!(
        b.exceeded().is_none(),
        "only max_time is set; cost and tokens must be ignored"
    );
}

// Go TestBudgetUnpricedSpendIsFlaggedNotCountedAsFree
#[test]
fn test_budget_unpriced_spend_is_flagged_not_counted_as_free() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 0.50,
        ..Default::default()
    }))
    .unwrap();

    b.record(
        "root",
        Some(&usage(5000, 5000)),
        None,
        Duration::from_secs(1),
    );
    assert!(
        b.unpriced_spend(),
        "usage with no price must flag the run as unpriced"
    );
    assert_eq!(
        b.snapshot().cost,
        0.0,
        "unpriceable spend must not invent a number"
    );
    assert!(
        b.exceeded().is_none(),
        "unpriced spend cannot trip a cost ceiling"
    );
    assert!(b.snapshot().unpriced);
}

// Go TestBudgetPricedFreeCallIsNotUnpriced
#[test]
fn test_budget_priced_free_call_is_not_unpriced() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 0.50,
        ..Default::default()
    }))
    .unwrap();
    b.record(
        "root",
        Some(&usage(10, 0)),
        cost(0.0),
        Duration::from_secs(1),
    );
    assert!(!b.unpriced_spend(), "a priced free call is not unpriced");
    assert!(!b.snapshot().unpriced);
}

// Go TestBudgetUnpricedIrrelevantWithoutCostLimit
#[test]
fn test_budget_unpriced_irrelevant_without_cost_limit() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_tokens: 1000,
        ..Default::default()
    }))
    .unwrap();
    b.record("root", Some(&usage(10, 0)), None, Duration::from_secs(1));
    assert!(
        !b.unpriced_spend(),
        "no max_cost means unpriced spend is not a problem"
    );
}

// Go TestBudgetReportsCostFirstWhenSeveralTrip
#[test]
fn test_budget_reports_cost_first_when_several_trip() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 0.10,
        max_tokens: 10,
        max_time: BudgetDuration::from_secs(60),
    }))
    .unwrap();
    b.record(
        "root",
        Some(&usage(100, 100)),
        cost(5.0),
        Duration::from_secs(1),
    );

    let breach = b.exceeded().expect("several ceilings trip");
    assert_eq!(breach.limit, BudgetLimit::Cost);
}

// Go TestBudgetSnapshotReportsLimitsAndTotals
#[test]
fn test_budget_snapshot_reports_limits_and_totals() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 2.0,
        max_tokens: 1000,
        max_time: BudgetDuration::from_secs(10 * 60),
    }))
    .unwrap();
    b.record(
        "root",
        Some(&usage(30, 20)),
        cost(0.25),
        Duration::from_secs(1),
    );

    let s = b.snapshot();
    assert!(approx(0.25, s.cost, 1e-9));
    assert!(approx(2.0, s.max_cost, 1e-9));
    assert_eq!(s.tokens, 50);
    assert_eq!(s.max_tokens, 1000);
    assert_eq!(
        s.elapsed,
        Duration::from_secs(1),
        "Elapsed is accumulated active time"
    );
    assert_eq!(s.max_time, Duration::from_secs(10 * 60));
}

// Go TestBudgetTrackerIsConcurrencySafe
#[test]
fn test_budget_tracker_is_concurrency_safe() {
    let b = Arc::new(
        new_budget_tracker(Some(&BudgetConfig {
            max_cost: 1000.0,
            ..Default::default()
        }))
        .unwrap(),
    );

    std::thread::scope(|s| {
        for _ in 0..8 {
            let b = b.clone();
            s.spawn(move || {
                for _ in 0..50 {
                    b.record(
                        "root",
                        Some(&usage(1, 1)),
                        cost(0.01),
                        Duration::from_secs(1),
                    );
                    b.exceeded();
                    b.snapshot();
                }
            });
        }
    });

    let s = b.snapshot();
    assert_eq!(s.tokens, 800, "8 threads x 50 turns x 2 tokens");
    assert!(approx(4.0, s.cost, 1e-6), "8 x 50 x $0.01");
}

// Go TestBudgetRecordToleratesNilUsage
#[test]
fn test_budget_record_tolerates_nil_usage() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_tokens: 10,
        ..Default::default()
    }))
    .unwrap();
    b.record("root", None, None, Duration::from_secs(1));
    assert_eq!(b.snapshot().tokens, 0);
}

// Go TestBudgetPerAgentBreakdown
#[test]
fn test_budget_per_agent_breakdown() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 10.0,
        ..Default::default()
    }))
    .unwrap();

    b.record(
        "root",
        Some(&usage(100, 100)),
        cost(0.02),
        Duration::from_secs(2),
    );
    b.record(
        "developer",
        Some(&usage(300, 300)),
        cost(0.09),
        Duration::from_secs(5),
    );
    b.record(
        "root",
        Some(&usage(50, 50)),
        cost(0.01),
        Duration::from_secs(1),
    );

    let per = b.snapshot().per_agent;
    assert_eq!(per.len(), 2);

    assert_eq!(per[0].agent_name, "developer");
    assert!(approx(0.09, per[0].cost, 1e-9));
    assert_eq!(per[0].tokens, 600);
    assert_eq!(per[0].active, Duration::from_secs(5));

    assert_eq!(per[1].agent_name, "root");
    assert!(approx(0.03, per[1].cost, 1e-9));
    assert_eq!(per[1].tokens, 300);
    assert_eq!(per[1].active, Duration::from_secs(3));

    let s = b.snapshot();
    assert!(approx(per[0].cost + per[1].cost, s.cost, 1e-9));
    assert_eq!(per[0].tokens + per[1].tokens, s.tokens);
}

// Go TestBudgetPerAgentEmptyBeforeSpend
#[test]
fn test_budget_per_agent_empty_before_spend() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_cost: 1.0,
        ..Default::default()
    }))
    .unwrap();
    assert!(b.snapshot().per_agent.is_empty());
}

// Go budgetSetFixture
fn budget_set_fixture() -> BudgetSet {
    let mut named = BTreeMap::new();
    named.insert(
        "tight".to_string(),
        BudgetConfig {
            max_cost: 0.10,
            ..Default::default()
        },
    );
    named.insert(
        "roomy".to_string(),
        BudgetConfig {
            max_tokens: 1_000_000,
            ..Default::default()
        },
    );
    named.insert(
        "unused".to_string(),
        BudgetConfig {
            max_cost: 99.0,
            ..Default::default()
        },
    );
    let mut agent_budgets = BTreeMap::new();
    agent_budgets.insert("root".to_string(), vec!["tight".to_string()]);
    agent_budgets.insert(
        "developer".to_string(),
        vec!["tight".to_string(), "roomy".to_string()],
    );
    new_budget_set(
        Some(&BudgetConfig {
            max_cost: 1.00,
            ..Default::default()
        }),
        &named,
        &agent_budgets,
    )
    .expect("fixture must install")
}

// Go TestBudgetSetNamedBudgetIsSharedNotCopied
#[test]
fn test_budget_set_named_budget_is_shared_not_copied() {
    let s = budget_set_fixture();

    for agent in ["root", "developer"] {
        for nt in s.budgets_for(agent) {
            nt.tracker.record(
                agent,
                Some(&usage(0, 10)),
                cost(0.04),
                Duration::from_secs(1),
            );
        }
    }

    let tight = s.trackers.get("tight").unwrap();
    assert!(
        approx(0.08, tight.snapshot().cost, 1e-9),
        "a named budget must be one shared pot across referencing agents"
    );
    assert!(
        s.exceeded_for("root").is_none(),
        "$0.08 of $0.10 must not trip"
    );

    for nt in s.budgets_for("root") {
        nt.tracker.record(
            "root",
            Some(&usage(0, 10)),
            cost(0.04),
            Duration::from_secs(1),
        );
    }
    for agent in ["root", "developer"] {
        let br = s
            .exceeded_for(agent)
            .unwrap_or_else(|| panic!("shared pot exhausted must trip for {agent}"));
        assert_eq!(br.budget, "tight");
        assert_eq!(br.limit, BudgetLimit::Cost);
    }
}

// Go TestBudgetSetChargesEveryReferencedBudget
#[test]
fn test_budget_set_charges_every_referenced_budget() {
    let s = budget_set_fixture();

    let names: Vec<&str> = s
        .budgets_for("developer")
        .iter()
        .map(|nt| nt.name)
        .collect();
    assert_eq!(
        names,
        vec![RUN_BUDGET_NAME, "tight", "roomy"],
        "developer draws on the run-wide budget and both of its named budgets"
    );

    let names: Vec<&str> = s.budgets_for("root").iter().map(|nt| nt.name).collect();
    assert_eq!(names, vec![RUN_BUDGET_NAME, "tight"]);
}

// Go TestBudgetSetUndeclaredAgentUsesRunBudget
#[test]
fn test_budget_set_undeclared_agent_uses_run_budget() {
    let s = budget_set_fixture();
    let nts = s.budgets_for("some-other-agent");
    assert_eq!(nts.len(), 1);
    assert_eq!(nts[0].name, RUN_BUDGET_NAME);
}

// Go TestBudgetSetSkipsUnreferencedBudgets
#[test]
fn test_budget_set_skips_unreferenced_budgets() {
    let s = budget_set_fixture();
    assert!(!s.trackers.contains_key("unused"));
    assert!(!s.order.contains(&"unused".to_string()));
}

// Go TestBudgetSetOrderIsStable
#[test]
fn test_budget_set_order_is_stable() {
    let s = budget_set_fixture();
    assert_eq!(
        s.order,
        vec![
            RUN_BUDGET_NAME.to_string(),
            "roomy".to_string(),
            "tight".to_string()
        ]
    );
}

// Go TestBudgetSetRunWideBudgetTrips
#[test]
fn test_budget_set_run_wide_budget_trips() {
    let mut named = BTreeMap::new();
    named.insert(
        "roomy".to_string(),
        BudgetConfig {
            max_cost: 100.0,
            ..Default::default()
        },
    );
    let mut agent_budgets = BTreeMap::new();
    agent_budgets.insert("root".to_string(), vec!["roomy".to_string()]);
    let s = new_budget_set(
        Some(&BudgetConfig {
            max_cost: 0.05,
            ..Default::default()
        }),
        &named,
        &agent_budgets,
    )
    .unwrap();
    for nt in s.budgets_for("root") {
        nt.tracker.record(
            "root",
            Some(&usage(0, 10)),
            cost(0.06),
            Duration::from_secs(1),
        );
    }
    let br = s.exceeded_for("root").expect("run-wide ceiling must trip");
    assert_eq!(br.budget, RUN_BUDGET_NAME);
    assert!(br.message().contains("budget.max_cost"));
}

// Go TestBudgetBreachConfigPath
#[test]
fn test_budget_breach_config_path() {
    let breach = |budget: &str, limit: BudgetLimit| BudgetBreach {
        budget: budget.to_string(),
        limit,
        used: String::new(),
        max: String::new(),
    };
    assert_eq!(
        "budget.max_cost",
        breach(RUN_BUDGET_NAME, BudgetLimit::Cost).config_path()
    );
    assert_eq!(
        "budgets.tight.max_tokens",
        breach("tight", BudgetLimit::Tokens).config_path()
    );
    assert_eq!(
        "budget.max_cost",
        breach("", BudgetLimit::Cost).config_path()
    );
}

// Go TestBudgetSetNilWhenNothingConfigured
#[test]
fn test_budget_set_nil_when_nothing_configured() {
    assert!(new_budget_set(None, &BTreeMap::new(), &BTreeMap::new()).is_none());
    assert!(
        new_budget_set(
            Some(&BudgetConfig::default()),
            &BTreeMap::new(),
            &BTreeMap::new()
        )
        .is_none()
    );
    let mut named = BTreeMap::new();
    named.insert(
        "x".to_string(),
        BudgetConfig {
            max_cost: 1.0,
            ..Default::default()
        },
    );
    assert!(new_budget_set(None, &named, &BTreeMap::new()).is_none());
}

// Go TestBudgetSetSnapshotPerBudget
#[test]
fn test_budget_set_snapshot_per_budget() {
    let s = budget_set_fixture();
    for nt in s.budgets_for("developer") {
        nt.tracker.record(
            "developer",
            Some(&usage(5, 5)),
            cost(0.02),
            Duration::from_secs(1),
        );
    }

    let snaps = s.snapshot();
    assert_eq!(snaps.len(), 3);
    assert_eq!(snaps[0].name, RUN_BUDGET_NAME);
    assert_eq!(snaps[1].name, "roomy");
    assert_eq!(snaps[2].name, "tight");

    assert!(approx(0.02, snaps[0].snapshot.cost, 1e-9));
    assert!(approx(1.00, snaps[0].snapshot.max_cost, 1e-9));
    assert_eq!(snaps[1].snapshot.tokens, 10);
    assert!(approx(0.10, snaps[2].snapshot.max_cost, 1e-9));
}

// Go TestBudgetConfigIsZero
#[test]
fn test_budget_config_is_zero() {
    assert!(BudgetConfig::is_zero(None));
    assert!(BudgetConfig::is_zero(Some(&BudgetConfig::default())));
    assert!(!BudgetConfig::is_zero(Some(&BudgetConfig {
        max_cost: 0.5,
        ..Default::default()
    })));
    assert!(!BudgetConfig::is_zero(Some(&BudgetConfig {
        max_tokens: 1,
        ..Default::default()
    })));
    assert!(!BudgetConfig::is_zero(Some(&BudgetConfig {
        max_time: BudgetDuration::from_secs(1),
        ..Default::default()
    })));
}

// Go TestBudgetTokensSaturate
#[test]
fn test_budget_tokens_saturate() {
    let cases: &[(&str, Vec<Usage>)] = &[
        (
            "single record",
            vec![Usage {
                input_tokens: i64::MAX,
                output_tokens: 1,
                ..Default::default()
            }],
        ),
        (
            "cached prompt",
            vec![Usage {
                input_tokens: i64::MAX - 1,
                cached_input_tokens: 1,
                cache_write_tokens: 1,
                ..Default::default()
            }],
        ),
        (
            "multiple records",
            vec![
                Usage {
                    input_tokens: i64::MAX - 1,
                    ..Default::default()
                },
                Usage {
                    output_tokens: 2,
                    ..Default::default()
                },
            ],
        ),
    ];
    for (name, usages) in cases {
        let b = new_budget_tracker(Some(&BudgetConfig {
            max_tokens: 10,
            ..Default::default()
        }))
        .unwrap();
        for u in usages {
            b.record("root", Some(u), None, Duration::ZERO);
        }
        let snapshot = b.snapshot();
        assert_eq!(snapshot.tokens, i64::MAX, "{name}");
        assert_eq!(snapshot.per_agent.len(), 1, "{name}");
        assert_eq!(snapshot.per_agent[0].tokens, i64::MAX, "{name}");
        assert!(b.exceeded().is_some(), "{name}");
        b.record("child", Some(&usage(1, 0)), None, Duration::ZERO);
        assert_eq!(b.snapshot().tokens, i64::MAX, "{name}");
        assert!(b.exceeded().is_some(), "{name}");
    }
}

// Go TestSharedBudgetCostOverflowSaturates
#[test]
fn test_shared_budget_cost_overflow_saturates() {
    let b = new_budget_tracker(Some(&BudgetConfig {
        max_tokens: 100,
        ..Default::default()
    }))
    .unwrap();
    for _ in 0..2 {
        b.record("root", Some(&usage(1, 0)), cost(f64::MAX), Duration::ZERO);
    }
    let snapshot = b.snapshot();
    assert_eq!(snapshot.cost, f64::MAX);
    assert_eq!(snapshot.per_agent[0].cost, f64::MAX);
    assert!(snapshot.unpriced);
    assert_eq!(snapshot.tokens, 2);
}

// Go TestBudgetUsageAttempts
#[test]
fn test_budget_usage_attempts() {
    let terminal = Usage {
        input_tokens: 10,
        output_tokens: 1,
        cached_input_tokens: 5,
        cache_write_tokens: 6,
        ..Default::default()
    };
    let before = terminal.clone();
    let cases: &[(&str, Option<Usage>, Vec<UsageAttempt>, i64)] = &[
        ("ordinary response", Some(terminal.clone()), vec![], 22),
        (
            "attempts replace terminal usage",
            Some(terminal.clone()),
            vec![
                UsageAttempt {
                    billed: true,
                    input_tokens: 60,
                    output_tokens: 2,
                    cached_input_tokens: 3,
                    cache_write_tokens: 4,
                    ..Default::default()
                },
                UsageAttempt {
                    billed: true,
                    input_tokens: 10,
                    output_tokens: 1,
                    cached_input_tokens: 5,
                    cache_write_tokens: 6,
                    ..Default::default()
                },
            ],
            91,
        ),
        (
            "unbilled refusals still consume tokens",
            Some(terminal.clone()),
            vec![
                UsageAttempt {
                    input_tokens: 60,
                    cached_input_tokens: 3,
                    cache_write_tokens: 4,
                    ..Default::default()
                },
                UsageAttempt {
                    billed: true,
                    input_tokens: 10,
                    output_tokens: 1,
                    cached_input_tokens: 5,
                    cache_write_tokens: 6,
                    ..Default::default()
                },
            ],
            89,
        ),
        (
            "attempts without terminal usage",
            None,
            vec![UsageAttempt {
                billed: true,
                input_tokens: 5,
                output_tokens: 2,
                ..Default::default()
            }],
            7,
        ),
        (
            "negative reports cannot offset spend",
            Some(terminal.clone()),
            vec![
                UsageAttempt {
                    input_tokens: 10,
                    output_tokens: -20,
                    ..Default::default()
                },
                UsageAttempt {
                    input_tokens: 10,
                    ..Default::default()
                },
            ],
            20,
        ),
        (
            "attempt overflow saturates",
            Some(terminal.clone()),
            vec![
                UsageAttempt {
                    input_tokens: i64::MAX,
                    ..Default::default()
                },
                UsageAttempt {
                    input_tokens: 1,
                    output_tokens: 1,
                    ..Default::default()
                },
            ],
            i64::MAX,
        ),
    ];
    for (name, u, attempts, tokens) in cases {
        let b = new_budget_tracker(Some(&BudgetConfig {
            max_tokens: *tokens,
            ..Default::default()
        }))
        .unwrap();
        let charged = budget_usage(u.as_ref(), attempts);
        b.record("root", charged.as_ref(), cost(0.0), Duration::ZERO);
        assert_eq!(b.snapshot().tokens, *tokens, "{name}");
        assert!(b.exceeded().is_some(), "{name}");
        assert_eq!(
            terminal, before,
            "{name}: budget_usage must not mutate the terminal usage"
        );
    }
}
