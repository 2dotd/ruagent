//! Port of `selection_test.go`.

use crate::ansi;
use crate::components::markdown::{self, FastRenderer};
use crate::core::layout::{Model as LayoutModel, Sizeable};
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};
use crate::types::{self, MessageType};

use super::super::common::shared_message;
use super::super::copyfeedback::{CopiedFlash, CopiedFlashExpiredMsg};
use super::super::selection::{DebouncedCopyMsg, SelectionState};
use super::super::Model;
use super::new_model;

fn new_selection_model(lines: Vec<&str>) -> Model {
    let mut m = new_model(80, 24);
    m.rendered_lines = lines.into_iter().map(String::from).collect();
    m.total_height = m.rendered_lines.len();
    m.render_dirty = false;
    m
}

fn click(m: &mut Model, x: usize, y: usize) {
    m.update(tea::msg(MouseClickMsg(Mouse {
        x: x as i32,
        y: y as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
}

fn motion(m: &mut Model, x: usize, y: usize) {
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: x as i32,
        y: y as i32,
        ..Default::default()
    })));
}

fn release(m: &mut Model, x: usize, y: usize) -> tea::Cmd {
    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x: x as i32,
        y: y as i32,
        button: MouseButton::Left,
        ..Default::default()
    })))
}

#[test]
fn double_click_drag_extends_selection_and_copies_range() {
    let mut m = new_selection_model(vec![
        "hello world foo",
        "second line here",
        "third line ends",
    ]);

    click(&mut m, 2, 0);
    release(&mut m, 2, 0);
    assert!(!m.selection.active);

    click(&mut m, 2, 0);
    assert!(m.selection.active);
    assert!(m.selection.mouse_button_down);
    assert!(m.selection.anchored);
    let pending_id = m.selection.pending_copy_id;

    motion(&mut m, 5, 2);
    let (start_line, start_col, end_line, end_col) = m.selection.normalized();
    assert_eq!(start_line, 0);
    assert_eq!(start_col, 0);
    assert_eq!(end_line, 2);
    assert_eq!(end_col, 5);

    let cmd = release(&mut m, 5, 2);
    assert!(!cmd.is_none());
    assert_eq!(
        m.extract_selected_text(),
        "hello world foo\nsecond line here\nthird"
    );
    assert!(m
        .handle_debounced_copy(DebouncedCopyMsg {
            click_id: pending_id
        })
        .is_none());
}

#[test]
fn double_click_without_drag_still_copies_word() {
    let mut m = new_selection_model(vec!["hello world foo"]);

    click(&mut m, 2, 0);
    release(&mut m, 2, 0);
    click(&mut m, 2, 0);
    release(&mut m, 2, 0);

    assert!(m.selection.active);
    assert_eq!(m.extract_selected_text(), "hello");
    let id = m.selection.pending_copy_id;
    assert!(!m
        .handle_debounced_copy(DebouncedCopyMsg { click_id: id })
        .is_none());
}

#[test]
fn double_click_drag_upwards_extends_backwards() {
    let mut m = new_selection_model(vec!["first line here", "hello world foo"]);

    click(&mut m, 7, 1);
    release(&mut m, 7, 1);
    click(&mut m, 7, 1);
    assert!(m.selection.anchored);

    motion(&mut m, 6, 0);
    let (start_line, start_col, end_line, end_col) = m.selection.normalized();
    assert_eq!(start_line, 0);
    assert_eq!(start_col, 6);
    assert_eq!(end_line, 1);
    assert_eq!(end_col, 11);

    let cmd = release(&mut m, 6, 0);
    assert!(!cmd.is_none());
    assert_eq!(m.extract_selected_text(), "line here\nhello world");
}

#[test]
fn selection_clear_keeps_multi_click_tracking() {
    let mut s = SelectionState::default();
    s.detect_click_type(3, 7);
    s.start(3, 7);
    s.clear();

    assert!(!s.active);
    assert_eq!(s.click_count, 1);
    assert!(s.last_click_time.is_some());
    assert_eq!(s.detect_click_type(3, 7), 2);
}

#[test]
fn triple_click_selects_line_and_copies_via_debounce() {
    let mut m = new_selection_model(vec!["  hello world foo   ", "second line"]);

    for _ in 0..2 {
        click(&mut m, 4, 0);
        release(&mut m, 4, 0);
    }
    click(&mut m, 4, 0);
    assert!(m.selection.active);
    assert!(m.selection.anchored);
    release(&mut m, 4, 0);

    assert_eq!(m.extract_selected_text(), "hello world foo");
    let id = m.selection.pending_copy_id;
    assert!(!m
        .handle_debounced_copy(DebouncedCopyMsg { click_id: id })
        .is_none());
}

#[test]
fn triple_click_drag_extends_selection() {
    let mut m = new_selection_model(vec!["first line", "second line", "third line"]);

    for _ in 0..2 {
        click(&mut m, 3, 0);
        release(&mut m, 3, 0);
    }
    click(&mut m, 3, 0);
    assert!(m.selection.mouse_button_down);

    motion(&mut m, 6, 2);
    let cmd = release(&mut m, 6, 2);
    assert!(!cmd.is_none());
    assert_eq!(m.extract_selected_text(), "first line\nsecond line\nthird");
}

