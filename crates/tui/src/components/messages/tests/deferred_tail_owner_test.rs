//! Port of `deferred_tail_owner_test.go`.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::ansi;
use crate::core::layout::Model as LayoutModel;
use crate::messages::StreamCancelledMsg;
use crate::tea;
use crate::types::ToolStatus;

use super::super::common::{lock_msg, view_view};
use super::deferred_tail_reentry_test::{deferred_tail_fixture, test_deferred_tail_image_uri};
use super::image_lock;
use super::new_model;

#[tokio::test]
#[allow(clippy::await_holding_lock)] // serializes the global rendering switch across awaits
async fn deferred_tail_owner_change_returns_image_load_command() {
    let _image_lock = image_lock();
    let (mut m, _) = deferred_tail_fixture();
    let uri = test_deferred_tail_image_uri();
    m.append_to_last_message("root", &format!("![deferred image]({uri})"));
    m.append_reasoning("root", "Thinking");
    m.append_to_last_message("root", "Final answer");

    let cmd = m.append_to_last_message("root", " with its ending.");
    assert!(
        !cmd.is_none(),
        "changing owners must propagate the previous message's image load"
    );
    if let Some(msg) = cmd.run().await {
        m.update(msg);
    }
    assert!(view_view(&m.views[0]).contains("cagent-image"));
    m.finalize_stream();
    assert_eq!(
        lock_msg(m.messages.last().unwrap()).content,
        "Final answer with its ending."
    );
}

#[test]
fn deferred_tail_keeps_message_owner_across_transitions() {
    type Step = (&'static str, fn(&mut super::super::Model));
    let transitions: &[Step] = &[
        ("tool call", |m| {
            m.add_or_update_tool_call(
                "root",
                ToolCall {
                    id: "call".to_string(),
                    function: FunctionCall {
                        name: "read_file".to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Tool::default(),
                ToolStatus::Pending,
            );
        }),
        ("reasoning", |m| {
            m.append_reasoning("root", "Thinking about the result");
        }),
        ("agent return", |m| {
            m.add_agent_return("child", "root");
        }),
        ("agent switch", |m| {
            m.append_to_last_message("child", "Child response");
        }),
        ("same-agent fork", |m| {
            m.break_message_group();
        }),
    ];

    let finishes: &[Step] = &[
        ("stop", |m| {
            m.finalize_stream();
        }),
        ("cancel", |m| {
            m.update(tea::msg(StreamCancelledMsg::default()));
        }),
        ("scroll to bottom", |m| {
            m.scroll_to_bottom_now();
        }),
    ];

    for (t_name, apply_t) in transitions {
        for (f_name, apply_f) in finishes {
            let mut m = new_model(60, 8);
            m.add_user_message(&"history line\n\n".repeat(40));
            m.append_to_last_message("root", "Commentary");
            let commentary = m.messages.last().unwrap().clone();
            let _ = m.view();
            m.scroll_to_top();
            m.append_to_last_message("root", " complete.");
            assert!(!m.deferred_tail.is_empty(), "{t_name}/{f_name}");

            apply_t(&mut m);
            let _ = m.view();
            m.append_to_last_message("root", "Final answer");
            let answer = m.messages.last().unwrap().clone();
            let _ = m.view();
            m.append_to_last_message("root", " with its ending.");
            apply_f(&mut m);

            assert_eq!(lock_msg(&commentary).content, "Commentary complete.");
            assert_eq!(lock_msg(&answer).content, "Final answer with its ending.");
            assert!(m.deferred_tail.is_empty());
            if *f_name != "scroll to bottom" {
                assert!(m.user_has_scrolled);
                assert_eq!(
                    m.scroll_offset, 0,
                    "finalization must not move the scrolled-up viewport"
                );
            }
            m.scroll_to_bottom_now();
            assert!(ansi::strip(&m.view()).contains("Final answer with its ending."));
        }
    }
}
