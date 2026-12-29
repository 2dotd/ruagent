//! Port of `inline_edit_blink_test.go`. Go's `synctest` bubble becomes a
//! paused tokio clock (the blink deadlines read it). Go's `require.Same` on
//! `&lineOffsets[0]` / `&renderedLines[0]` compares the vectors' buffers.
//! Go calls `input.Expose(cursor, nil)` after cancelling the edit; the
//! textarea is dropped with the edit here, so there is nothing to retire.

use super::transcript_representation_regression_test::capture_transcript_invariant;
use super::*;
use crate::core::input::{expose, BlinkMsg};
use crate::tea::{msg, Msg, PasteMsg};

#[allow(clippy::await_holding_lock)] // serializes global theme reads across blink awaits
#[tokio::test(start_paused = true)]
async fn inline_edit_blink_preserves_transcript() {
    let _g = crate::styles::test_lock();
    for (name, size) in [("short", 4usize), ("long", 1000)] {
        let mut m = new_model(72, 12);
        for _ in 0..size {
            let _ = m.add_user_message("transcript history");
        }
        let index = size / 2;
        let _ = m.start_inline_edit(index, index, "multiline edit\nwith a second line");
        let cmd = expose(None, m.cursor_input());
        m.update_scroll_state();
        m.user_has_scrolled = true;
        let offset = m.line_offsets[index];
        m.set_scroll_offset(offset);
        let visible = m.view();
        assert!(
            ansi::strip(&visible).contains("with a second line"),
            "{name}"
        );
        let (lines, offsets) = (m.rendered_lines.as_ptr(), m.line_offsets.as_ptr());
        let geometry = capture_transcript_invariant(&m);
        let generation = m.visual_generation();

        let tick: Msg = cmd.0.expect("blink command").await.expect("blink msg");
        let tick = *tick.downcast_ref::<BlinkMsg>().expect("a BlinkMsg");
        let next = tick.apply(m.cursor_input());
        assert!(!next.is_none(), "{name}");
        let hidden = m.view();
        assert_ne!(visible, hidden, "the caret must visibly blink ({name})");
        assert_eq!(
            ansi::strip(&visible),
            ansi::strip(&hidden),
            "blinking must not change text ({name})"
        );
        assert!(m.visual_generation() > generation, "{name}");
        assert_eq!(geometry, capture_transcript_invariant(&m), "{name}");
        assert_eq!(
            offsets,
            m.line_offsets.as_ptr(),
            "blinking rebuilt all transcript offsets (history: {size} items)"
        );
        assert_eq!(
            lines,
            m.rendered_lines.as_ptr(),
            "blinking rebuilt all transcript lines (history: {size} items)"
        );

        // Real edits still update text and layout, and wake the caret.
        let _ = m.update(msg(PasteMsg {
            content: "\na pasted line".to_string(),
        }));
        assert!(m.cursor_input().unwrap().virtual_cursor(), "{name}");
        assert!(ansi::strip(&m.view()).contains("a pasted line"), "{name}");
        assert_eq!(geometry.total + 1, m.total_height, "{name}");

        let _ = m.cancel_inline_edit();
        let restored = ansi::strip(&m.view());
        assert!(restored.contains("transcript history"), "{name}");
        assert!(!restored.contains("a pasted line"), "{name}");
    }
}