#[test]
fn double_click_on_blank_line_falls_back_to_drag_selection() {
    let mut m = new_selection_model(vec!["hello world", "", "second line"]);

    click(&mut m, 3, 1);
    release(&mut m, 3, 1);
    click(&mut m, 3, 1);
    assert!(m.selection.mouse_button_down);
    assert!(m.is_selecting());

    motion(&mut m, 8, 2);
    let cmd = release(&mut m, 8, 2);
    assert!(!cmd.is_none());
    assert_eq!(m.extract_selected_text(), "second l");
    assert!(!m.is_selecting());
}

#[test]
fn drag_release_resets_click_tracking() {
    let mut m = new_selection_model(vec!["first line here", "second line here"]);

    click(&mut m, 0, 0);
    motion(&mut m, 10, 1);
    let cmd = release(&mut m, 10, 1);
    assert!(!cmd.is_none());

    click(&mut m, 0, 0);
    assert_eq!(m.selection.click_count, 1);
    assert!(m.selection.mouse_button_down);
    assert!(!m.selection.anchored);

    motion(&mut m, 11, 1);
    let cmd = release(&mut m, 11, 1);
    assert!(!cmd.is_none());
    assert_eq!(m.extract_selected_text(), "first line here\nsecond line");
}

#[test]
fn fourth_quick_click_cycles_back_to_drag_selection() {
    let mut s = SelectionState::default();
    assert_eq!(s.detect_click_type(0, 5), 1);
    assert_eq!(s.detect_click_type(0, 5), 2);
    assert_eq!(s.detect_click_type(0, 5), 3);
    assert_eq!(s.detect_click_type(0, 5), 1);
}

#[test]
fn copied_feedback_label_width_matches_copy_labels() {
    let want = ansi::string_width(types::COPIED_FEEDBACK_LABEL);
    assert_eq!(want, ansi::string_width(types::MESSAGE_COPY_LABEL));
    assert_eq!(want, ansi::string_width(markdown::CODE_BLOCK_COPY_ICON));
}

#[test]
fn apply_copied_flash_swaps_label() {
    let line = format!("        {}", types::MESSAGE_COPY_LABEL);
    let mut m = new_selection_model(vec![&line]);
    m.line_offsets = vec![0];

    m.copied_flash = Some(CopiedFlash {
        msg_idx: 0,
        local_line: 0,
        code_block: false,
        seq: 1,
    });
    let out = m.apply_copied_flash(vec![line.clone()], 0);

    let plain = ansi::strip(&out[0]);
    assert!(plain.contains(types::COPIED_FEEDBACK_LABEL));
    assert!(!plain.contains(types::MESSAGE_COPY_LABEL));
    assert_eq!(ansi::string_width(&out[0]), ansi::string_width(&line));

    m.handle_copied_flash_expired(CopiedFlashExpiredMsg { seq: 0 });
    assert!(m.copied_flash.is_some());
    m.handle_copied_flash_expired(CopiedFlashExpiredMsg { seq: 1 });
    assert!(m.copied_flash.is_none());

    let out = m.apply_copied_flash(vec![line.clone()], 0);
    assert_eq!(out[0], line);
}

#[test]
fn apply_copied_flash_offscreen_is_noop() {
    let line = format!("        {}", types::MESSAGE_COPY_LABEL);
    let mut m = new_selection_model(vec![&line]);
    m.line_offsets = vec![0];
    m.copied_flash = Some(CopiedFlash {
        msg_idx: 0,
        local_line: 0,
        code_block: false,
        seq: 1,
    });

    let out = m.apply_copied_flash(vec!["other".to_string()], 5);
    assert_eq!(out[0], "other");
}

#[test]
fn click_on_copy_label_flashes_copied() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let msg = shared_message(types::agent(MessageType::Assistant, "", "hello response"));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    m.render_dirty = true;
    let _ = m.view();

    motion(&mut m, 5, 0);
    let _ = m.view();

    let mut found = None;
    for i in 0..m.total_height {
        let rendered = m.rendered_line(i as isize);
        let plain = ansi::strip(&rendered);
        if let Some((before, _)) = plain.split_once(types::MESSAGE_COPY_LABEL) {
            found = Some((i, ansi::string_width(before)));
            break;
        }
    }
    let (line, col) = found.expect("hovered assistant message should render the copy label");

    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!cmd.is_none());
    assert!(m.copied_flash.is_some());

    let out = ansi::strip(&m.view());
    assert!(out.contains(types::COPIED_FEEDBACK_LABEL));
    assert!(!out.contains(types::MESSAGE_COPY_LABEL));

    let seq = m.copied_flash.as_ref().unwrap().seq;
    m.handle_copied_flash_expired(CopiedFlashExpiredMsg { seq });
    let out = ansi::strip(&m.view());
    assert!(out.contains(types::MESSAGE_COPY_LABEL));
}

