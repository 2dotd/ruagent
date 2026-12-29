use std::sync::Arc;
use std::time::{Duration, Instant};

use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::ansi;
use crate::components::messages::ToolCallResponseEvent;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::types::ToolStatus;

use crate::animation::Runtime as AnimationRuntime;
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, Page as _};
use super::{new_session_state, new_test_chat_page, MockChatApp};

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

/// Shifts the turn start back so wall time appears to pass (Go advances the
/// synctest clock with `time.Sleep`).
fn advance(p: &mut ChatPage, d: Duration) {
    p.work_started_at = p.work_started_at.map(|t| t - d);
}

#[test]
fn compact_work_duration_includes_attention_pause() {
    let tool_call = ToolCall {
        id: "read".to_string(),
        function: FunctionCall {
            name: "read_file".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let read_file = Tool {
        name: "read_file".to_string(),
        ..Default::default()
    };
    let cases: Vec<(&str, Event, bool)> = vec![
        (
            "tool confirmation",
            Event::tool_call_confirmation(tool_call.clone(), read_file, "root"),
            true,
        ),
        (
            "elicitation",
            Event::ElicitationRequest {
                ctx: AgentContext::new(""),
                message: String::new(),
                mode: String::new(),
                schema: None,
                url: String::new(),
                elicitation_id: "form".to_string(),
                server_elicitation_id: String::new(),
            },
            true,
        ),
        (
            "iteration limit continued",
            Event::max_iterations_reached(10),
            true,
        ),
        (
            "iteration limit declined",
            Event::max_iterations_reached(10),
            false,
        ),
    ];
    for (name, pause, resume) in cases {
        let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
        let sess = app.session().unwrap();
        let sess_id = sess.read().unwrap().id.clone();
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            new_session_state(&sess),
            vec![],
        );
        let _ = p.messages.set_size(120, 40);
        let _ = p.set_compact_work_log(true);
        let _ = p.messages.add_user_message("question");
        let _ = p.messages.add_or_update_tool_call(
            "root",
            tool_call.clone(),
            Tool::default(),
            ToolStatus::Pending,
        );
        let _ = p.messages.add_tool_result(
            &ToolCallResponseEvent {
                tool_call_id: tool_call.id.clone(),
                response: "ok".to_string(),
                ..Default::default()
            },
            ToolStatus::Completed,
        );

        let _ = p.handle_runtime_event(&tea::msg(Event::stream_started(&sess_id, "root")));
        advance(&mut p, Duration::from_secs(3));
        let _ = p.handle_runtime_event(&tea::msg(pause));
        assert!(
            !p.working,
            "{name}: attention still pauses the working indicator"
        );
        assert!(
            !ansi::strip(&p.messages.view()).contains("· 3s"),
            "{name}: attention must not settle the turn's duration"
        );
        advance(&mut p, Duration::from_secs(4));

        if resume {
            let _ = p.handle_runtime_event(&tea::msg(Event::tool_call_response(
                &tool_call.id,
                Tool::default(),
                Some(ToolCallResult {
                    output: "ok".to_string(),
                    ..Default::default()
                }),
                "ok",
                "root",
            )));
            advance(&mut p, Duration::from_secs(2));
        }
        let _ = p.handle_runtime_event(&tea::msg(Event::stream_stopped(
            &sess_id, "root", "normal", None,
        )));
        let view = ansi::strip(&p.messages.view());
        assert!(!view.contains("Working"), "{name}");
        if resume {
            assert!(
                view.contains("· 9s"),
                "{name}: duration includes the work before the pause, the wait, and work after resuming\n{view}"
            );
        } else {
            assert!(
                view.contains("· 7s"),
                "{name}: the outer stop still settles the duration when the work never resumed\n{view}"
            );
        }
        cleanup(&mut p);
    }
}
