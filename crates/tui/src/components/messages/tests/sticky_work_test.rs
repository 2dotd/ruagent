//! Port of `sticky_work_test.go`.

use std::time::Duration;

use crate::ansi;
use crate::core::layout::{Model as LayoutModel, Positionable, Sizeable};
use crate::messages::WheelCoalescedMsg;
use crate::tea::{self, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, MouseReleaseMsg};
use crate::types::{self, MessageType};

use super::super::common::{lock_block, shared_message};
use super::super::sticky_work::blank_transcript_line;
use super::super::Model;
use super::work_order_test::new_compact_parity_model;

fn sticky_fixture(height: usize, answer: &str) -> Model {
    let mut m = new_compact_parity_model();
    m.set_size(64, height);
    m.set_position(8, 5);
    m.set_compact_work_log(true);
    m.add_user_message("request");
    m.set_work_status(true, Duration::ZERO);
    m.append_reasoning("root", "preview one\n\npreview two\n\npreview three");
    if !answer.is_empty() {
        m.append_to_last_message("root", answer);
    }
    let _ = m.view();
    m
}

fn sticky_frame_matches_body(m: &mut Model, header: &str, want_inset: usize) {
    let view = ansi::strip(&m.view());
    let frame: Vec<&str> = view.split('\n').collect();
    assert_eq!(frame.len(), m.height);
    let inset = m.sticky_work_inset();
    assert_eq!(inset, want_inset);
    if !header.is_empty() {
        assert!(frame[0].contains(header), "frame[0]={:?}", frame[0]);
    }
    let mut first_body_row = inset;
    if inset == 0 && !header.is_empty() {
        first_body_row = 1;
    }
    for (y, row) in frame.iter().enumerate().take(m.height).skip(first_body_row) {
        let want = ansi::strip(&m.rendered_line((m.scroll_offset + y - inset) as isize))
            .trim()
            .to_string();
        let got = row.trim_end_matches('│').trim().to_string();
        assert_eq!(got, want, "row {y}");
    }
}

fn sticky_frame_content(line: &str) -> &str {
    line.trim_end_matches('│').trim()
}

fn visible_cell(m: &Model, frame: &str, marker: &str) -> (i32, i32) {
    for (row, line) in frame.split('\n').enumerate() {
        if let Some((before, _)) = line.split_once(marker) {
            return (
                m.x_pos + ansi::string_width(before) as i32,
                m.y_pos + row as i32,
            );
        }
    }
    panic!("{marker:?} is not visible:\n{frame}");
}

#[test]
fn sticky_work_inserted_preview_rows_and_hits() {
    let mut m = sticky_fixture(4, "");
    let anchor = m.line_offsets[1];
    m.user_has_scrolled = true;
    m.set_scroll_offset(anchor + 1);
    let before = m.total_height;
    sticky_frame_matches_body(&mut m, "Working [+]", 1);
    assert_eq!(m.total_height, before);
    let frame = ansi::strip(&m.view());
    for line in ["preview one", "preview two", "preview three"] {
        assert!(frame.contains(line));
    }
    let (x, y) = (m.x_pos + 3, m.y_pos);
    let (line, col) = m.mouse_to_line_col(x, y);
    assert_eq!(line, -1);
    assert_eq!(col, 0);
    let (line, col) = m.mouse_to_line_col(x, y + 1);
    assert_eq!(line, (anchor + 1) as isize);
    assert_eq!(col, 3);
    let (line, col) = m.selection_mouse_to_line_col(x, y);
    assert_eq!(line, anchor + 1);
    assert_eq!(col, 0);

    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert_eq!(m.scroll_offset, anchor);
    assert!(lock_block(&m.work.blocks[&1]).expanded());
    assert!(!m.selection.mouse_button_down);
}

#[test]
fn inline_work_header_takes_precedence_over_sticky_user_message() {
    let mut m = sticky_fixture(8, &"answer\n\n".repeat(20));
    m.user_has_scrolled = true;
    let anchor = m.line_offsets[1];
    m.set_scroll_offset(anchor);
    let view = ansi::strip(&m.view());
    let first = view.split('\n').next().unwrap_or("");
    assert!(first.contains("Working [+]"));
    let (x, y) = (m.x_pos + 3, m.y_pos);
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(lock_block(&m.work.blocks[&1]).expanded());
}

