use super::*;
use crate::styles::{GAUGE_EMPTY, GAUGE_FILLED, TOKEN_GLYPH};
use std::collections::HashMap;

#[test]
fn test_classify_thinking() {
    let cases = [
        ("", ThinkingKind::None, 0i64),
        ("off", ThinkingKind::Off, 0),
        ("adaptive", ThinkingKind::Adaptive, 0),
        ("8192", ThinkingKind::Tokens, 8192),
        ("high", ThinkingKind::Level, 0),
        ("minimal", ThinkingKind::Level, 0),
    ];
    for (label, want_kind, want_tok) in cases {
        let (kind, tok) = classify_thinking(label);
        assert_eq!(want_kind, kind, "{label}");
        assert_eq!(want_tok, tok, "{label}");
    }
}

#[test]
fn test_agent_entry_layout() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        56,
        &[AgentDetails {
            name: "root".to_string(),
            provider: "anthropic".to_string(),
            model: "claude-opus-4-8".to_string(),
            description: "Executive assistant".to_string(),
            thinking: "high".to_string(),
        }],
    );

    let (line1, line2) = agent_lines(&mut m, "root");
    assert!(!line1.is_empty());
    assert!(line1.contains("root"));
    assert!(line1.contains("^1"));
    assert!(!line1.contains("Executive assistant"));
    assert!(line2.contains("anthropic/claude-opus-4-8"));

    let metrics = agent_metrics(&mut m, "root");
    assert!(metrics.contains(&format!("Effort {} high", gauge_pattern(4))));
    assert!(metrics.contains("Context —"));
    assert!(metrics.contains("Cost —"));

    let body = agent_body(&mut m).join("\n");
    assert!(!body.contains("Executive assistant"));
}

#[test]
fn test_current_agent_marker() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("first", "openai", "gpt-5.4-mini", "off"),
            agent_details("root", "anthropic", "claude-opus-4-8", "high"),
            agent_details("last", "google", "gemini-flash", "off"),
        ],
    );

    let (root_line1, _) = agent_lines(&mut m, "root");
    let (first_line1, _) = agent_lines(&mut m, "first");
    assert!(root_line1.contains('▶'));
    assert!(!first_line1.contains('▶'));

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut blanks = 0;
    for owner in &m.agent_line_owners {
        if owner.is_empty() {
            blanks += 1;
        } else {
            *counts.entry(owner.clone()).or_default() += 1;
        }
    }
    for name in ["first", "root", "last"] {
        assert_eq!(agent_card(&mut m, name).len(), counts[name]);
        assert!(counts[name] >= 3);
    }
    assert!(blanks > 0);
}

#[test]
fn test_shortcut_at_rightmost() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("alpha", "openai", "gpt-5.4-mini", "8192"),
        ],
    );

    for name in ["root", "alpha"] {
        let (line1, _) = agent_lines(&mut m, name);
        let line = line1.trim_end_matches(' ');
        assert!(line.ends_with("^1") || line.ends_with("^2"), "{name}: {line:?}");
    }
}

#[test]
fn test_shortcut_column_alignment() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("a", "openai", "gpt-4o", "off"),
            agent_details("longer-name", "openai", "gpt-5.4", "8192"),
        ],
    );

    let mut end: Option<usize> = None;
    for name in ["root", "a", "longer-name"] {
        let (line1, _) = agent_lines(&mut m, name);
        let w = line1.trim_end_matches(' ').chars().count();
        match end {
            None => end = Some(w),
            Some(expected) => assert_eq!(expected, w, "{name}"),
        }
    }
}

#[test]
fn test_effort_vocabulary_on_card() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        56,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("alpha", "openai", "gpt-5.4-mini", "off"),
            agent_details("beta", "openai", "gpt-5.4", "high"),
            agent_details("gamma", "openai", "gpt-4o", "8192"),
            agent_details("delta", "google", "gemini", "adaptive"),
            agent_details("plain", "openai", "gpt-4o", ""),
        ],
    );

    let want = [
        ("alpha", format!("Effort {} off", gauge_pattern(0))),
        ("beta", format!("Effort {} high", gauge_pattern(4))),
        ("gamma", format!("Effort {TOKEN_GLYPH} 8.2K")),
        ("delta", "Effort auto".to_string()),
    ];
    for (name, text) in want {
        let metrics = agent_metrics(&mut m, name);
        assert!(metrics.contains(&text), "{name}: {metrics:?}");
    }
    assert!(!agent_metrics(&mut m, "plain").contains("Effort"));
}

#[test]
fn test_model_line_left_truncated() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        28,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("agent2", "anthropic", "claude-sonnet-4-6", "off"),
        ],
    );
    let (_, line2) = agent_lines(&mut m, "agent2");
    assert!(line2.contains('…'));
    assert!(line2.contains("-4-6"));
}

#[test]
fn test_more_than_nine_agents_no_shortcut_beyond_9() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut agents = vec![agent_details("root", "anthropic", "opus", "high")];
    for i in 2..=12 {
        let ch = char::from(b'a' + i as u8);
        agents.push(agent_details(&format!("agent{ch}"), "openai", "gpt-4o", "off"));
    }
    let mut m = new_agent_panel_sidebar(40, &agents);
    let body = render_agent_panel(&mut m).join("\n");
    assert!(body.contains("^9"));
    assert!(!body.contains("^10"));
}

