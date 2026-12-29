//! Port of `segmented_stream_test.go`.

use crate::core::layout::Model as LayoutModel;
use crate::types::{self, MessageType};

use super::super::common::shared_message;
use super::new_model;

#[test]
fn visible_stream_retains_stable_lines_without_transcript_copies() {
    let mut m = new_model(80, 12);
    let msg = shared_message(types::agent(MessageType::Assistant, "root", "start "));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    let _ = m.view();

    for i in 0..200 {
        let mut chunk = format!("chunk-{i:03} **bold** ");
        if i % 8 == 7 {
            chunk.push_str("\n\n");
        }
        m.append_to_last_message("root", &chunk);
        let _ = m.view();
    }
    let seg = m.active_segments.as_ref().expect("active_segments");
    assert!(seg.stable.len() > 20);

    let stable_len = seg.stable.len();
    for i in 0..100 {
        let mut chunk = format!("late-{i:03} `code` ");
        if i % 8 == 7 {
            chunk.push_str("\n\n");
        }
        m.append_to_last_message("root", &chunk);
        let _ = m.view();
    }
    let seg = m.active_segments.as_ref().expect("active_segments");
    assert!(seg.stable.len() >= stable_len);
    assert!(
        seg.tail.len() <= 32,
        "mutable suffix remains structurally bounded (got {})",
        seg.tail.len()
    );
}