#[test]
fn sticky_work_resize_and_bottom_reserve() {
    let mut m = sticky_fixture(6, &"answer\n\n".repeat(22));
    m.user_has_scrolled = true;
    let off = m.line_offsets[2] + 7;
    m.set_scroll_offset(off);
    for (w, h) in [(80, 10), (40, 10), (64, 4), (64, 3), (48, 5)] {
        m.set_size(w, h);
        let (header, inset) = if h < 4 {
            ("↑ request", 0)
        } else {
            ("Working [+]", 5.min(h - 1))
        };
        sticky_frame_matches_body(&mut m, header, inset);
        let cur_off = m.scroll_offset as isize;
        let (source, local) = m.global_line_to_message_line_cached(cur_off);
        assert_eq!(source, 2);
        assert_eq!(local, 7);
    }
    m.scroll_to_bottom_now();
    for height in [6, 4, 3, 5] {
        m.set_size(64, height);
        let _ = m.view();
        assert!(!m.user_has_scrolled);
        assert_eq!(
            m.scroll_offset + m.body_height(),
            m.total_height + m.bottom_slack
        );
        assert_eq!(
            m.scroll_offset,
            m.total_scrollable_height().saturating_sub(height)
        );
        let before = m.scroll_offset;
        let _ = m.view();
        assert_eq!(m.scroll_offset, before);
    }
}

#[test]
fn sticky_work_response_fold_preserves_reader_and_page_geometry() {
    let mut m = sticky_fixture(8, &"answer\n\n".repeat(25));
    lock_block(&m.work.blocks[&1]).set_expanded_immediately(true);
    m.invalidate_all_items();
    let _ = m.view();
    m.user_has_scrolled = true;
    let start = m.line_offsets[2] + 4;
    m.set_scroll_offset(start);
    sticky_frame_matches_body(&mut m, "Working [-]", 1);
    m.scroll_page_down();
    assert_eq!(m.scroll_offset, start + m.height - 1);
    m.scroll_page_up();
    assert_eq!(m.scroll_offset, start);
    let (x, y) = (m.x_pos + 4, m.y_pos);
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    sticky_frame_matches_body(&mut m, "Working [+]", 4);
    let cur_off = m.scroll_offset as isize;
    let (idx, local) = m.global_line_to_message_line_cached(cur_off);
    assert_eq!(idx, 2);
    assert_eq!(local, 4);
    assert!(m.user_has_scrolled);
}

#[test]
fn sticky_work_reader_stays_on_inert_preview_during_repaint() {
    let mut m = sticky_fixture(6, &"answer\n\n".repeat(12));
    m.user_has_scrolled = true;
    let off = m.line_offsets[1] + 1;
    m.set_scroll_offset(off);
    let start = m.scroll_offset;
    m.render_dirty = true;
    sticky_frame_matches_body(&mut m, "Working [+]", 1);
    assert_eq!(m.scroll_offset, start);
}

