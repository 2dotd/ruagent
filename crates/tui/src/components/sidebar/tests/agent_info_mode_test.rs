use super::*;
use crate::styles::{GAUGE_FILLED, TOKEN_GLYPH};
use std::collections::HashMap;

fn info_mode_fixture_roster() -> Vec<AgentDetails> {
    vec![
        agent_details("root", "anthropic", "claude-opus-4-8", "high"),
        agent_details("helper", "openai", "gpt-5.4-mini", "off"),
        agent_details("budget", "openai", "gpt-4o", "8192"),
        agent_details("plain", "google", "gemini-flash", ""),
    ]
}

fn record_info_mode_fixture_usage(m: &mut Sidebar) {
    record_agent_usage_with_cost(m, "s-root", "root", 30_000, 100_000, 0.13);
    record_agent_usage_with_cost(m, "s-helper", "helper", 91_000, 100_000, 0.02);
}

fn trimmed_agent_body(m: &mut Sidebar) -> Vec<String> {
    agent_body(m)
        .into_iter()
        .map(|l| l.trim_end_matches(' ').to_string())
        .collect()
}

#[test]
fn test_agent_info_mode_exact_outputs() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        (
            "compact width 40",
            AgentInfoMode::Compact,
            40usize,
            vec![
                "▶ root                        ▰▰▰▰▱▱ ^1",
                "  anthropic/claude-opus-4-8         30%",
                "",
                "  helper                      ▱▱▱▱▱▱ ^2",
                "  openai/gpt-5.4-mini               91%",
                "",
                "  budget                      ◉ 8.2K ^3",
                "  openai/gpt-4o",
                "",
                "  plain                              ^4",
                "  google/gemini-flash",
            ],
        ),
        (
            "compact width 20",
            AgentInfoMode::Compact,
            20,
            vec![
                "▶ root         ▰ ^1",
                "  …ude-opus-4-8 30%",
                "",
                "  helper       ▱ ^2",
                "  …gpt-5.4-mini 91%",
                "",
                "  budget       ◉ ^3",
                "  openai/gpt-4o",
                "",
                "  plain          ^4",
                "  …gle/gemini-flash",
            ],
        ),
        (
            "detailed width 40",
            AgentInfoMode::Detailed,
            40,
            vec![
                "▶ root                               ^1",
                "  anthropic/claude-opus-4-8",
                "  Eff high · Ctx 30% · Cost $0.13",
                "",
                "  helper                             ^2",
                "  openai/gpt-5.4-mini",
                "  Eff off · Ctx 91% · Cost $0.02",
                "",
                "  budget                             ^3",
                "  openai/gpt-4o",
                "  Eff ◉ 8.2K · Ctx — · Cost —",
                "",
                "  plain                              ^4",
                "  google/gemini-flash",
                "  Ctx — · Cost —",
            ],
        ),
        (
            "detailed width 20",
            AgentInfoMode::Detailed,
            20,
            vec![
                "▶ root           ^1",
                "  …/claude-opus-4-8",
                "  Eff high",
                "  Ctx 30%",
                "  Cost $0.13",
                "",
                "  helper         ^2",
                "  …nai/gpt-5.4-mini",
                "  Eff off · Ctx 91%",
                "  Cost $0.02",
                "",
                "  budget         ^3",
                "  openai/gpt-4o",
                "  Eff ◉ 8.2K",
                "  Ctx — · Cost —",
                "",
                "  plain          ^4",
                "  …gle/gemini-flash",
                "  Ctx — · Cost —",
            ],
        ),
    ];

    for (name, mode, width, want) in cases {
        let mut m = new_compact_panel_sidebar(width, &info_mode_fixture_roster());
        m.set_agent_info_mode(mode);
        record_info_mode_fixture_usage(&mut m);
        assert_eq!(want, trimmed_agent_body(&mut m), "{name}");
    }
}

