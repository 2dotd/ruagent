use super::*;

#[test]
fn test_agent_card_shows_per_agent_cost() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("worker", "openai", "gpt-5.4", ""),
            agent_details("idle", "openai", "gpt-4o", ""),
        ],
    );

    record_agent_usage_with_cost(&mut m, "session-1", "root", 10_000, 100_000, 0.10);
    record_agent_usage_with_cost(&mut m, "session-1", "root", 30_000, 100_000, 0.30);
    record_agent_usage_with_cost(&mut m, "session-2", "root", 5_000, 100_000, 0.05);
    record_agent_usage_with_cost(&mut m, "bg-session", "worker", 8_000, 100_000, 0.0);

    let root_metrics = agent_metrics(&mut m, "root");
    assert!(root_metrics.contains("Cost $0.35"), "got {root_metrics:?}");
    assert!(agent_metrics(&mut m, "worker").contains("Cost $0.00"));
    let idle_metrics = agent_metrics(&mut m, "idle");
    assert!(idle_metrics.contains("Cost —"));
    assert!(!idle_metrics.contains('$'));
}

#[test]
fn test_agent_card_cost_precision() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("cheap", "openai", "gpt-5.4-mini", ""),
        ],
    );

    record_agent_usage_with_cost(&mut m, "session-root", "root", 30_000, 100_000, 0.1284);
    record_agent_usage_with_cost(&mut m, "session-cheap", "cheap", 2_000, 100_000, 0.0042);

    assert!(agent_metrics(&mut m, "root").contains("Cost $0.13"));
    assert!(agent_metrics(&mut m, "cheap").contains("Cost $0.0042"));
}

#[test]
fn test_agent_card_cost_restored_from_session() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("developer", "openai", "gpt-5.4", ""),
            agent_details("writer", "google", "gemini-flash", ""),
            agent_details("local", "dmr", "llama3.2", ""),
            agent_details("idle", "openai", "gpt-4o", ""),
        ],
    );

    let mut sess = Session::new();
    sess.messages.push(restored_item("root", 0.10));
    sess.messages.push(restored_item("local", 0.0));
    let mut comp = SessionItem::summary("compacted", 0);
    comp.cost = 0.01;
    sess.messages.push(comp);

    let mut sub_sub = Session::new();
    sub_sub.messages.push(restored_item("writer", 0.02));
    let mut sub = Session::new();
    sub.parent_id = sess.id.clone();
    sub.messages.push(restored_item("developer", 0.05));
    sub.messages.push(SessionItem::sub_session(sub_sub));
    sess.messages.push(SessionItem::sub_session(sub));

    m.load_from_session(&sess);

    assert!(agent_metrics(&mut m, "root").contains("Cost $0.10"));
    assert!(agent_metrics(&mut m, "developer").contains("Cost $0.05"));
    assert!(agent_metrics(&mut m, "writer").contains("Cost $0.02"));
    assert!(agent_metrics(&mut m, "local").contains("Cost $0.00"));
    let idle = agent_metrics(&mut m, "idle");
    assert!(idle.contains("Cost —"));
    assert!(!idle.contains('$'));

    for name in ["root", "developer", "writer", "local", "idle"] {
        assert!(agent_metrics(&mut m, name).contains("Context —"), "{name}");
    }
    assert!((m.compute_usage_stats().total_cost - 0.18).abs() < 1e-9);
}

#[test]
fn test_agent_card_cost_restored_then_live() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("developer", "openai", "gpt-5.4", ""),
        ],
    );

    let mut sess = Session::new();
    sess.messages.push(restored_item("root", 0.10));
    let mut comp = SessionItem::summary("compacted", 0);
    comp.cost = 0.01;
    sess.messages.push(comp);
    let mut sub = Session::new();
    sub.parent_id = sess.id.clone();
    sub.messages.push(restored_item("developer", 0.05));
    sess.messages.push(SessionItem::sub_session(sub));
    m.load_from_session(&sess);

    let root_id = sess.id.clone();
    record_agent_usage_with_cost(&mut m, &root_id, "root", 40_000, 100_000, 0.18);
    assert!(agent_metrics(&mut m, "root").contains("Cost $0.12"));
    assert!(agent_metrics(&mut m, "developer").contains("Cost $0.05"));
    assert!((m.compute_usage_stats().total_cost - 0.18).abs() < 1e-9);

    record_agent_usage_with_cost(&mut m, "live-sub", "developer", 8_000, 200_000, 0.03);
    assert!(agent_metrics(&mut m, "developer").contains("Cost $0.08"));
    assert!((m.compute_usage_stats().total_cost - 0.21).abs() < 1e-9);
}