#[test]
fn sticky_work_keeps_preview_after_wheel_scroll() {
    for (header, completed, preview) in [
        (
            "Working [+]",
            false,
            vec!["preview two", "preview three", "preview four"],
        ),
        ("Work [+]", true, vec!["preview one"]),
    ] {
        let mut m = new_compact_parity_model();
        m.set_size(64, 8);
        m.set_position(8, 5);
        m.set_compact_work_log(true);
        m.add_user_message("request");
        m.set_work_status(true, Duration::ZERO);
        let reasoning = if completed {
            "preview one"
        } else {
            "preview one\n\npreview two\n\npreview three\n\npreview four"
        };
        m.append_reasoning("root", reasoning);
        m.append_to_last_message("root", &"answer\n\n".repeat(20));
        if completed {
            m.set_work_status(false, Duration::ZERO);
        }
        let _ = m.view();
        m.scroll_to_top();
        let (x, y) = (m.x_pos + 3, m.y_pos + 5);
        m.update(tea::msg(WheelCoalescedMsg { x, y, delta: 6 }));
        assert!(m.scroll_offset > m.line_offsets[2]);

        let view = ansi::strip(&m.view());
        let frame: Vec<&str> = view.split('\n').collect();
        assert_eq!(frame.len(), m.height);
        assert!(frame[0].contains(header));
        for (i, line) in preview.iter().enumerate() {
            assert!(frame[i + 1].contains(line));
        }
        let mut want_inset = 1 + preview.len();
        if !blank_transcript_line(&m.rendered_line(m.scroll_offset as isize)) {
            want_inset += 1;
        }
        sticky_frame_matches_body(&mut m, header, want_inset);
        assert!(sticky_frame_content(frame[1 + preview.len()]).is_empty());

        let (x, y) = (m.x_pos + 3, m.y_pos + 1);
        let (line, col) = m.mouse_to_line_col(x, y);
        assert_eq!(line, -1);
        assert_eq!(col, 0);
        m.update(tea::msg(MouseClickMsg(Mouse {
            x,
            y,
            button: MouseButton::Left,
            ..Default::default()
        })));
        assert!(!lock_block(&m.work.blocks[&1]).expanded());
        assert!(!m.selection.mouse_button_down);
    }
}

#[test]
fn compact_work_preview_gap_before_reply() {
    for sender in ["root", "other"] {
        for pinned in [false, true] {
            let first = "firstglyph";
            let wrapped = "wrappedglyph";
            let following = "followingglyph";
            let mut m = sticky_fixture(18, "");
            m.set_size(38, 18);
            let reply_msg = shared_message(types::agent(
                MessageType::Assistant,
                sender,
                &format!("{first} this reply fills one line and {wrapped} comes after it."),
            ));
            let reply_view = m.create_message_view(&reply_msg);
            m.messages.push(reply_msg);
            m.views.push(reply_view);
            m.add_user_message(&format!("{following}{}", "\nmore text".repeat(22)));
            for _ in 0..5 {
                m.add_error_message("more transcript below");
            }
            m.scroll_to_top();
            let _ = m.view();
            let reply = 2usize;
            let work_end = m.work.ends[1];
            if pinned {
                m.set_scroll_offset(work_end);
            }
            let before = ansi::strip(&m.view());
            let preview = visible_cell(&m, &before, "preview three");
            let margin = preview.1 + 1;
            let first_cell = visible_cell(&m, &before, first);
            let wrap_cell = visible_cell(&m, &before, wrapped);
            let following_cell = visible_cell(&m, &before, following);
            assert!(wrap_cell.1 > first_cell.1);
            assert!(!before.contains(types::MESSAGE_COPY_LABEL));
            let margin_line = before.split('\n').nth((margin - m.y_pos) as usize).unwrap();
            assert!(sticky_frame_content(margin_line).is_empty());
            assert_eq!(first_cell.1, margin + 1);
            let (start, total, inset) = (m.scroll_offset, m.total_height, m.sticky_work_inset());

            m.update(tea::msg(MouseMotionMsg(Mouse {
                x: first_cell.0,
                y: first_cell.1,
                ..Default::default()
            })));
            let hovered = ansi::strip(&m.view());
            let copy_cell = visible_cell(&m, &hovered, types::MESSAGE_COPY_LABEL);
            assert_eq!(copy_cell.1, margin);
            assert_eq!(m.scroll_offset, start);
            assert_eq!(m.total_height, total);
            assert_eq!(m.sticky_work_inset(), inset);

            m.update(tea::msg(MouseMotionMsg(Mouse {
                x: copy_cell.0,
                y: copy_cell.1,
                ..Default::default()
            })));
            assert_eq!(ansi::strip(&m.view()), hovered);
            let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
                x: copy_cell.0,
                y: copy_cell.1,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert!(!cmd.is_none());
            assert_eq!(m.copied_flash.as_ref().map(|f| f.msg_idx), Some(reply));
            let clicked = ansi::strip(&m.view());
            assert_eq!(
                visible_cell(&m, &clicked, types::COPIED_FEEDBACK_LABEL),
                copy_cell
            );

            m.update(tea::msg(MouseMotionMsg(Mouse {
                x: preview.0,
                y: preview.1,
                ..Default::default()
            })));
            let after = ansi::strip(&m.view());
            assert!(!after.contains(types::MESSAGE_COPY_LABEL));
            assert!(!after.contains(types::COPIED_FEEDBACK_LABEL));
            assert_eq!(after, before);
            assert_eq!(visible_cell(&m, &after, first), first_cell);
            assert_eq!(visible_cell(&m, &after, wrapped), wrap_cell);
            assert_eq!(visible_cell(&m, &after, following), following_cell);
        }
    }
}

