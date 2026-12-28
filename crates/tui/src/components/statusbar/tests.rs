use crate::ansi;
use crate::styles;

use super::*;

#[test]
fn new_tab_hitbox_matches_rendered_action() {
    let _g = styles::test_lock();
    for (width, label) in [
        (80usize, "+ new tab"),
        (20, "+ new tab"),
        (10, "+"),
        (3, "+"),
        (2, "+"),
        (1, "+"),
        (0, ""),
    ] {
        let mut bar = StatusBar::new(None).with_title("docker agent 界");
        bar.set_width(width);
        bar.set_show_new_tab(true);
        let row = ansi::strip(&bar.view());
        assert_eq!(width, ansi::string_width(&row), "width={width}");
        if !label.is_empty() {
            assert!(row.contains(label), "width={width} row={row:?}");
        }
        let (found, start) = match row.split_once(label) {
            Some((before, _)) if !label.is_empty() => (true, ansi::string_width(before) as isize),
            _ => (false, 0),
        };
        for x in -1..=(width as isize) {
            let want = found && x >= start && x < start + label.len() as isize;
            assert_eq!(want, bar.clicked_new_tab(x), "cell {x} of {row:?}");
        }
        bar.set_show_new_tab(false);
        assert!(
            !bar.clicked_new_tab(start),
            "disabling takes effect before repaint (width={width})"
        );
        let hidden = ansi::strip(&bar.view());
        assert!(ansi::string_width(&hidden) <= width);
        assert!(!hidden.contains('+'));
        bar.set_show_new_tab(true);
        assert_eq!(row, ansi::strip(&bar.view()));
    }
}

#[test]
fn new_tab_hitbox_after_resize_before_repaint() {
    let _g = styles::test_lock();
    let mut bar = StatusBar::new(None);
    bar.set_width(80);
    bar.set_show_new_tab(true);
    let view = ansi::strip(&bar.view());
    let (before, _) = view.split_once('+').expect("plus present");
    let old_x = ansi::string_width(before) as isize;
    bar.set_width(100);
    assert!(!bar.clicked_new_tab(old_x));
    assert!(bar.clicked_new_tab(old_x + 20));
}

#[test]
fn pause_notice_does_not_leave_hidden_new_tab_hitbox() {
    let _g = styles::test_lock();
    let mut bar = StatusBar::new(None);
    bar.set_width(20);
    bar.set_show_new_tab(true);
    let view = ansi::strip(&bar.view());
    let (before, _) = view.split_once('+').expect("plus present");
    let plus = ansi::string_width(before) as isize;
    assert!(bar.clicked_new_tab(plus));
    bar.set_status("Pausing… (/pause to cancel)");
    let row = ansi::strip(&bar.view());
    assert!(row.contains("Pausing…"));
    assert!(!row.contains('+'));
    assert!(!bar.clicked_new_tab(plus));
}
