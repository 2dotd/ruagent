use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::messages::{InterruptMode, SendMsg};
use crate::tea::{self, KeyMod, KeyPressMsg, KEY_ESCAPE};

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, Page as _};
use super::MockChatApp;

fn new_handoff_test_page() -> (ChatPage, String) {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        super::new_session_state(&sess),
        vec![],
    );
    let _ = p.messages.set_size(100, 40);
    (p, sess_id)
}

/// DEVIATION: Go also reloads the transcript with `LoadFromSession` and
/// re-checks it; ruagent-runtime `Session` has no persisted routing
/// decisions (`Session::add_routing_decision` / `Item.routing_decision`), so
/// only the live half is ported.
#[test]
fn routed_handoff_live_and_restored() {
    for (name, phase, action) in [
        ("forced", "force_handoff", "force_handoff"),
        ("forwarded child", "force_handoff", "force_handoff"),
        ("completion hook", "after_agent_complete", "route"),
        ("entry hook", "before_agent_run", "route"),
    ] {
        let (mut p, mut sess_id) = new_handoff_test_page();
        if name == "forwarded child" {
            let _ = p.handle_runtime_event(&tea::msg(Event::stream_started(&sess_id, "parent")));
            sess_id = ruagent_runtime::session::Session::new()
                .with_parent_id(sess_id)
                .id;
        }
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
            ctx: AgentContext::new("writer"),
            session_id: sess_id.clone(),
        }));
        let call = ToolCall {
            id: "explicit".to_string(),
            function: FunctionCall {
                name: "handoff".to_string(),
                arguments: r#"{"agent":"editor"}"#.to_string(),
            },
            ..Default::default()
        };
        let def = Tool {
            name: "handoff".to_string(),
            ..Default::default()
        };
        let _ = p.handle_runtime_event(&tea::msg(Event::tool_call(
            call.clone(),
            def.clone(),
            "writer",
        )));
        let _ = p.handle_runtime_event(&tea::msg(Event::tool_call_response(
            &call.id,
            def,
            Some(ToolCallResult {
                output: "done".to_string(),
                ..Default::default()
            }),
            "done",
            "writer",
        )));

        let decision = serde_json::json!({
            "id": "routed",
            "phase": phase,
            "action": action,
            "from_agent": "editor",
            "to_agent": "reviewer",
        });
        let _ = p.handle_runtime_event(&tea::msg(Event::RoutingDecision {
            ctx: AgentContext::new("editor"),
            session_id: sess_id.clone(),
            decision: Some(decision),
        }));
        let _ = p.handle_runtime_event(&tea::msg(Event::AgentRoute {
            ctx: AgentContext::new("editor"),
            session_id: sess_id.clone(),
            invocation_id: String::new(),
            step_id: String::new(),
            phase: phase.to_string(),
            from_agent: "editor".to_string(),
            to_agent: "reviewer".to_string(),
            selected: String::new(),
            probability: None,
            evaluator: String::new(),
            model: String::new(),
            fallback_reason: String::new(),
        }));
        let frame = ansi::strip(&p.messages.view())
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            frame.contains("editor ─► reviewer"),
            "{name}: frame={frame}"
        );

        let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
            ctx: AgentContext::new("reviewer"),
            session_id: sess_id,
            message_id: String::new(),
            content: "Final answer.".to_string(),
        }));
        let out = ansi::strip(&p.messages.view())
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(out.matches("─►").count(), 2, "{name}: out={out}");
        assert!(out.contains("writer ─► editor"));
        assert!(out.contains("Final answer."));
        assert!(out.find("writer ─► editor").unwrap() < out.find("editor ─► reviewer").unwrap());
        assert!(out.find("editor ─► reviewer").unwrap() < out.find("Final answer.").unwrap());
        cleanup(&mut p);
    }
}

#[test]
fn entry_handoff_after_cancel_and_resubmit() {
    let (mut p, sess_id) = new_handoff_test_page();
    p.set_interrupt_mode(InterruptMode::None);

    let route = |p: &mut ChatPage, to: &str| {
        let decision = serde_json::json!({
            "id": to,
            "phase": "before_agent_run",
            "action": "route",
            "from_agent": "root",
            "to_agent": to,
        });
        let _ = p.update(tea::msg(Event::RoutingDecision {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            decision: Some(decision),
        }));
    };

    let _ = p.update(tea::msg(SendMsg {
        content: "first".to_string(),
        ..Default::default()
    }));
    let _ = p.update(tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.update(tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE)));
    route(&mut p, "old-target");
    assert!(!ansi::strip(&p.messages.view()).contains("old-target"));

    let _ = p.update(tea::msg(SendMsg {
        content: "second".to_string(),
        ..Default::default()
    }));
    let _ = p.update(tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
        message_id: String::new(),
        content: "cancelled reply".to_string(),
    }));
    route(&mut p, "new-target");
    let frame = ansi::strip(&p.messages.view())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(frame.contains("root ─► new-target"));
    assert!(!frame.contains("cancelled reply"));
    cleanup(&mut p);
}