#[test]
fn sticky_work_preview_gap_body_mapping() {
    let mut m = sticky_fixture(8, &"answer\n\n".repeat(22));
    m.user_has_scrolled = true;
    for (local, inset, synthetic) in [(0usize, 4usize, false), (1usize, 5usize, true)] {
        let start = m.line_offsets[2] + local;
        m.set_scroll_offset(start);
        let before = m.total_height;
        sticky_frame_matches_body(&mut m, "Working [+]", inset);
        let view = ansi::strip(&m.view());
        let frame: Vec<&str> = view.split('\n').collect();
        assert!(frame[3].contains("preview three"));
        assert!(sticky_frame_content(frame[4]).is_empty());
        assert!(frame[5].contains("answer"));
        assert_eq!(m.total_height, before);
        assert_eq!(m.scroll_offset, start);
        let (x, y) = (m.x_pos + 3, m.y_pos + 4);
        let (line, col) = m.mouse_to_line_col(x, y);
        if synthetic {
            assert_eq!(line, -1);
            assert_eq!(col, 0);
            m.update(tea::msg(MouseClickMsg(Mouse {
                x,
                y,
                button: MouseButton::Left,
                ..Default::default()
            })));
            assert!(!lock_block(&m.work.blocks[&1]).expanded());
            assert!(!m.selection.mouse_button_down);
        } else {
            assert_eq!(line, start as isize);
            assert_eq!(col, 3);
        }
        let (line, col) = m.selection_mouse_to_line_col(x, y + 1);
        assert_eq!(line, m.line_offsets[2] + 1);
        assert_eq!(col, 3);
    }
}

#[test]
fn sticky_work_selection_keeps_inset_stable() {
    let mut m = sticky_fixture(14, &"answer line\n\n".repeat(22));
    m.user_has_scrolled = true;
    let off = m.line_offsets[2] + 1;
    m.set_scroll_offset(off);
    let inset = m.sticky_work_inset();
    assert!(inset > 0);

    let y = m.y_pos + inset as i32 + 3;
    let want_line = m.scroll_offset + 3;
    let x = m.x_pos;
    m.update(tea::msg(MouseClickMsg(Mouse {
        x,
        y,
        button: MouseButton::Left,
        ..Default::default()
    })));
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: x + 6,
        y,
        ..Default::default()
    })));
    assert!(m.selection.has_range());
    assert_eq!(m.sticky_work_inset(), inset);
    assert_eq!(m.selection.start_line, want_line);
    assert_eq!(m.selection.end_line, want_line);
}

#[test]
fn sticky_work_scrollbar_reaches_bottom_reserve() {
    let mut m = sticky_fixture(8, &"answer\n\n".repeat(22));
    let want_bottom = m.total_scrollable_height() - m.height;
    assert!(want_bottom > m.total_height - m.height);

    m.user_has_scrolled = true;
    m.set_scroll_offset(0);
    let _ = m.view();
    let sb_x = m.scrollview.scrollbar_x();
    let y_top = m.y_pos;
    let y_bot = m.y_pos + m.height as i32 - 1;
    m.update(tea::msg(MouseClickMsg(Mouse {
        x: sb_x,
        y: y_top,
        button: MouseButton::Left,
        ..Default::default()
    })));
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: sb_x,
        y: y_bot,
        ..Default::default()
    })));
    m.update(tea::msg(MouseReleaseMsg(Mouse {
        x: sb_x,
        y: y_bot,
        button: MouseButton::Left,
        ..Default::default()
    })));

    assert_eq!(m.scroll_offset, want_bottom);
    assert!(m.is_at_bottom());
    assert!(!m.user_has_scrolled);
}
