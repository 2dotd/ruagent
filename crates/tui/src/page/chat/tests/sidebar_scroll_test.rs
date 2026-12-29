use crate::core::layout::{Model as _, Sizeable as _};
use crate::lipgloss::Position;
use crate::messages::{SidebarPosition, ThemeChangedMsg, WheelCoalescedMsg};
use crate::styles;
use crate::tea;

use super::super::render::ChatPaneCache;
use super::new_layout_test_page;

#[test]
fn chat_pane_cache_matches_render() {
    let st = styles::current();
    let chat_style = st
        .base_style
        .clone()
        .align(&[Position::Left, Position::TOP]);
    let mut cache = ChatPaneCache::default();
    for content in [
        "",
        "short",
        "one\ntwo",
        "日本語 👨‍👩‍👧 é",
        "\x1b[31mred\x1b[0m",
        "a\tb\r\nc",
    ] {
        for width in [1usize, 20, 100] {
            for height in [1usize, 10] {
                let want = chat_style
                    .clone()
                    .width(width)
                    .height(height)
                    .render(content);
                assert_eq!(cache.render(content, width, height, 1, &chat_style), want);
                assert_eq!(cache.render(content, width, height, 1, &chat_style), want);
            }
        }
    }
}

#[test]
fn sidebar_scroll_keeps_chat_pane_fresh() {
    for position in [SidebarPosition::Right, SidebarPosition::Left] {
        let mut p = new_layout_test_page(position);
        let _ = p.set_size(p.width, p.height);
        let _ = p.messages.add_user_message("first message");
        let _ = p.view();
        let sl = p.compute_sidebar_layout();
        let _ = p.update(tea::msg(WheelCoalescedMsg {
            delta: 3,
            x: (styles::APP_PADDING + sl.sidebar_start_x + 5) as i32,
            y: 10,
        }));
        let _ = p.view();

        let _ = p.messages.add_user_message("new message");
        let _ = p.view();
        let _ = p.set_size(140, 20);
        let _ = p.view();
        let _ = p.update(tea::msg(ThemeChangedMsg));
        let _ = p.view();
    }
}
