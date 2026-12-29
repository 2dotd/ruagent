//! Port of `transcript_representation_regression_test.go`.

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::tea::{self, Mouse, MouseMotionMsg};
use crate::types::{self, MessageType};

use super::super::common::shared_message;
use super::super::Model;
use super::new_model;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct TranscriptInvariant {
    pub total: usize,
    pub offset: usize,
    pub max: usize,
    pub user_has_scrolled: bool,
    pub active_start: isize,
    pub active_end: isize,
    pub deferred_index: isize,
    pub deferred_n: usize,
}

pub(super) fn capture_transcript_invariant(m: &Model) -> TranscriptInvariant {
    let (active_start, active_end) = if let Some(ref s) = m.active_segments {
        (s.start as isize, (s.start + s.height()) as isize)
    } else {
        (-1, -1)
    };
    TranscriptInvariant {
        total: m.total_height,
        offset: m.scroll_offset,
        max: m.total_scrollable_height().saturating_sub(m.height),
        user_has_scrolled: m.user_has_scrolled,
        active_start,
        active_end,
        deferred_index: m.deferred_tail_index,
        deferred_n: m.deferred_tail.len(),
    }
}

fn assert_transcript_exists_and_is_canonical(m: &mut Model) {
    let frame = m.view();
    if m.total_height > 0 && m.scroll_offset < m.total_height {
        assert!(
            !ansi::strip(&frame).trim().is_empty(),
            "nonempty in-range transcript produced an empty viewport"
        );
    }
    if let Some(ref s) = m.active_segments {
        assert_eq!(
            m.rendered_lines.len(),
            s.start,
            "active suffix must have exactly one owner; flattened prefix ends at its boundary"
        );
        assert_eq!(
            m.total_height,
            s.start + s.height(),
            "active suffix must end at total height"
        );
    } else {
        assert_eq!(
            m.rendered_lines.len(),
            m.total_height,
            "flattened transcript must own every content line"
        );
    }
}

#[test]
fn scroll_hover_alternation_preserves_transcript_representation() {
    type Case = (&'static str, fn(&mut Model));
    let cases: &[Case] = &[
        ("idle-flattened", |m| {
            m.focused = true;
            m.selected_message_index = (m.messages.len() - 1) as isize;
            let idx = m.messages.len() - 1;
            m.invalidate_item(idx);
            let _ = m.view();
        }),
        ("active-virtual-suffix", |_| {}),
        ("scrolled-deferred-tail", |m| {
            m.scroll_page_up();
            for i in 0..20 {
                m.append_to_last_message("root", &format!("deferred-{i:02} **bold** λ界\n\n"));
            }
        }),
    ];

    for (name, setup) in cases {
        let mut m = new_model(72, 10);
        for i in 0..3 {
            let msg = shared_message(types::agent(
                MessageType::Assistant,
                "root",
                &format!("history-{i}\n\n{}", "long transcript line\n\n".repeat(60)),
            ));
            let view = m.create_message_view(&msg);
            m.messages.push(msg);
            m.views.push(view);
        }
        let _ = m.view();
        m.scroll_to_bottom_now();
        setup(&mut m);
        assert_transcript_exists_and_is_canonical(&mut m);

        m.focused = false;
        m.selected_message_index = -1;
        let last_idx = m.messages.len() - 1;
        m.refresh_rendered_item(last_idx);
        assert_transcript_exists_and_is_canonical(&mut m);

        for delta in [-1, -1_000_000, 1, 1_000_000, -3, 3, -3, 3] {
            m.scroll_by_wheel(delta);
            let before = capture_transcript_invariant(&m);
            for (mx, my) in [
                (20, 1),
                (20, m.height as i32 + 3),
                (20, 1),
                (20, m.height as i32 + 3),
            ] {
                m.update(tea::msg(MouseMotionMsg(Mouse {
                    x: mx,
                    y: my,
                    ..Default::default()
                })));
                assert_transcript_exists_and_is_canonical(&mut m);
                let after = capture_transcript_invariant(&m);
                assert_eq!(
                    before, after,
                    "{name}: hover/leave changed transcript geometry, follow state, boundaries, or materialization"
                );
            }
        }
    }
}