#[test]
fn test_compact_roster_is_default() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &info_mode_fixture_roster());
    record_info_mode_fixture_usage(&mut m);

    let body = agent_body(&mut m).join("\n");
    assert!(!body.contains("Effort"));
    assert!(!body.contains("Cost"));
    assert!(!body.contains("Context"));
    assert!(body.contains("30%"));

    let mut counts: HashMap<String, usize> = HashMap::new();
    for owner in &m.agent_line_owners {
        if !owner.is_empty() {
            *counts.entry(owner.clone()).or_default() += 1;
        }
    }
    for name in ["root", "helper", "budget", "plain"] {
        assert_eq!(2, counts.get(name).copied().unwrap_or(0), "{name}");
    }
}

#[test]
fn test_compact_thinking_badge_vocabulary_on_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("alpha", "openai", "gpt-5.4-mini", "off"),
            agent_details("beta", "openai", "gpt-5.4", "high"),
            agent_details("gamma", "openai", "gpt-4o", "8192"),
            agent_details("delta", "google", "gemini", "adaptive"),
        ],
    );

    let want = [
        ("alpha", gauge_pattern(0)),
        ("beta", gauge_pattern(4)),
        ("gamma", format!("{TOKEN_GLYPH} 8.2K")),
        ("delta", "auto".to_string()),
    ];
    for (name, badge) in want {
        let (line1, _) = agent_lines(&mut m, name);
        assert!(!line1.is_empty());
        assert!(line1.contains(&badge), "row {name} should show {badge}");
    }
}

#[test]
fn test_compact_name_truncates_near_min_width() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(
        21,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("agent2", "anthropic", "claude-sonnet-4-6", "high"),
        ],
    );
    let (line1, line2) = agent_lines(&mut m, "agent2");
    assert!(!line1.is_empty());
    assert!(!line1.contains(&gauge_pattern(4)));
    assert!(line1.contains(GAUGE_FILLED));
    assert!(line2.contains('…'));
}

#[test]
fn test_compact_click_zones_every_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let ss = Arc::new(SessionState::new(None));
    ss.set_current_agent_name("root");
    let mut m = Sidebar::new(AnimRuntime::new(), ss);
    m.session_has_content = true;
    m.title_generated = true;
    m.session_title = "Test".to_string();
    m.current_agent = "root".to_string();
    m.available_agents = vec![
        agent_details("first", "openai", "gpt-5.4-mini", "off"),
        agent_details("root", "anthropic", "claude-opus-4-8", "high"),
    ];
    m.width = 40;
    m.height = 200;

    let _ = m.view();
    let mut clicks: HashMap<String, usize> = HashMap::new();
    for y in 0..m.cached_lines.len() as i32 {
        let (result, name) = m.handle_click_type(m.layout_cfg.padding_left as i32 + 2, y);
        if result == ClickResult::Agent {
            *clicks.entry(name).or_default() += 1;
        }
    }
    assert_eq!(2, clicks.get("root").copied().unwrap_or(0));
    assert_eq!(2, clicks.get("first").copied().unwrap_or(0));
}

#[test]
fn test_set_agent_info_mode_live_switch() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_compact_panel_sidebar(40, &info_mode_fixture_roster());
    record_info_mode_fixture_usage(&mut m);

    assert!(!agent_body(&mut m).join("\n").contains("Cost"));
    assert_eq!(2, m.agent_line_owners.iter().filter(|o| o.as_str() == "root").count());

    *m.cache_dirty.lock().unwrap() = false;
    m.set_agent_info_mode(AgentInfoMode::Detailed);
    assert!(*m.cache_dirty.lock().unwrap());

    let body = agent_body(&mut m).join("\n");
    assert!(body.contains("Cost $0.13"));
    assert_eq!(3, m.agent_line_owners.iter().filter(|o| o.as_str() == "root").count());

    m.set_agent_info_mode(AgentInfoMode::Compact);
    assert!(!agent_body(&mut m).join("\n").contains("Cost"));
}

#[test]
fn test_set_agent_info_mode_noop_when_unchanged() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut s = new_test_sidebar();
    s.render_sections(40);
    *s.cache_dirty.lock().unwrap() = false;

    s.set_agent_info_mode(AgentInfoMode::Compact);
    assert!(!*s.cache_dirty.lock().unwrap());

    s.set_agent_info_mode(AgentInfoMode::Detailed);
    assert!(*s.cache_dirty.lock().unwrap());
}
