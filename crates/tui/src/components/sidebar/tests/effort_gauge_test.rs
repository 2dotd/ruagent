use super::*;
use crate::components::toolcommon::{thinking_gauge_value, EFFORT_GAUGE_CELLS};
use crate::styles::{GAUGE_EMPTY, GAUGE_FILLED, THINKING_GLYPH, TOKEN_GLYPH};

#[test]
fn test_effort_segment_level_uses_gauge() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let seg = effort_segment("high", false);
    assert_eq!(format!("Effort {} high", gauge_pattern(4)), ansi_strip(&seg.full));
    assert!(!ansi_strip(&seg.full).contains(THINKING_GLYPH));
    assert_eq!("Eff high", ansi_strip(&seg.minimal));
}

#[test]
fn test_effort_segment_unknown_level_falls_back_to_text() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let seg = effort_segment("on", false);
    assert_eq!("Effort on", ansi_strip(&seg.full));
    assert!(!ansi_strip(&seg.full).contains(THINKING_GLYPH));
    assert_eq!("Eff on", ansi_strip(&seg.minimal));
}

#[test]
fn test_effort_segment_vocabulary() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        ("", String::new(), String::new()),
        ("off", format!("Effort {} off", gauge_pattern(0)), "Eff off".to_string()),
        ("adaptive", "Effort auto".to_string(), "Eff auto".to_string()),
        ("8192", format!("Effort {TOKEN_GLYPH} 8.2K"), format!("Eff {TOKEN_GLYPH} 8.2K")),
        ("minimal", format!("Effort {} minimal", gauge_pattern(1)), "Eff minimal".to_string()),
    ];
    for (label, full, minimal) in cases {
        let seg = effort_segment(label, false);
        assert_eq!(full, ansi_strip(&seg.full), "full segment for {label}");
        assert_eq!(minimal, ansi_strip(&seg.minimal), "minimal segment for {label}");
        assert!(!ansi_strip(&seg.full).contains(THINKING_GLYPH));
    }
}

#[test]
fn test_effort_segment_narrow_vocabulary() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cases = [
        ("", String::new()),
        ("off", "Eff off".to_string()),
        ("adaptive", "Eff auto".to_string()),
        ("8192", format!("Eff {TOKEN_GLYPH} 8.2K")),
        ("high", "Eff high".to_string()),
        ("minimal", "Eff minimal".to_string()),
        ("on", "Eff on".to_string()),
    ];
    for (label, want) in cases {
        let seg = effort_segment(label, true);
        assert_eq!(want, ansi_strip(&seg.full));
        assert_eq!(want, ansi_strip(&seg.minimal));
        assert!(!ansi_strip(&seg.full).contains(GAUGE_FILLED));
        assert!(!ansi_strip(&seg.full).contains(GAUGE_EMPTY));
    }
}

#[test]
fn test_flow_metric_lines_wide_effort_fallback_keeps_value() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let effort_seg = effort_segment("minimal", false);
    assert_eq!(21, ansi_width(&effort_seg.full));
    let ctx = MetricSegment {
        full: "Ctx 6%".to_string(),
        minimal: "Ctx 6%".to_string(),
    };
    let lines = flow_metric_lines(&[effort_seg, ctx], 20, false);
    assert_eq!(1, lines.len());
    assert_eq!("Eff minimal · Ctx 6%", ansi_strip(&lines[0]));
    assert!(ansi_width(&lines[0]) <= 20);
}

#[test]
fn test_thinking_gauge_value_shows_gauge_and_word() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let got = ansi_strip(&thinking_gauge_value("high"));
    assert_eq!(format!("{} high", gauge_pattern(4)), got);
    assert!(!got.contains(THINKING_GLYPH));

    let got_off = ansi_strip(&thinking_gauge_value("off"));
    assert_eq!(format!("{} off", GAUGE_EMPTY.repeat(EFFORT_GAUGE_CELLS)), got_off);

    assert!(ansi_strip(&thinking_gauge_value("")).is_empty());
}

#[test]
fn test_card_gauge_column_alignment() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let mut m = new_agent_panel_sidebar(
        56,
        &[
            agent_details("root", "anthropic", "opus", "high"),
            agent_details("alpha", "openai", "gpt-5.4-mini", "minimal"),
            agent_details("beta", "openai", "gpt-5.4", "medium"),
            agent_details("gamma", "openai", "gpt-4o", "max"),
        ],
    );

    let want_gauge = [
        ("alpha", gauge_pattern(1)),
        ("beta", gauge_pattern(3)),
        ("gamma", gauge_pattern(6)),
    ];
    let mut gauge_start: Option<usize> = None;
    for (name, gauge) in want_gauge {
        let metrics = agent_metrics(&mut m, name);
        assert!(!metrics.is_empty());
        assert!(metrics.contains(&format!("Effort {gauge}")));
        let idx = metrics.find(&gauge).expect("gauge must appear in card");
        let start = metrics[..idx].chars().count();
        match gauge_start {
            None => gauge_start = Some(start),
            Some(expected) => assert_eq!(expected, start),
        }
    }
}