#[test]
fn double_click_rendered_markdown_words() {
    // Rendering reads the global theme; serialize with theme-changing tests.
    let _theme = crate::styles::test_lock();
    let cases = [
        (
            "table first cell",
            "| First | Second | Third |\n| --- | --- | --- |\n| alpha | bravo | charlie |",
            "alpha",
        ),
        (
            "table middle cell",
            "| First | Second | Third |\n| --- | --- | --- |\n| alpha | bravo | charlie |",
            "bravo",
        ),
        (
            "table last cell",
            "| First | Second | Third |\n| --- | --- | --- |\n| alpha | bravo | charlie |",
            "charlie",
        ),
        ("bold", "A **bold** word.", "bold"),
        ("inline code", "Run `command_name` now.", "command_name"),
        ("blockquote", "> quoted text", "quoted"),
        ("unicode quotes", "Say “hello” now.", "hello"),
        ("unicode dash", "hello—world", "world"),
        ("nonbreaking space", "hello\u{00a0}world", "hello"),
        ("wide character", "界 next", "界"),
        ("combining mark", "cafe\u{0301} next", "cafe\u{0301}"),
        ("emoji prefix", "👩\u{200d}💻hello next", "hello"),
        ("emoji", "👩\u{200d}💻 next", "👩\u{200d}💻"),
        ("emoji variation selector", "☀️ next", "☀️"),
    ];

    for (name, md, word) in cases {
        let rendered = FastRenderer::new(80).render(md);
        let lines: Vec<&str> = rendered.split('\n').collect();
        let mut matched = false;
        for (line, rendered_line) in lines.iter().enumerate() {
            let plain = ansi::strip(rendered_line);
            let Some((before, _)) = plain.split_once(word) else {
                continue;
            };
            matched = true;
            let start = ansi::string_width(before);
            let word_w = ansi::string_width(word);
            for col in start..start + word_w {
                let mut m = new_selection_model(lines.clone());
                for _ in 0..2 {
                    click(&mut m, col, line);
                    release(&mut m, col, line);
                }
                assert!(m.selection.anchored, "{name}: col {col}");
                assert_eq!(m.extract_selected_text(), word, "{name}: col {col}");
                assert_eq!(m.selection.start_col, start, "{name}: col {col}");
                assert_eq!(m.selection.end_col, start + word_w, "{name}: col {col}");
            }
            break;
        }
        assert!(matched, "{name}: word {word:?} not found");
    }
}

#[test]
fn select_word_at_keeps_border_coordinates() {
    for line in [
        "│alpha│bravo│charlie│",
        "┃ alpha ┃",
        "alpha │ bravo │ charlie",
    ] {
        for word in ["alpha", "bravo", "charlie"] {
            let Some((before, _)) = line.split_once(word) else {
                continue;
            };
            let start = ansi::string_width(before);
            for col in start..start + word.len() {
                let mut m = new_selection_model(vec![line]);
                assert!(m.select_word_at(0, col));
                assert_eq!(m.extract_selected_text(), word);
                assert_eq!(m.selection.start_col, start);
                assert_eq!(m.selection.end_col, start + word.len());
            }
        }
    }
}

#[test]
fn multi_click_drag_back_to_press_copies_selection() {
    for clicks in [2, 3] {
        let mut m = new_selection_model(vec!["hello world"]);
        for _ in 0..clicks - 1 {
            click(&mut m, 2, 0);
            release(&mut m, 2, 0);
        }
        click(&mut m, 2, 0);
        let pending_id = m.selection.pending_copy_id;
        motion(&mut m, 3, 0);
        motion(&mut m, 2, 0);
        let cmd = release(&mut m, 2, 0);
        assert!(!cmd.is_none(), "clicks={clicks}");
        assert!(!m.is_selecting());
        assert!(m
            .handle_debounced_copy(DebouncedCopyMsg {
                click_id: pending_id
            })
            .is_none());
        if clicks == 2 {
            assert_eq!(m.extract_selected_text(), "hello");
        } else {
            assert_eq!(m.extract_selected_text(), "hello world");
        }
    }
}

#[test]
fn selection_highlight_preserves_graphemes() {
    for line in [
        "界 next",
        "👩\u{200d}💻hello next",
        "☀️ next",
        "cafe\u{0301} next",
    ] {
        let mut m = new_selection_model(vec![line]);
        assert!(m.select_word_at(0, 1));
        let highlighted = m.highlight_line(line, m.selection.start_col, m.selection.end_col);
        assert_eq!(ansi::strip(&highlighted), line);
        assert_eq!(ansi::string_width(&highlighted), ansi::string_width(line));
    }
}

#[test]
fn single_click_drag_back_to_press_does_not_copy() {
    for line in ["hello world", "界 next", "👩\u{200d}💻 next"] {
        let mut m = new_selection_model(vec![line]);
        click(&mut m, 1, 0);
        motion(&mut m, 3, 0);
        motion(&mut m, 1, 0);
        let cmd = release(&mut m, 1, 0);
        assert!(cmd.is_none(), "line {line:?}");
        assert!(m.extract_selected_text().is_empty(), "line {line:?}");
        assert!(!m.is_selecting());
    }
}
