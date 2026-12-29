//! Port of `transform_test.go`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::core::layout::Model as LayoutModel;
use crate::markdowntransform::{self, Display};
use crate::types::ToolStatus;

use super::super::common::{lock_msg, with_message_view};
use super::super::model::RenderedItem;
use super::super::Model;
use super::new_model;

fn transforming_model() -> Model {
    let display = Display::new(vec![Arc::new(|input: &markdowntransform::Input| {
        Ok(format!("T:{}", input.markdown))
    })]);
    display.start();
    let mut m = new_model(80, 24);
    m.set_markdown_display(display);
    m
}

#[test]
fn markdown_display_streaming_lifecycle() {
    let mut m = transforming_model();
    m.append_assistant_content("s", "reply", "root", "first");
    assert_eq!(
        with_message_view(&m.views[0], |mv| mv.streaming()),
        Some(true)
    );

    m.add_or_update_tool_call(
        "root",
        ToolCall {
            id: "call".to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool::default(),
        ToolStatus::Pending,
    );
    assert_eq!(
        with_message_view(&m.views[0], |mv| mv.streaming()),
        Some(true)
    );
    m.append_reasoning_content("s", "reply", "root", "thinking");
    m.rendered_items.put(
        0,
        RenderedItem {
            lines: Vec::new(),
            segments: None,
            height: 0,
        },
    );

    m.reconcile_assistant_content("s", "reply", "root", "first");
    assert_eq!(
        with_message_view(&m.views[0], |mv| mv.streaming()),
        Some(false)
    );
    assert!(m.rendered_items.get(&0).is_none());

    m.append_assistant_content("s", "cancelled", "root", "partial");
    let last_idx = m.views.len() - 1;
    m.finalize_stream();
    assert_eq!(
        with_message_view(&m.views[last_idx], |mv| mv.streaming()),
        Some(false)
    );
}

#[test]
fn markdown_transformed_splices_the_live_reply() {
    let mut m = transforming_model();
    m.append_to_last_message("root", "one");
    m.add_user_message("between");
    m.append_to_last_message("root", "two");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        m.refresh_markdown();
        let view = m.view();
        if view.contains("T:one") && view.contains("T:two") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for transforms"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let before_0 = m.rendered_items.get(&0).expect("item 0").lines.clone();
    let before_1 = m.rendered_items.get(&1).expect("item 1").lines.clone();

    m.append_to_last_message("root", " more");
    let _ = m.view();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        m.refresh_markdown();
        let view = m.view();
        if view.contains("T:two more") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for T:two more"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!m.render_dirty);
    assert_eq!(m.rendered_items.get(&0).unwrap().lines, before_0);
    assert_eq!(m.rendered_items.get(&1).unwrap().lines, before_1);
}

#[test]
fn markdown_transformed_history_rebuilds_once() {
    let mut m = transforming_model();
    m.append_to_last_message("root", "one");
    m.add_user_message("between");
    m.append_to_last_message("root", "two");
    m.add_user_message("last");
    let _ = m.view();
    let mut rebuilt = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        m.refresh_markdown();
        rebuilt = rebuilt || m.render_dirty;
        let view = m.view();
        if view.contains("T:one") && view.contains("T:two") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for transforms"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(rebuilt);
}

#[test]
fn complete_session_completes_only_that_session() {
    let mut m = transforming_model();
    m.append_assistant_content("root", "parent", "root", "parent reply");
    m.append_assistant_content("child", "reply", "worker", "child reply");
    m.complete_session("child");
    assert_eq!(
        with_message_view(&m.views[1], |mv| mv.streaming()),
        Some(false)
    );
    assert_eq!(
        with_message_view(&m.views[0], |mv| mv.streaming()),
        Some(true)
    );
}

#[test]
fn complete_session_materializes_deferred_tail() {
    let mut m = transforming_model();
    m.append_assistant_content("s", "reply", "root", "first");
    m.user_has_scrolled = true;
    m.append_assistant_content("s", "reply", "root", " tail");
    assert!(!m.deferred_tail.is_empty());
    m.complete_session("s");
    assert!(m.deferred_tail.is_empty());
    assert_eq!(lock_msg(&m.messages[0]).content, "first tail");
    assert_eq!(
        with_message_view(&m.views[0], |mv| mv.streaming()),
        Some(false)
    );
}

#[test]
fn completing_several_segments_shares_one_rebuild() {
    let mut m = transforming_model();
    m.append_assistant_content("s", "reply", "root", "before");
    m.add_or_update_tool_call(
        "root",
        ToolCall {
            id: "call".to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool::default(),
        ToolStatus::Pending,
    );
    m.append_assistant_content("s", "reply", "root", "after");
    m.add_user_message("next");
    let _ = m.view();
    assert!(!m.render_dirty);
    m.complete_session("s");
    assert!(m.render_dirty);
    for i in [0, 2] {
        assert_eq!(
            with_message_view(&m.views[i], |mv| mv.streaming()),
            Some(false),
            "segment {i}"
        );
    }
}
