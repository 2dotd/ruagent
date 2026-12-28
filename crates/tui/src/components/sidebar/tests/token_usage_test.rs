use super::*;
use crate::styles::TOKEN_GLYPH;
use ruagent_runtime::runtime::local::LocalRuntime;

#[test]
fn test_token_usage_line_shows_compaction_cap() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.set_agent_info("root", "anthropic/claude", "", 16_000, "local/small", 128_000);
    assert!(ansi_strip(&m.token_usage_line()).contains("⚠ capped"));

    m.set_agent_info("root", "anthropic/claude", "", 128_000, "", 0);
    assert!(!ansi_strip(&m.token_usage_line()).contains("capped"));
}

#[test]
fn test_active_session_tokens_single_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage_tokens("session-1", "root", 5000, 3000);

    let (tokens, found) = m.active_session_tokens();
    assert!(found);
    assert_eq!(8000, tokens);
}

#[test]
fn test_active_session_tokens_tracks_active_sub_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage_tokens("session-root", "root", 20_000, 10_000);

    m.start_stream("session-child", "developer");
    m.record_usage_tokens("session-child", "developer", 8000, 2000);

    let (tokens, found) = m.active_session_tokens();
    assert!(found);
    assert_eq!(10_000, tokens);

    m.stop_stream();
    let (tokens, found) = m.active_session_tokens();
    assert!(found);
    assert_eq!(30_000, tokens);
}

#[test]
fn test_active_session_tokens_fallback_to_single_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_usage.insert(
        "session-1".to_string(),
        SessionUsage {
            usage: Usage {
                input_tokens: 5000,
                output_tokens: 5000,
                ..Default::default()
            },
            ..Default::default()
        },
    );

    let (tokens, found) = m.active_session_tokens();
    assert!(found);
    assert_eq!(10_000, tokens);
}

#[test]
fn test_active_session_tokens_empty() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let m = Sidebar::new(AnimRuntime::new(), ss);
    let (tokens, found) = m.active_session_tokens();
    assert!(!found);
    assert_eq!(0, tokens);
}

#[test]
fn test_active_session_tokens_stable_during_sub_agent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage_tokens("session-root", "root", 20_000, 10_000);
    m.start_stream("session-child", "developer");
    m.record_usage_tokens("session-child", "developer", 8000, 2000);
    m.current_agent = "root".to_string();

    for _ in 0..100 {
        let (tokens, found) = m.active_session_tokens();
        assert!(found);
        assert_eq!(10_000, tokens);
    }
}

#[test]
fn test_active_session_tokens_recovers_from_imbalanced_streams() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage_tokens("session-root", "root", 20_000, 10_000);
    m.start_stream("session-child", "developer");
    m.record_usage_tokens("session-child", "developer", 8000, 2000);

    m.reset_stream_tracking();
    m.start_stream("session-root", "root");
    m.record_usage_tokens("session-root", "root", 25_000, 10_000);
    m.stop_stream();

    let (tokens, found) = m.active_session_tokens();
    assert!(found);
    assert_eq!(35_000, tokens);
}

#[test]
fn test_token_usage_summary_single_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.set_token_usage(
        "session-1",
        "root",
        &Usage {
            input_tokens: 5000,
            output_tokens: 3000,
            context_length: 8000,
            context_limit: 100_000,
            cost: 0.05,
            ..Default::default()
        },
    );

    let summary = ansi_strip(&m.token_usage_summary());
    assert!(summary.contains("8.0K"));
    assert!(summary.contains("$0.05"));
    assert!(summary.contains("(8%)"));
    assert!(!summary.contains("sub-sessions"));
}

#[test]
fn test_token_usage_summary_multiple_sessions_shows_active_session_tokens() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.set_token_usage(
        "session-root",
        "root",
        &Usage {
            input_tokens: 20_000,
            output_tokens: 10_000,
            context_length: 30_000,
            context_limit: 100_000,
            cost: 0.10,
            ..Default::default()
        },
    );

    m.start_stream("session-child", "developer");
    m.set_token_usage(
        "session-child",
        "developer",
        &Usage {
            input_tokens: 8000,
            output_tokens: 2000,
            context_length: 10_000,
            context_limit: 200_000,
            cost: 0.05,
            ..Default::default()
        },
    );

    let summary = ansi_strip(&m.token_usage_summary());
    assert!(summary.contains("10.0K"));
    assert!(summary.contains("$0.15"));
    assert!(summary.contains("(5%)"));
    assert!(summary.contains("(1 sub-sessions)"));

    m.stop_stream();
    let summary = ansi_strip(&m.token_usage_summary());
    assert!(summary.contains("30.0K"));
    assert!(summary.contains("$0.15"));
    assert!(summary.contains("(30%)"));
}

