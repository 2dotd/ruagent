//! Ports of `effort_gauge_test.go`.

use ruagent_support::effort::Level;

use crate::ansi;
use crate::components::toolcommon::{
    effort_gauge, effort_gauge_empty, thinking_gauge_value, thinking_marker, EFFORT_GAUGE_CELLS,
};
use crate::styles::{GAUGE_EMPTY, GAUGE_FILLED, TOKEN_GLYPH};

/// Go's `gaugeCounts`: the number of filled and empty cells in a
/// rendered gauge, after stripping ANSI styling.
fn gauge_counts(s: &str) -> (usize, usize) {
    let plain = ansi::strip(s);
    (
        plain.matches(GAUGE_FILLED).count(),
        plain.matches(GAUGE_EMPTY).count(),
    )
}

/// `TestEffortGaugeLosslessMapping`: the six effort levels map onto a
/// distinct, monotonically increasing filled-cell count (1..6), so the
/// gauge is lossless and every level reads differently by cell count
/// alone.
#[test]
fn test_effort_gauge_lossless_mapping() {
    let cases = [
        (Level::Minimal, 1usize),
        (Level::Low, 2),
        (Level::Medium, 3),
        (Level::High, 4),
        (Level::XHigh, 5),
        (Level::Max, 6),
    ];
    for (level, filled) in cases {
        let (got_filled, empty) = gauge_counts(&effort_gauge(level));
        assert_eq!(filled, got_filled, "filled cells for {level:?}");
        assert_eq!(
            EFFORT_GAUGE_CELLS - filled,
            empty,
            "empty cells for {level:?}"
        );
        assert_eq!(
            EFFORT_GAUGE_CELLS,
            got_filled + empty,
            "total cells for {level:?}"
        );
    }
}

/// `TestEffortGaugeConstantWidth`: every level (and the empty gauge)
/// render to the same printable cell width, keeping the badge column
/// aligned.
#[test]
fn test_effort_gauge_constant_width() {
    for level in [
        Level::Minimal,
        Level::Low,
        Level::Medium,
        Level::High,
        Level::XHigh,
        Level::Max,
    ] {
        assert_eq!(
            EFFORT_GAUGE_CELLS,
            ansi::strip(&effort_gauge(level)).chars().count(),
            "width for {level:?}"
        );
    }
    assert_eq!(
        EFFORT_GAUGE_CELLS,
        ansi::strip(&effort_gauge_empty()).chars().count(),
        "empty gauge width"
    );
}

/// `TestEffortGaugeEmpty`: the empty gauge is six faint empty cells and
/// no filled cells: "capable but disabled".
#[test]
fn test_effort_gauge_empty() {
    let (filled, empty) = gauge_counts(&effort_gauge_empty());
    assert_eq!(0, filled);
    assert_eq!(EFFORT_GAUGE_CELLS, empty);
}

/// `TestThinkingMarker`: the marker vocabulary used by the card and
/// dialog.
#[test]
fn test_thinking_marker() {
    // Effort level → full gauge.
    let (filled, empty) = gauge_counts(&thinking_marker("high"));
    assert_eq!(4, filled);
    assert_eq!(2, empty);

    // off → empty gauge.
    let (filled, empty) = gauge_counts(&thinking_marker("off"));
    assert_eq!(0, filled);
    assert_eq!(EFFORT_GAUGE_CELLS, empty);

    // adaptive → the word "auto", no gauge.
    assert_eq!("auto", ansi::strip(&thinking_marker("adaptive")));

    // token budget → the token glyph, no gauge.
    assert_eq!(TOKEN_GLYPH, ansi::strip(&thinking_marker("8192")));

    // empty → no marker.
    assert!(thinking_marker("").is_empty());
}

/// `TestThinkingGaugeValue`: the shared "<marker> <description>" summary
/// used by the focus card and the agent-details dialog for every
/// vocabulary case.
#[test]
fn test_thinking_gauge_value() {
    let cases: [(&str, String); 4] = [
        (
            "high",
            GAUGE_FILLED.repeat(4) + &GAUGE_EMPTY.repeat(2) + " high",
        ),
        ("off", GAUGE_EMPTY.repeat(EFFORT_GAUGE_CELLS) + " off"),
        ("adaptive", "auto adaptive".to_string()),
        ("8192", format!("{TOKEN_GLYPH} 8.2K tokens")),
    ];
    for (label, want) in cases {
        assert_eq!(want, ansi::strip(&thinking_gauge_value(label)), "label {label:?}");
    }

    assert!(
        thinking_gauge_value("").is_empty(),
        "empty label yields no summary"
    );
}