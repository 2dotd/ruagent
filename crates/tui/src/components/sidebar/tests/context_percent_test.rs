use super::*;

#[test]
fn test_context_percent_single_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage("session-1", "root", 10_000, 100_000);
    assert_eq!("10%", m.context_percent());
}

#[test]
fn test_context_percent_tracks_active_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage("session-root", "root", 30_000, 100_000);

    m.start_stream("session-child", "developer");
    m.record_usage("session-child", "developer", 10_000, 200_000);
    assert_eq!("5%", m.context_percent());

    m.stop_stream();
    assert_eq!("30%", m.context_percent());
}

#[test]
fn test_context_percent_no_context_limit() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-1", "root");
    m.record_usage("session-1", "root", 10_000, 0);
    assert!(m.context_percent().is_empty());
}

#[test]
fn test_context_percent_empty_usage() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    let m = Sidebar::new(AnimRuntime::new(), ss);
    assert!(m.context_percent().is_empty());
}

#[test]
fn test_context_percent_fallback_to_single_session() {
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
                context_length: 10_000,
                context_limit: 100_000,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    assert_eq!("10%", m.context_percent());
}

#[test]
fn test_context_percent_stable_during_sub_agent() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("session-root", "root");
    m.record_usage("session-root", "root", 30_000, 100_000);
    m.start_stream("session-child", "developer");
    m.record_usage("session-child", "developer", 50_000, 100_000);
    m.current_agent = "root".to_string();

    for _ in 0..100 {
        assert_eq!("50%", m.context_percent());
    }
}

#[test]
fn test_context_percent_round_trip_delegations() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_test_sidebar();
    m.start_stream("parent-session", "root");
    m.record_usage("parent-session", "root", 30_000, 100_000);
    assert_eq!("30%", m.context_percent());

    m.start_stream("child-session-1", "developer");
    m.record_usage("child-session-1", "developer", 10_000, 200_000);
    assert_eq!("5%", m.context_percent());

    m.stop_stream();
    assert_eq!("30%", m.context_percent());

    m.start_stream("child-session-2", "researcher");
    m.record_usage("child-session-2", "researcher", 80_000, 100_000);
    assert_eq!("80%", m.context_percent());

    m.stop_stream();
    assert_eq!("30%", m.context_percent());

    m.record_usage("parent-session", "root", 40_000, 100_000);
    assert_eq!("40%", m.context_percent());

    m.stop_stream();
    assert_eq!("40%", m.context_percent());
}
