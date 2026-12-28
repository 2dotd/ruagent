use super::*;
use crate::components::scrollbar;

#[test]
fn test_default_layout_config() {
    let _guard = crate::styles::test_lock();
    let _pin = WorkingDirPin::new();

    let cfg = LayoutConfig::default();
    assert_eq!(1, cfg.padding_left, "default PaddingLeft should be 1");
    assert_eq!(0, cfg.padding_right, "default PaddingRight should be 0");
    assert_eq!(1, cfg.scrollbar_gap, "default ScrollbarGap should be 1");
}

#[test]
fn test_scrollbar_width_constant() {
    let _guard = crate::styles::test_lock();
    assert_eq!(1, scrollbar::WIDTH, "scrollbar.Width constant should be 1");
}

#[test]
fn test_layout_config_compute() {
    let _guard = crate::styles::test_lock();

    let cases = [
        ("default config without scrollbar", LayoutConfig::default(), 40usize, false, 39usize),
        ("default config with scrollbar", LayoutConfig::default(), 40, true, 37),
        (
            "custom config without scrollbar",
            LayoutConfig {
                padding_left: 2,
                padding_right: 1,
                scrollbar_gap: 2,
            },
            50,
            false,
            47,
        ),
        (
            "custom config with scrollbar",
            LayoutConfig {
                padding_left: 2,
                padding_right: 1,
                scrollbar_gap: 2,
            },
            50,
            true,
            44,
        ),
        ("minimum content width", LayoutConfig::default(), 2, true, 1),
    ];

    for (name, config, outer_width, scrollbar_visible, want_content_width) in cases {
        let metrics = config.compute(outer_width, scrollbar_visible);
        assert_eq!(outer_width, metrics.outer_width, "{name}");
        assert_eq!(want_content_width, metrics.content_width, "{name}");
        assert_eq!(scrollbar_visible, metrics.scrollbar_visible, "{name}");
    }
}

#[test]
fn test_metrics_accessors() {
    let _guard = crate::styles::test_lock();
    let cfg = LayoutConfig {
        padding_left: 3,
        padding_right: 2,
        scrollbar_gap: 2,
    };
    let metrics = cfg.compute(50, true);
    assert_eq!(3, metrics.padding_left());
    assert_eq!(2, metrics.padding_right());
    assert_eq!(2, metrics.scrollbar_gap());
}
