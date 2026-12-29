use crate::ansi;
use crate::messages::SidebarPosition;
use crate::styles;

use super::super::chat::SidebarLayoutMode;
use super::super::hittest::{HitTest, MouseTarget};
use super::new_layout_test_page;

fn find_usage_reading_line(stripped_view: &str) -> (i32, i32) {
    for (i, line) in stripped_view.split('\n').enumerate() {
        if line.contains('◉') {
            if let Some(byte_idx) = line.find('$') {
                let col = line[..byte_idx].chars().count();
                return (i as i32, col as i32);
            }
        }
    }
    panic!("Token Usage reading line not found in sidebar view:\n{stripped_view}");
}

#[test]
fn handle_mouse_click_sidebar_usage_context_opens_context_dialog() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    let sl = p.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::Vertical);

    let view = ansi::strip(&p.sidebar.view());
    let (line, _) = find_usage_reading_line(&view);

    let mut hit = HitTest::new(&mut p).unwrap();
    let target = hit.at((styles::APP_PADDING + sl.sidebar_start_x + 1) as i32, line);
    assert_eq!(target, MouseTarget::SidebarUsageContext);
}

#[test]
fn handle_mouse_click_sidebar_usage_opens_cost_dialog() {
    let mut p = new_layout_test_page(SidebarPosition::Right);
    let sl = p.compute_sidebar_layout();
    assert_eq!(sl.mode, SidebarLayoutMode::Vertical);

    let view = ansi::strip(&p.sidebar.view());
    let (line, dollar_offset) = find_usage_reading_line(&view);

    let mut hit = HitTest::new(&mut p).unwrap();
    let target = hit.at(
        (styles::APP_PADDING + sl.sidebar_start_x) as i32 + dollar_offset,
        line,
    );
    assert_eq!(target, MouseTarget::SidebarUsage);
}
