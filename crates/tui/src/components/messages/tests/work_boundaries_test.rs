//! Port of `work_boundaries_test.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use ruagent_tools::builtin::{handoff, transfertask};

use crate::ansi;
use crate::components::tool::defaults;
use crate::core::layout::Model as LayoutModel;
use crate::messages::VisibleReplies;
use crate::types::{self, MessageType, ToolStatus};

use super::super::{RoutingDecision, ToolCallResponseEvent};
use super::work_fresh_test::expand_work;
use super::work_order_test::{new_compact_parity_model, require_work_before};

fn boundary_call(name: &str) -> ToolCall {
    ToolCall {
        id: name.to_string(),
        function: FunctionCall {
            name: name.to_string(),
            arguments: r#"{"agent":"child","task":"child task"}"#.to_string(),
        },
        ..Default::default()
    }
}

fn append_boundary_tool(m: &mut super::super::Model, name: &str) -> ToolCallResponseEvent {
    let call = boundary_call(name);
    let def = Tool {
        name: name.to_string(),
        ..Default::default()
    };
    m.add_or_update_tool_call("root", call.clone(), def, ToolStatus::Running);
    ToolCallResponseEvent {
        tool_call_id: call.id,
        response: "tool result".to_string(),
        result: Some(ToolCallResult {
            output: "tool result".to_string(),
            is_error: false,
            ..Default::default()
        }),
    }
}

