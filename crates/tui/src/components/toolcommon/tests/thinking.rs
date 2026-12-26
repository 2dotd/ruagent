//! Port of `thinking_test.go`.

use crate::components::toolcommon::thinking_description;

/// `TestThinkingDescription`.
#[test]
fn test_thinking_description() {
    let cases = [
        ("", ""),
        ("off", "off"),
        ("adaptive", "adaptive"),
        ("high", "high"),
        ("minimal", "minimal"),
        ("8192", "8.2K tokens"),
        ("500", "500 tokens"),
    ];
    for (label, want) in cases {
        assert_eq!(want, thinking_description(label), "label {label:?}");
    }
}