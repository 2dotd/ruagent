use super::*;

#[test]
fn test_active_agents_only_filters_roster_to_session_participants() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    record_agent_usage_with_cost(&mut m, "s-planner", "planner", 10_000, 100_000, 0.01);

    assert_eq!(vec!["root", "planner", "reviewer"], roster_owners(&mut m));

    m.set_active_agents_only(true);
    assert_eq!(vec!["root", "planner"], roster_owners(&mut m));

    m.set_active_agents_only(false);
    assert_eq!(vec!["root", "planner", "reviewer"], roster_owners(&mut m));
}

#[test]
fn test_active_agents_only_current_agent_fallback() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    m.set_active_agents_only(true);

    assert_eq!(vec!["root"], roster_owners(&mut m));

    let title = render_agent_panel(&mut m)[0].clone();
    assert!(title.contains("Agent"));
    assert!(!title.contains("Agents"));
}

#[test]
fn test_active_agents_only_working_agent_visible() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    m.set_active_agents_only(true);
    m.working_agent = "reviewer".to_string();

    assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));
}

#[test]
fn test_active_agents_only_restored_cost_counts_as_participation() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    m.set_active_agents_only(true);

    let mut sess = Session::new();
    sess.messages.push(restored_item("reviewer", 0.05));
    m.load_from_session(&sess);

    assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));
}

#[test]
fn test_active_agents_only_transfer_participants_visible_while_relevant() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(40, &active_agents_roster());
    m.set_active_agents_only(true);
    assert_eq!(vec!["root"], roster_owners(&mut m));

    m.set_agent_switching(true, "root", "reviewer");
    assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));

    m.set_agent_switching(false, "reviewer", "root");
    assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));

    expire_return(&mut m);
    assert_eq!(vec!["root"], roster_owners(&mut m));
}

#[test]
fn test_active_agents_only_preserves_shortcut_indices() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    record_agent_usage_with_cost(&mut m, "s-reviewer", "reviewer", 10_000, 100_000, 0.01);
    m.set_active_agents_only(true);

    assert_eq!(vec!["root", "reviewer"], roster_owners(&mut m));
    let (line1, _) = agent_lines(&mut m, "reviewer");
    assert!(line1.contains("^3"));
    assert!(!line1.contains("^2"));
}

#[test]
fn test_active_agents_only_collapsed_band_filtered() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &active_agents_roster());
    record_agent_usage_with_cost(&mut m, "s-planner", "planner", 10_000, 100_000, 0.01);

    let info = ansi_strip(&m.collapsed_info_line(120));
    assert!(info.contains("reviewer"));

    m.set_active_agents_only(true);
    let info = ansi_strip(&m.collapsed_info_line(120));
    assert!(info.contains("▶ root"));
    assert!(info.contains("planner"));
    assert!(!info.contains("reviewer"));
}

#[test]
fn test_active_agents_only_detailed_sizing_uses_filtered_roster() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("verbose", "openai", "gpt-5.4", "high"),
        ],
    );

    assert!(agent_metrics(&mut m, "root").contains("Ctx —"));

    m.set_active_agents_only(true);
    assert!(agent_metrics(&mut m, "root").contains("Context —"));
}

#[test]
fn test_set_active_agents_only_noop_when_unchanged() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    s.render_sections(40);
    *s.cache_dirty.lock().unwrap() = false;

    s.set_active_agents_only(false);
    assert!(!*s.cache_dirty.lock().unwrap());

    s.set_active_agents_only(true);
    assert!(*s.cache_dirty.lock().unwrap());
}