fn save_boundary_tool(sess: &mut Session, name: &str, failed: bool) {
    let call = boundary_call(name);
    let mut msg = ChatMessage::new(MessageRole::Assistant, "");
    msg.reasoning_content = "parent work".to_string();
    msg.tool_calls = vec![call.clone()];
    msg.tool_definitions = vec![Tool {
        name: name.to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", msg)));

    let mut tmsg = ChatMessage::new(MessageRole::Tool, "tool result");
    tmsg.tool_call_id = call.id;
    tmsg.is_error = failed;
    sess.messages
        .push(Item::message(SessionMessage::agent("root", tmsg)));
}

#[test]
fn compact_work_handoff_live_and_reload() {
    for name in [handoff::TOOL_NAME_HANDOFF, "force_handoff"] {
        for replay in [false, true] {
            if replay && name == "force_handoff" {
                // ruagent_runtime::session::Item does not model RoutingDecision yet.
                continue;
            }
            let mut m = new_compact_parity_model();
            m.set_tool_renderers(Arc::new(defaults::new_registry()));
            m.set_compact_work_log(true);
            m.set_visible_replies(VisibleReplies::Latest);
            if replay {
                let mut sess = Session::new();
                sess.messages
                    .push(Item::message(SessionMessage::user("request")));
                sess.messages.push(Item::message(SessionMessage::agent(
                    "root",
                    ChatMessage::new(MessageRole::Assistant, "parent reply"),
                )));
                save_boundary_tool(&mut sess, name, false);
                let mut child_msg = ChatMessage::new(MessageRole::Assistant, "child reply");
                child_msg.reasoning_content = "child work".to_string();
                sess.messages
                    .push(Item::message(SessionMessage::agent("child", child_msg)));
                m.load_from_session(&sess, None);
            } else {
                m.add_user_message("request");
                m.set_work_status(true, Duration::ZERO);
                m.append_to_last_message("root", "parent reply");
                m.append_reasoning("root", "parent work");
                if name == handoff::TOOL_NAME_HANDOFF {
                    let response = append_boundary_tool(&mut m, name);
                    assert!(!ansi::strip(&m.view()).contains("─►"));
                    m.add_tool_result(&response, ToolStatus::Completed);
                    m.add_tool_result(&response, ToolStatus::Completed);
                    assert!(ansi::strip(&m.view()).contains("Working"));
                } else {
                    m.add_routing_decision(Some(&RoutingDecision {
                        id: "force-1".to_string(),
                        from_agent: "root".to_string(),
                        to_agent: "child".to_string(),
                        ..Default::default()
                    }));
                }
                m.append_reasoning("child", "child work");
                m.append_to_last_message("child", "child reply");
                m.set_work_status(false, Duration::ZERO);
            }
            require_work_before(&mut m, "Work [+]", &["child reply"]);
            assert!(!ansi::strip(&m.view()).contains("parent reply"));
            assert_eq!(m.work.ranges.len(), 1);
            expand_work(&mut m);
            require_work_before(
                &mut m,
                "Work [-]",
                &[
                    "parent reply",
                    "parent work",
                    "─►",
                    "child work",
                    "child reply",
                ],
            );
        }
    }
}

#[test]
fn compact_work_transfer_replay_does_not_invent_child_or_return() {
    let mut sess = Session::new();
    sess.messages
        .push(Item::message(SessionMessage::user("request")));
    save_boundary_tool(&mut sess, transfertask::TOOL_NAME_TRANSFER_TASK, false);
    let mut resumed = ChatMessage::new(MessageRole::Assistant, "");
    resumed.reasoning_content = "resumed work".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", resumed)));

    let mut m = new_compact_parity_model();
    m.set_tool_renderers(Arc::new(defaults::new_registry()));
    m.load_from_session(&sess, None);
    let ordinary = ansi::strip(&m.view());
    assert_eq!(ordinary.matches("Thinking").count(), 1);
    assert_eq!(
        m.message_type_count(MessageType::AssistantReasoningBlock),
        1
    );
    m.set_compact_work_log(true);
    expand_work(&mut m);
    assert_eq!(m.work.ranges.len(), 1);
    require_work_before(
        &mut m,
        "Work",
        &["parent work", "child task", "calls", "resumed work"],
    );
    let frame = ansi::strip(&m.view());
    assert!(!frame.contains(types::AGENT_RETURN_LABEL));
    assert!(!frame.contains("─►"));
    assert!(!frame.contains("tool result"));
    m.set_compact_work_log(false);
    assert_eq!(ansi::strip(&m.view()), ordinary);
}

#[test]
fn compact_work_switch_tool_failure_does_not_change_control() {
    for name in [
        handoff::TOOL_NAME_HANDOFF,
        transfertask::TOOL_NAME_TRANSFER_TASK,
    ] {
        let mut m = new_compact_parity_model();
        m.set_tool_renderers(Arc::new(defaults::new_registry()));
        m.set_compact_work_log(true);
        m.add_user_message("request");
        m.append_reasoning("root", "parent work");
        let mut response = append_boundary_tool(&mut m, name);
        response.result = Some(ToolCallResult {
            output: "tool failed".to_string(),
            is_error: true,
            ..Default::default()
        });
        response.response = "tool failed".to_string();
        m.add_tool_result(&response, ToolStatus::Error);
        m.append_reasoning("root", "resumed work");
        let _ = m.view();
        assert_eq!(m.work.ranges.len(), 1);
        expand_work(&mut m);
        let frame = ansi::strip(&m.view());
        assert!(frame.contains("tool failed"));
        assert!(!frame.contains("─►"));
        assert!(!frame.contains("root calls"));

        let mut sess = Session::new();
        sess.messages
            .push(Item::message(SessionMessage::user("request")));
        save_boundary_tool(&mut sess, name, true);
        let mut resumed = ChatMessage::new(MessageRole::Assistant, "");
        resumed.reasoning_content = "resumed work".to_string();
        sess.messages
            .push(Item::message(SessionMessage::agent("root", resumed)));
        m.load_from_session(&sess, None);
        expand_work(&mut m);
        let frame = ansi::strip(&m.view());
        assert_eq!(m.work.ranges.len(), 1);
        assert!(!frame.contains("─►"));
        assert!(!frame.contains("root calls"));
    }
}

#[test]
fn compact_work_reply_only_after_switch_keeps_turn_block() {
    let mut m = new_compact_parity_model();
    m.add_user_message("request");
    m.append_reasoning("root", "parent work");
    m.add_routing_decision(Some(&RoutingDecision {
        id: "route-1".to_string(),
        from_agent: "root".to_string(),
        to_agent: "child".to_string(),
        ..Default::default()
    }));
    m.append_to_last_message("child", "child reply");
    let ordinary = ansi::strip(&m.view());
    assert!(!ordinary.contains("─►"));
    m.set_compact_work_log(true);
    m.set_work_status(true, Duration::ZERO);
    expand_work(&mut m);
    require_work_before(&mut m, "Working", &["─►", "child reply"]);
    assert_eq!(m.work.ranges.len(), 1);
    m.set_compact_work_log(false);
    assert_eq!(ansi::strip(&m.view()), ordinary);
}

#[test]
fn compact_work_live_delegation_and_return_ordering() {
    let mut m = new_compact_parity_model();
    m.set_tool_renderers(Arc::new(defaults::new_registry()));
    m.set_compact_work_log(true);
    m.set_visible_replies(VisibleReplies::Latest);

    m.add_user_message("request");
    m.set_work_status(true, Duration::ZERO);
    m.append_to_last_message("root", "parent prose");
    m.append_reasoning("root", "parent work");
    let response = append_boundary_tool(&mut m, transfertask::TOOL_NAME_TRANSFER_TASK);

    m.add_agent_delegation("root", "child");
    m.append_to_last_message("child", "child prose");
    m.append_reasoning("child", "child work");

    m.add_agent_return("child", "root");
    m.add_tool_result(&response, ToolStatus::Completed);
    m.append_reasoning("root", "resumed work");
    m.append_to_last_message("root", "final reply");
    m.set_work_status(false, Duration::ZERO);

    require_work_before(&mut m, "Work [+]", &["final reply"]);
    let frame = ansi::strip(&m.view());
    assert!(!frame.contains("parent prose"));
    assert!(!frame.contains("child prose"));
    assert_eq!(m.work.ranges.len(), 1);
    expand_work(&mut m);
    require_work_before(
        &mut m,
        "Work [-]",
        &[
            "parent prose",
            "parent work",
            "calls",
            "child prose",
            "child work",
            types::AGENT_RETURN_LABEL,
            "resumed work",
            "final reply",
        ],
    );
    assert!(!ansi::strip(&m.view()).contains("─►"));

    m.set_visible_replies(VisibleReplies::Three);
    require_work_before(
        &mut m,
        "Work [-]",
        &[
            "calls",
            types::AGENT_RETURN_LABEL,
            "parent prose",
            "child prose",
            "final reply",
        ],
    );
    assert_eq!(m.work.ranges.len(), 1);

    m.set_compact_work_log(false);
    let ordinary = ansi::strip(&m.view());
    assert!(!ordinary.contains("root calls"));
    assert!(ordinary.contains(types::AGENT_RETURN_LABEL));
}

#[test]
fn compact_work_parallel_interleaved_agents_keep_reply_intact() {
    let mut m = new_compact_parity_model();
    m.set_compact_work_log(true);
    m.set_visible_replies(VisibleReplies::Latest);

    m.add_user_message("request");
    m.append_assistant_content("sess-a", "msg-a", "agent-a", "alpha head ");
    m.append_assistant_content("sess-b", "msg-b", "agent-b", "beta reply");
    m.append_assistant_content("sess-a", "msg-a", "agent-a", "alpha tail");

    let collapsed = ansi::strip(&m.view());
    assert!(collapsed.contains("alpha head"));
    assert!(collapsed.contains("alpha tail"));
    assert!(!collapsed.contains("beta reply"));

    expand_work(&mut m);
    let expanded = ansi::strip(&m.view());
    assert!(!expanded.contains("─►"));
    require_work_before(
        &mut m,
        "Work [-]",
        &["beta reply", "alpha head", "alpha tail"],
    );
}
