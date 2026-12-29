//! Port of `copyfeedback_test.go`.

use crate::ansi;
use crate::components::markdown;
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::lipgloss::Color;
use crate::styles;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg};
use crate::types::{self, Message, MessageType};

use super::super::copyfeedback::background_at;
use super::{find_label, hover_action_model, new_model};

#[test]
fn copied_flash_keeps_user_message_background() {
    let _guard = styles::test_lock();
    let user_msg = Message {
        kind: MessageType::User,
        content: "copy me".to_string(),
        session_position: Some(0),
        ..Default::default()
    };
    let mut m = hover_action_model(user_msg);
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let _ = m.view();

    let (line, col) = find_label(&m, types::MESSAGE_COPY_LABEL);
    let view = m.view();
    let lines: Vec<&str> = view.split('\n').collect();
    let want_bg = background_at(lines[line], col);
    assert!(
        want_bg.is_some(),
        "the user message copy label must sit on a background band"
    );

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));

    let after_view = m.view();
    let after = after_view.split('\n').collect::<Vec<_>>()[line];
    assert!(ansi::strip(after).contains(types::COPIED_FEEDBACK_LABEL));
    assert_eq!(
        background_at(after, col),
        want_bg,
        "the copied label must keep the copy label's background"
    );
}

#[test]
fn copied_flash_keeps_code_block_background() {
    let _guard = styles::test_lock();
    let mut m = new_model(80, 40);
    m.set_size(80, 40);
    m.add_shell_output_message("total 0");
    m.render_dirty = true;
    let _ = m.view();
    m.ensure_all_items_rendered();

    let (line, col) = find_label(&m, markdown::CODE_BLOCK_COPY_ICON);
    let view = m.view();
    let lines: Vec<&str> = view.split('\n').collect();
    let want_bg = background_at(lines[line], col);
    assert!(
        want_bg.is_some(),
        "the code block copy icon must sit on the code block band"
    );

    m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));

    let after_view = m.view();
    let after = after_view.split('\n').collect::<Vec<_>>()[line];
    assert!(ansi::strip(after).contains(types::COPIED_FEEDBACK_LABEL));
    assert_eq!(
        background_at(after, col),
        want_bg,
        "the copied label must keep the code block background"
    );
}

#[test]
fn test_background_at() {
    let cases: &[(&str, &str, usize, Option<Color>)] = &[
        ("plain text", "hello", 2, None),
        (
            "truecolor background",
            "\x1b[48;2;1;2;3mhello\x1b[m",
            2,
            Some(Color::Rgb(1, 2, 3)),
        ),
        (
            "basic background",
            "\x1b[41mhello\x1b[m",
            0,
            Some(Color::Basic(1)),
        ),
        (
            "bright background",
            "\x1b[102mhello\x1b[m",
            0,
            Some(Color::Basic(10)),
        ),
        (
            "indexed background",
            "\x1b[48;5;10mhello\x1b[m",
            0,
            Some(Color::Indexed(10)),
        ),
        ("reset before column", "\x1b[41mab\x1b[mcd", 3, None),
        ("bg 49 clears background", "\x1b[41mab\x1b[49mcd", 3, None),
        (
            "fg only keeps outer bg",
            "\x1b[48;2;1;2;3m  \x1b[38;5;8mhello",
            4,
            Some(Color::Rgb(1, 2, 3)),
        ),
    ];
    for (name, line, col, want) in cases {
        assert_eq!(background_at(line, *col), *want, "{name}");
    }
}