#[test]
fn test_agent_card_cost_repeated_restore_and_switch() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", ""),
            agent_details("developer", "openai", "gpt-5.4", ""),
        ],
    );

    let mut first = Session::new();
    first.messages.push(restored_item("root", 0.10));
    let mut sub = Session::new();
    sub.parent_id = first.id.clone();
    sub.messages.push(restored_item("developer", 0.05));
    first.messages.push(SessionItem::sub_session(sub));

    m.load_from_session(&first);
    m.load_from_session(&first);
    assert!(agent_metrics(&mut m, "root").contains("Cost $0.10"));
    assert!(agent_metrics(&mut m, "developer").contains("Cost $0.05"));
    assert!((m.compute_usage_stats().total_cost - 0.15).abs() < 1e-9);

    let mut second = Session::new();
    second.messages.push(restored_item("root", 0.04));
    m.load_from_session(&second);
    assert!(agent_metrics(&mut m, "root").contains("Cost $0.04"));
    let dev = agent_metrics(&mut m, "developer");
    assert!(dev.contains("Cost —"));
    assert!(!dev.contains('$'));
    assert!((m.compute_usage_stats().total_cost - 0.04).abs() < 1e-9);
}

#[test]
fn test_agent_card_single_metrics_line_at_wide_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        56,
        &[agent_details("root", "anthropic", "claude-opus-4-8", "high")],
    );
    record_agent_usage_with_cost(&mut m, "session-root", "root", 30_000, 100_000, 0.1284);

    let card = agent_card(&mut m, "root");
    assert_eq!(3, card.len());
    assert_eq!(
        format!("Effort {} high · Context 30% · Cost $0.13", gauge_pattern(4)),
        card[2].trim()
    );
}

fn preview_sidebar(width: usize) -> Sidebar {
    let mut m = new_agent_panel_sidebar(
        width,
        &[
            agent_details("root", "anthropic", "claude-opus-4-8", "high"),
            agent_details("scout", "openai", "gpt-5.4-mini", "off"),
            agent_details("writer", "google", "gemini-flash", ""),
        ],
    );
    record_agent_usage_with_cost(&mut m, "session-root", "root", 30_000, 100_000, 0.1284);
    record_agent_usage_with_cost(&mut m, "session-scout", "scout", 12_000, 200_000, 0.0042);
    m
}

fn preview_lines(m: &mut Sidebar) -> Vec<String> {
    render_agent_panel(m)
        .into_iter()
        .map(|l| l.trim_end_matches(' ').to_string())
        .collect()
}

#[test]
fn test_agent_card_preview_default_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = preview_sidebar(DEFAULT_WIDTH);
    let got = preview_lines(&mut m);
    let want = vec![
        "Agents ────────────────────────────────",
        "",
        "▶ root                               ^1",
        "  anthropic/claude-opus-4-8",
        "  Eff high · Ctx 30% · Cost $0.13",
        "",
        "  scout                              ^2",
        "  openai/gpt-5.4-mini",
        "  Eff off · Ctx 6% · Cost $0.0042",
        "",
        "  writer                             ^3",
        "  google/gemini-flash",
        "  Ctx — · Cost —",
    ];
    assert_eq!(want, got);
}

#[test]
fn test_agent_card_preview_min_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = preview_sidebar(MIN_WIDTH);
    let got = preview_lines(&mut m);
    let want = vec![
        "Agents ────────────",
        "",
        "▶ root           ^1",
        "  …/claude-opus-4-8",
        "  Eff high",
        "  Ctx 30%",
        "  Cost $0.13",
        "",
        "  scout          ^2",
        "  …nai/gpt-5.4-mini",
        "  Eff off · Ctx 6%",
        "  Cost $0.0042",
        "",
        "  writer         ^3",
        "  …gle/gemini-flash",
        "  Ctx — · Cost —",
    ];
    assert_eq!(want, got);
}

#[test]
fn test_agent_card_preview_line_invariants() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let model_tails = [
        ("root", "claude-opus-4-8"),
        ("scout", "gpt-5.4-mini"),
        ("writer", "gemini-flash"),
    ];
    for width in [DEFAULT_WIDTH, MIN_WIDTH] {
        let mut m = preview_sidebar(width);
        let cw = m.content_width(false);
        for line in preview_lines(&mut m) {
            assert!(ansi_width(&line) <= cw, "width {width}: {line:?}");
        }
        for (name, tail) in model_tails {
            let model_lines = agent_card(&mut m, name)
                .into_iter()
                .filter(|line| line.contains(tail))
                .count();
            assert_eq!(1, model_lines, "width {width}: {name}");
        }
    }
}
