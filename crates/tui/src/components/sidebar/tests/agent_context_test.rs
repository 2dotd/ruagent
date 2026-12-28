use super::*;
use ruagent_runtime::runtime::event::Event;

#[test]
fn test_agent_roster_shows_per_agent_context_percent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("developer", "openai", "gpt-5.4", "off"),
            agent_details("idle", "openai", "gpt-4o", "off"),
        ],
    );

    record_agent_usage(&mut m, "session-root", "root", 30_000, 100_000);
    record_agent_usage(&mut m, "session-child", "developer", 42_000, 100_000);

    assert!(agent_metrics(&mut m, "root").contains("Ctx 30%"));
    let (_, root_line2) = agent_lines(&mut m, "root");
    assert!(root_line2.contains("anthropic/opus"));

    assert!(agent_metrics(&mut m, "developer").contains("Ctx 42%"));

    let idle_metrics = agent_metrics(&mut m, "idle");
    assert!(idle_metrics.contains("Ctx —"));
    assert!(!idle_metrics.contains('%'));
}

#[test]
fn test_agent_context_percent_latest_snapshot_wins() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &[agent_details("root", "anthropic", "opus", "")]);
    record_agent_usage(&mut m, "session-1", "root", 80_000, 100_000);
    assert_eq!("80%", m.agent_context_percent("root"));

    record_agent_usage(&mut m, "session-2", "root", 10_000, 100_000);
    assert_eq!("10%", m.agent_context_percent("root"));
}

#[test]
fn test_agent_context_percent_unknown_limit() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &[agent_details("root", "anthropic", "opus", "")]);
    assert!(m.agent_context_percent("root").is_empty());

    record_agent_usage(&mut m, "session-1", "root", 30_000, 0);
    assert!(m.agent_context_percent("root").is_empty());

    let metrics = agent_metrics(&mut m, "root");
    assert!(metrics.contains("Context —"));
    assert!(!metrics.contains('%'));
}

#[test]
fn test_agent_context_percent_background_agent_usage() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("worker", "openai", "gpt-5.4", ""),
        ],
    );
    m.root_session_id = "session-root".to_string();
    record_agent_usage(&mut m, "session-root", "root", 20_000, 100_000);
    record_agent_usage(&mut m, "bg-session", "worker", 55_000, 100_000);

    assert!(agent_metrics(&mut m, "worker").contains("Context 55%"));
    assert_eq!("20%", m.context_percent());
}

#[test]
fn test_agent_card_metric_lines_fit_narrow_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        MIN_WIDTH,
        &[agent_details("root", "anthropic", "claude-sonnet-4-6", "high")],
    );
    record_agent_usage(&mut m, "session-1", "root", 100_000, 100_000);

    let cw = m.content_width(false);
    let card = agent_card(&mut m, "root");
    assert!(!card.is_empty());
    for line in &card {
        assert!(ansi_width(line) <= cw, "line overflows: {line:?}");
    }
    let metrics = card[2..].join("\n");
    assert!(metrics.contains("Eff high"));
    assert!(!metrics.contains(&gauge_pattern(4)));
    assert!(metrics.contains("Ctx 100%"));
}

#[test]
fn test_set_agent_info_updates_per_agent_context_limit() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    record_agent_usage(&mut m.model, "session-1", "root", 30, 100);
    assert_eq!("30%", m.agent_context_percent("root"));

    m.set_agent_info("root", "openai/gpt-5", "", 200, "", 0);
    assert_eq!("15%", m.context_percent());
    assert_eq!("15%", m.agent_context_percent("root"));
}

#[test]
fn test_set_token_usage_accounting_update_preserves_agent_context() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    record_agent_usage(&mut m.model, "session-1", "root", 30, 100);
    assert_eq!("30%", m.agent_context_percent("root"));

    m.set_token_usage(
        "session-1",
        "root",
        &Usage {
            cost: 0.42,
            ..Default::default()
        },
    );
    assert_eq!("30%", m.context_percent());
    assert_eq!("30%", m.agent_context_percent("root"));
}

#[test]
fn test_set_agent_info_updates_context_limit_after_same_session_handoff() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    record_agent_usage(&mut m.model, "session-1", "root", 30, 100);

    m.update(Box::new(Event::AgentInfo {
        ctx: AgentContext::new("helper"),
        session_id: "session-1".to_string(),
        model: "openai/gpt-5".to_string(),
        description: String::new(),
        welcome_message: String::new(),
        context_limit: 100,
    }));
    record_agent_usage(&mut m.model, "session-1", "helper", 30, 100);
    assert_eq!("30%", m.context_percent());
    assert_eq!("30%", m.agent_context_percent("helper"));

    m.update(Box::new(Event::AgentInfo {
        ctx: AgentContext::new("helper"),
        session_id: "session-1".to_string(),
        model: "openai/gpt-5".to_string(),
        description: String::new(),
        welcome_message: String::new(),
        context_limit: 200,
    }));
    assert_eq!("15%", m.context_percent());
    assert_eq!("15%", m.agent_context_percent("helper"));
}