#[test]
fn test_detailed_card_width_threshold() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        (
            "compact below the roster threshold",
            47usize,
            44usize,
            false,
            [
                ("root", "  Eff high · Ctx 30% · Cost $0.13"),
                ("scout", "  Eff off · Ctx — · Cost —"),
                ("probe", "  Eff minimal · Ctx — · Cost —"),
            ],
            vec!["Effort", "Context", GAUGE_FILLED, GAUGE_EMPTY],
        ),
        (
            "wide at the roster threshold",
            48,
            45,
            true,
            [
                ("root", &format!("  Effort {} high · Context 30% · Cost $0.13", gauge_pattern(4))),
                ("scout", &format!("  Effort {} off · Context — · Cost —", gauge_pattern(0))),
                ("probe", &format!("  Effort {} minimal · Context — · Cost —", gauge_pattern(1))),
            ],
            vec!["Eff ", "Ctx"],
        ),
    ];

    for (name, width, metric_cols, wide, want_metrics, not_want) in cases {
        let mut m = new_agent_panel_sidebar(
            width,
            &[
                agent_details("root", "anthropic", "claude-opus-4-8", "high"),
                agent_details("scout", "openai", "gpt-5.4-mini", "off"),
                agent_details("probe", "openai", "gpt-5.4", "minimal"),
            ],
        );
        record_agent_usage_with_cost(&mut m, "session-root", "root", 30_000, 100_000, 0.13);

        let mut widest = 0;
        for agent in &m.available_agents {
            widest = widest.max(ansi_width(&join_segments(&m.metric_segments(agent, false))));
        }
        assert_eq!(45, widest, "{name}");

        let content_cols = m.content_width(false);
        assert_eq!(metric_cols, content_cols - AGENT_MARKER_WIDTH, "{name}");
        if wide {
            assert!(metric_cols >= widest, "{name}");
        } else {
            assert!(metric_cols < widest, "{name}");
        }

        for (agent_name, want_line) in want_metrics {
            let card = agent_card(&mut m, agent_name);
            let got: Vec<String> = card[2..].iter().map(|l| l.trim_end_matches(' ').to_string()).collect();
            assert_eq!(vec![want_line.to_string()], got, "{name} {agent_name}");
            let metrics = got.join("\n");
            for nw in &not_want {
                assert!(!metrics.contains(nw), "{name} {agent_name} contains {nw}");
            }
            for line in &card {
                assert!(ansi_width(line) <= content_cols);
            }
        }
    }
}

#[test]
fn test_detailed_card_resize_across_threshold() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        DEFAULT_WIDTH,
        &[
            agent_details("root", "anthropic", "claude-opus-4-8", "high"),
            agent_details("scout", "openai", "gpt-5.4-mini", "off"),
        ],
    );
    record_agent_usage_with_cost(&mut m, "session-root", "root", 30_000, 100_000, 0.13);
    m.working_directory.clear();

    let render = |m: &mut Sidebar, width: usize| -> Vec<String> {
        m.set_size(width, 200);
        ansi_strip(&m.view())
            .split('\n')
            .map(|l| l.trim_end_matches(' ').to_string())
            .collect()
    };

    let default_before = render(&mut m, DEFAULT_WIDTH);
    let compact = default_before.join("\n");
    assert!(compact.contains("Eff high · Ctx 30% · Cost $0.13"));
    assert!(compact.contains("Eff off · Ctx — · Cost —"));
    assert!(!compact.contains("Effort"));
    assert!(!compact.contains("Context"));
    assert!(!compact.contains(GAUGE_FILLED));
    assert!(!compact.contains(GAUGE_EMPTY));
    for line in &default_before {
        assert!(ansi_width(line) <= DEFAULT_WIDTH);
    }

    let wide_lines = render(&mut m, 48);
    let wide = wide_lines.join("\n");
    assert!(wide.contains(&format!("Effort {} high · Context 30% · Cost $0.13", gauge_pattern(4))));
    assert!(wide.contains(&format!("Effort {} off · Context — · Cost —", gauge_pattern(0))));
    assert!(!wide.contains("Eff "));
    assert!(!wide.contains("Ctx"));
    for line in &wide_lines {
        assert!(ansi_width(line) <= 48);
    }

    let default_after = render(&mut m, DEFAULT_WIDTH);
    assert_eq!(default_before, default_after);
}

#[test]
fn test_click_zones_every_line() {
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
    let padding_left = m.layout_cfg.padding_left as i32;
    let mut found_current = false;
    let mut found_other = false;
    for y in 0..m.cached_lines.len() as i32 {
        let (result, name) = m.handle_click_type(padding_left + 2, y);
        if result == ClickResult::Agent {
            if name == "root" {
                found_current = true;
            }
            if name == "first" {
                found_other = true;
            }
        }
    }
    assert!(found_current);
    assert!(found_other);
}

#[test]
fn test_roster_separates_agents_with_blank_line() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        40,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("alpha", "openai", "gpt-5.4-mini", "off"),
            agent_details("beta", "openai", "gpt-5.4", "high"),
        ],
    );
    let _ = render_agent_panel(&mut m);

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut blanks = 0;
    for owner in &m.agent_line_owners {
        if owner.is_empty() {
            blanks += 1;
        } else {
            *counts.entry(owner.clone()).or_default() += 1;
        }
    }
    for name in ["root", "alpha", "beta"] {
        assert_eq!(agent_card(&mut m, name).len(), counts[name]);
    }
    assert!(blanks > 0);
    assert!(!m.agent_line_owners[0].is_empty());
    let alpha_start = m.agent_line_owners.iter().position(|o| o == "alpha").unwrap();
    assert!(alpha_start > 0);
    assert!(m.agent_line_owners[alpha_start - 1].is_empty());
}
