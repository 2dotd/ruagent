use std::time::{Duration, Instant};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::ansi;
use crate::components::messages::ToolCallResponseEvent;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::types::ToolStatus;

use super::super::chat::Page as _;
use super::new_test_chat_page;

#[test]
fn compact_work_status_follows_turn_state_for_each_exchange() {
    let mut p = new_test_chat_page();
    p.working = false;
    let _ = p.messages.set_size(120, 40);
    let _ = p.set_compact_work_log(true);

    fn run_turn(p: &mut super::super::chat::ChatPage, id: &str, elapsed: Duration) {
        let _ = p.messages.add_user_message(&format!("question {id}"));
        let _ = p.messages.add_or_update_tool_call(
            "root",
            ToolCall {
                id: id.to_string(),
                function: FunctionCall {
                    name: "read_file".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool::default(),
            ToolStatus::Pending,
        );
        let _ = p.messages.add_tool_result(
            &ToolCallResponseEvent {
                tool_call_id: id.to_string(),
                response: "ok".to_string(),
                ..Default::default()
            },
            ToolStatus::Completed,
        );

        let _ = p.set_working(true);
        assert!(ansi::strip(&p.messages.view()).contains("Working"));

        p.work_started_at = Some(Instant::now() - elapsed);
        let _ = p.finish_work_turn();
        assert!(!ansi::strip(&p.messages.view()).contains("Working"));
    }

    run_turn(&mut p, "first", Duration::from_secs(3));
    assert!(ansi::strip(&p.messages.view()).contains("· 3s"));

    run_turn(&mut p, "second", Duration::from_secs(7));
    let view = ansi::strip(&p.messages.view());
    assert!(view.contains("· 3s"));
    assert!(view.contains("· 7s"));
}
