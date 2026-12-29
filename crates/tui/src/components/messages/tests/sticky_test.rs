//! Port of `sticky_test.go`.

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg};

use super::super::common::lock_msg;
use super::super::{set_sticky_user_message_enabled, Model};
use super::{new_model, sticky_lock};

fn new_sticky_model() -> Model {
    new_model(60, 10)
}

fn add_turn(m: &mut Model, prompt: &str, lines: usize) {
    m.add_user_message(prompt);
    m.add_assistant_message("root", "");
    m.append_to_last_message("root", &"answer line\n\n".repeat(lines));
}

#[test]
fn sticky_user_message_pins_first_line_when_scrolled_away() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "first question\nsecond line", 40);
    let _ = m.view();

    assert!(
        m.sticky_user_message_row(0).is_empty(),
        "nothing to pin at the top"
    );

    let total = m.total_scrollable_height();
    m.set_scroll_offset(total);
    let view = m.view();
    let first = ansi::strip(view.split('\n').next().unwrap_or(""));

    assert!(first.contains("↑ first question"));
    assert!(!first.contains("second line"));
    assert_eq!(
        ansi::string_width(&m.sticky_user_message_row(m.scroll_offset)),
        m.content_width()
    );
}

#[test]
fn sticky_user_message_truncates_long_first_line() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, &"word ".repeat(40), 40);
    let _ = m.view();
    let total = m.total_scrollable_height();
    m.set_scroll_offset(total);
    let _ = m.view();

    let row = m.sticky_user_message_row(m.scroll_offset);
    assert!(!row.is_empty());
    assert_eq!(ansi::string_width(&row), m.content_width());
    assert!(ansi::strip(&row).contains('…'));
}

#[test]
fn sticky_user_message_hidden_while_user_message_still_visible() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "question", 40);
    let _ = m.view();

    m.set_scroll_offset(1);
    let _ = m.view();
    assert!(
        m.sticky_user_message_row(m.scroll_offset).is_empty(),
        "a partially visible user message is not pinned"
    );
}

#[test]
fn sticky_user_message_follows_latest_turn() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "old question", 30);
    add_turn(&mut m, "new question", 40);
    let _ = m.view();

    let total = m.total_scrollable_height();
    m.set_scroll_offset(total);
    let _ = m.view();
    let row = ansi::strip(&m.sticky_user_message_row(m.scroll_offset));
    assert!(row.contains("new question"));
    assert!(!row.contains("old question"));
}

#[test]
fn sticky_user_message_yields_to_next_user_message_at_top() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "old question", 30);
    add_turn(&mut m, "new question", 40);
    let _ = m.view();

    let next = (1..m.messages.len())
        .find(|&i| lock_msg(&m.messages[i]).content == "new question")
        .expect("new question found");

    let start_line = m.line_offsets[next];
    assert!(ansi::strip(&m.sticky_user_message_row(start_line - 3)).contains("old question"));
    assert!(
        m.sticky_user_message_row(start_line).is_empty(),
        "incoming user message takes over the top"
    );
}

#[test]
fn sticky_user_message_can_be_disabled() {
    let _lock = sticky_lock();
    set_sticky_user_message_enabled(false);
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            set_sticky_user_message_enabled(true);
        }
    }
    let _reset = Reset;

    let mut m = new_sticky_model();
    add_turn(&mut m, "question", 40);
    let _ = m.view();
    let total = m.total_scrollable_height();
    m.set_scroll_offset(total);
    let view = m.view();

    assert!(m.sticky_user_message_row(m.scroll_offset).is_empty());
    assert!(!ansi::strip(view.split('\n').next().unwrap_or("")).contains("↑ question"));
}

#[test]
fn sticky_user_message_click_jumps_to_message() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "old question", 30);
    add_turn(&mut m, "new question", 40);
    let _ = m.view();
    let total = m.total_scrollable_height();
    m.set_scroll_offset(total);
    let _ = m.view();
    assert!(ansi::strip(&m.sticky_user_message_row(m.scroll_offset)).contains("new question"));

    let target = m
        .messages
        .iter()
        .position(|msg| lock_msg(msg).content == "new question")
        .expect("new question found");

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: 5,
        y: m.y_pos + 1,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(
        m.scroll_offset,
        m.total_scrollable_height() - m.height,
        "clicking below the pinned row must not jump"
    );

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: 5,
        y: m.y_pos,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(m.scroll_offset, m.line_offsets[target]);
    assert!(m.user_has_scrolled);

    let _ = m.view();
    assert!(
        m.sticky_user_message_row(m.scroll_offset).is_empty(),
        "pin disappears once the message is on screen"
    );
}

#[test]
fn sticky_user_message_click_ignored_without_pin() {
    let _lock = sticky_lock();
    let mut m = new_sticky_model();
    add_turn(&mut m, "question", 40);
    let _ = m.view();
    m.set_scroll_offset(0);

    assert!(!m.jump_to_sticky_user_message(5, m.y_pos));
}
