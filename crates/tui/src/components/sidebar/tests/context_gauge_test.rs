use super::*;
use crate::messages::StreamCancelledMsg;
use crate::styles::ContextGaugeLevel;
use ruagent_runtime::runtime::event::Event;

#[test]
fn test_usage_stats_context_gauge_level_escalates() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");

    m.record_usage("session-1", "root", 50_000, 100_000);
    assert_eq!(ContextGaugeLevel::Normal, m.compute_usage_stats().context_level);

    m.record_usage("session-1", "root", 70_000, 100_000);
    assert_eq!(ContextGaugeLevel::Warning, m.compute_usage_stats().context_level);

    m.record_usage("session-1", "root", 90_000, 100_000);
    assert_eq!(ContextGaugeLevel::Critical, m.compute_usage_stats().context_level);
}

#[test]
fn test_usage_stats_context_gauge_level_honors_configured_threshold() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage_with_threshold("session-1", "root", 50_000, 100_000, 0.5);
    assert_eq!(ContextGaugeLevel::Critical, m.compute_usage_stats().context_level);
}

#[test]
fn test_agent_context_gauge_level_per_agent_snapshots() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage("session-root", "root", 20_000, 100_000);
    m.record_usage_with_threshold("session-child", "developer", 88_000, 100_000, 0.9);

    assert_eq!(ContextGaugeLevel::Normal, m.agent_context_gauge_level("root"));
    assert_eq!(ContextGaugeLevel::Critical, m.agent_context_gauge_level("developer"));
    assert_eq!(ContextGaugeLevel::Normal, m.agent_context_gauge_level("idle"));
}

#[test]
fn test_token_usage_line_compacting_indicator() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage("session-1", "root", 30_000, 100_000);
    m.spinner_active = true;

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "session-1".to_string(),
        status: "started".to_string(),
        outcome: String::new(),
    }));
    assert!(m.compacting);
    let line = ansi_strip(&m.token_usage_line());
    assert!(line.contains("(compacting…)"));
    assert!(!line.contains('%'));

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "session-1".to_string(),
        status: "completed".to_string(),
        outcome: "applied".to_string(),
    }));
    assert!(!m.compacting);
    let line = ansi_strip(&m.token_usage_line());
    assert!(line.contains("(30%)"));
    assert!(!line.contains("compacting"));
}

#[test]
fn test_stream_cancel_clears_compacting() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.compacting = true;
    m.update(Box::new(StreamCancelledMsg { show_message: false }));
    assert!(!m.compacting);
}

#[test]
fn test_compacting_gauge_ignores_other_sessions() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.spinner_active = true;

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "background-1".to_string(),
        status: "started".to_string(),
        outcome: String::new(),
    }));
    assert!(!m.compacting);

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "session-1".to_string(),
        status: "started".to_string(),
        outcome: String::new(),
    }));
    assert!(m.compacting);

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "background-1".to_string(),
        status: "completed".to_string(),
        outcome: "applied".to_string(),
    }));
    assert!(m.compacting);

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "session-1".to_string(),
        status: "completed".to_string(),
        outcome: "applied".to_string(),
    }));
    assert!(!m.compacting);
}

#[test]
fn test_compacting_gauge_before_any_session_known() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.working_agent = "root".to_string();
    m.spinner_active = true;

    m.update(Box::new(Event::SessionCompaction {
        ctx: AgentContext::new("root"),
        session_id: "session-1".to_string(),
        status: "started".to_string(),
        outcome: String::new(),
    }));
    assert!(m.compacting);
}
