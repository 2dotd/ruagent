use super::*;
use ruagent_runtime::runtime::event::Event;

fn feed_budget(s: &mut TestSidebar, budgets: Vec<serde_json::Value>) {
    // Wire tolerance: partial JSON (the Go omitempty shape) deserializes
    // with defaults, exactly as a runtime-emitted event would.
    let budgets = budgets
        .iter()
        .map(|v| serde_json::from_value::<BudgetStatus>(v.clone()).unwrap())
        .collect();
    s.update(Box::new(Event::BudgetUsage {
        ctx: AgentContext::new("root"),
        session_id: "s1".to_string(),
        budgets,
    }));
}

#[test]
fn test_budget_line_absent_when_unbudgeted() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    m.record_usage_tokens("s1", "root", 5000, 3000);
    assert!(!ansi_strip(&m.token_usage(60)).contains("/$"));
}

#[test]
fn test_budget_line_shows_ceilings_at_zero() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({
            "name": "run",
            "max_cost": 0.50,
            "max_tokens": 100000,
            "max_time_seconds": 120,
        })],
    );

    let out = ansi_strip(&m.token_usage(60));
    assert!(out.contains("run"));
    assert!(out.contains("$0.00/$0.50"));
    assert!(out.contains("/100.0K"));
    assert!(out.contains("/2m"));
}

#[test]
fn test_format_budget_duration() {
    let cases = [
        (0.0, "0s"),
        (45.0, "45s"),
        (60.0, "1m"),
        (134.0, "2m14s"),
        (600.0, "10m"),
        (3600.0, "1h"),
        (5400.0, "1h30m"),
    ];
    for (seconds, want) in cases {
        assert_eq!(want, format_budget_duration(seconds));
    }
}

#[test]
fn test_budget_line_shows_each_budget_by_name() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![
            serde_json::json!({"name": "run", "cost": 0.12, "max_cost": 0.50}),
            serde_json::json!({"name": "shell-work", "cost": 0.09, "max_cost": 0.10}),
        ],
    );

    let out = ansi_strip(&m.token_usage(80));
    assert!(out.contains("run"));
    assert!(out.contains("$0.12/$0.50"));
    assert!(out.contains("shell-work"));
    assert!(out.contains("$0.09/$0.10"));
    assert!(out.find("run").unwrap() < out.find("shell-work").unwrap());
}

#[test]
fn test_budget_line_omits_per_agent_breakdown() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({
            "name": "run",
            "cost": 0.12,
            "max_cost": 0.50,
            "per_agent": [
                {"agent_name": "developer", "cost": 0.09, "tokens": 8000, "active_seconds": 72},
                {"agent_name": "solo-agent", "cost": 0.03, "tokens": 4300, "active_seconds": 62},
            ],
        })],
    );

    let out = ansi_strip(&m.token_usage(80));
    assert!(out.contains("$0.12/$0.50"));
    assert!(!out.contains("solo-agent"));
}

#[test]
fn test_budget_line_sub_cent_uses_precise_format() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({"name": "run", "cost": 0.0012, "max_cost": 0.05})],
    );

    let out = ansi_strip(&m.token_usage(60));
    assert!(out.contains("$0.0012"));
}

#[test]
fn test_budget_line_tokens_only_budget_omits_cost() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({"name": "roomy", "tokens": 500, "max_tokens": 1000})],
    );

    let out = ansi_strip(&m.token_usage(80));
    let row = out.split('\n').find(|l| l.contains("roomy")).expect("row rendered");
    assert!(row.contains("500/1.0K"));
    assert!(!row.contains('$'));
}

#[test]
fn test_budget_line_marks_unpriced_spend() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({"name": "run", "cost": 0.0, "max_cost": 0.50, "unpriced": true})],
    );
    assert!(ansi_strip(&m.token_usage(80)).contains("unpriced spend"));
}

#[test]
fn test_budget_line_updates_live() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("s1", "root");
    feed_budget(
        &mut m,
        vec![serde_json::json!({"name": "run", "cost": 0.01, "max_cost": 0.50})],
    );
    assert!(ansi_strip(&m.token_usage(60)).contains("$0.01/$0.50"));

    feed_budget(
        &mut m,
        vec![serde_json::json!({"name": "run", "cost": 0.44, "max_cost": 0.50})],
    );
    let out = ansi_strip(&m.token_usage(60));
    assert!(out.contains("$0.44/$0.50"));
    assert!(!out.contains("$0.01/$0.50"));
}