#[test]
fn test_token_usage_summary_no_usage_yet_shows_zero_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let mut m = Sidebar::new(AnimRuntime::new(), ss);

    let summary = ansi_strip(&m.token_usage_summary());
    assert!(summary.contains(&format!("{TOKEN_GLYPH} 0")));
    assert!(summary.contains("$0.00"));
}

#[test]
fn test_token_usage_tab_shows_token_glyph() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage_tokens("session-1", "root", 5000, 3000);

    let out = ansi_strip(&m.token_usage(40));
    assert!(out.contains(TOKEN_GLYPH));
    assert!(out.contains("8.0K"));
}

fn sidebar_cost_item(agent_name: &str, cost: f64) -> SessionItem {
    SessionItem::message(SessionMessage {
        id: 0,
        agent_name: agent_name.to_string(),
        message: ChatMessage {
            role: MessageRole::Assistant,
            content: "done".to_string(),
            cost,
            ..Default::default()
        },
        implicit: false,
    })
}

#[test]
fn test_compute_usage_stats_restored_cost_does_not_decrease_after_compaction() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut sess = Session::new();
    sess.input_tokens = 800;
    sess.output_tokens = 200;
    sess.messages.push(sidebar_cost_item("root", 0.10));
    let mut sub = Session::new();
    sub.parent_id = sess.id.clone();
    sub.messages.push(sidebar_cost_item("developer", 0.05));
    sess.messages.push(SessionItem::sub_session(sub));

    let mut m = new_test_sidebar();
    m.load_from_session(&sess);
    assert!((m.compute_usage_stats().total_cost - 0.15).abs() < 1e-9);

    let mut comp = SessionItem::summary("summary", 0);
    comp.cost = 0.01;
    sess.apply_compaction(100, 0, comp);
    let u = LocalRuntime::session_usage(&sess, 100_000, 0.0);
    m.set_token_usage(
        &sess.id,
        "root",
        &Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            context_length: u.context_length,
            context_limit: u.context_limit,
            cost: u.cost,
            ..Default::default()
        },
    );
    assert!((m.compute_usage_stats().total_cost - 0.16).abs() < 1e-9);
}

#[test]
fn test_compute_usage_stats_live_sub_session_not_double_counted() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut root = Session::new();
    root.messages.push(sidebar_cost_item("root", 0.10));

    let mut m = new_test_sidebar();
    m.start_stream(&root.id, "root");
    let u_root = LocalRuntime::session_usage(&root, 100_000, 0.0);
    m.set_token_usage(
        &root.id,
        "root",
        &Usage {
            input_tokens: u_root.input_tokens,
            output_tokens: u_root.output_tokens,
            context_length: u_root.context_length,
            context_limit: u_root.context_limit,
            cost: u_root.cost,
            ..Default::default()
        },
    );

    let mut child = Session::new();
    child.parent_id = root.id.clone();
    child.messages.push(sidebar_cost_item("developer", 0.05));
    m.start_stream(&child.id, "developer");
    let u_child = LocalRuntime::session_usage(&child, 100_000, 0.0);
    m.set_token_usage(
        &child.id,
        "developer",
        &Usage {
            input_tokens: u_child.input_tokens,
            output_tokens: u_child.output_tokens,
            context_length: u_child.context_length,
            context_limit: u_child.context_limit,
            cost: u_child.cost,
            ..Default::default()
        },
    );
    assert!((m.compute_usage_stats().total_cost - 0.15).abs() < 1e-9);

    m.stop_stream();
    root.add_live_sub_session(child);
    let u_root2 = LocalRuntime::session_usage(&root, 100_000, 0.0);
    m.set_token_usage(
        &root.id,
        "root",
        &Usage {
            input_tokens: u_root2.input_tokens,
            output_tokens: u_root2.output_tokens,
            context_length: u_root2.context_length,
            context_limit: u_root2.context_limit,
            cost: u_root2.cost,
            ..Default::default()
        },
    );
    assert!((m.compute_usage_stats().total_cost - 0.15).abs() < 1e-9);
}
