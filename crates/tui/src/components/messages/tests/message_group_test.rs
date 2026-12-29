//! Port of `message_group_test.go`.

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_runtime::session::Session;

use crate::types::{AssistantMedia, MessageType, ToolStatus};

use super::super::common::{lock_msg, with_reasoning_block};
use super::super::ToolCallResponseEvent;
use super::new_model;

#[test]
fn break_message_group_separates_same_agent_content() {
    for reasoning in [false, true] {
        let mut m = new_model(80, 24);
        if reasoning {
            m.append_reasoning("root", "child");
            m.append_reasoning("root", " reply");
        } else {
            m.append_to_last_message("root", "child");
            m.append_to_last_message("root", " reply");
        }
        m.add_assistant_message("root", "Waiting");
        m.break_message_group();
        m.break_message_group();
        m.remove_spinner();
        m.append_assistant_media("root", Vec::new());
        if reasoning {
            m.append_reasoning("root", "parent");
            m.append_reasoning("root", " reply");
        } else {
            m.append_to_last_message("root", "parent");
            m.append_to_last_message("root", " reply");
        }

        assert_eq!(m.messages.len(), 2);
        assert_eq!(lock_msg(&m.messages[0]).content, "child reply");
        assert_eq!(lock_msg(&m.messages[1]).content, "parent reply");
    }
}

#[test]
fn break_message_group_separates_media() {
    let mut m = new_model(80, 24);
    m.append_to_last_message("root", "child");
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            id: 1,
            fallback: "child image".to_string(),
            ..Default::default()
        }],
    );
    m.break_message_group();
    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            id: 2,
            fallback: "parent image".to_string(),
            ..Default::default()
        }],
    );
    m.append_to_last_message("root", "parent");
    m.update_assistant_media(&[AssistantMedia {
        id: 1,
        fallback: "resolved child image".to_string(),
        ..Default::default()
    }]);

    assert_eq!(m.messages.len(), 2);
    assert_eq!(lock_msg(&m.messages[0]).content, "child");
    assert_eq!(
        lock_msg(&m.messages[0]).assistant_media,
        vec![AssistantMedia {
            id: 1,
            fallback: "resolved child image".to_string(),
            ..Default::default()
        }]
    );
    assert_eq!(lock_msg(&m.messages[1]).content, "parent");
    assert_eq!(
        lock_msg(&m.messages[1]).assistant_media,
        vec![AssistantMedia {
            id: 2,
            fallback: "parent image".to_string(),
            ..Default::default()
        }]
    );
}

#[test]
fn break_message_group_separates_new_tools_but_allows_updates() {
    let mut m = new_model(80, 24);
    m.append_reasoning("root", "child reasoning");
    let old_call = ToolCall {
        id: "old".to_string(),
        function: FunctionCall {
            name: "shell".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        old_call.clone(),
        Tool::default(),
        ToolStatus::Pending,
    );
    m.break_message_group();
    m.add_or_update_tool_call("root", old_call, Tool::default(), ToolStatus::Running);
    m.add_tool_result(
        &ToolCallResponseEvent {
            tool_call_id: "old".to_string(),
            response: "done".to_string(),
            result: None,
        },
        ToolStatus::Completed,
    );
    m.add_or_update_tool_call(
        "root",
        ToolCall {
            id: "new".to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool::default(),
        ToolStatus::Pending,
    );

    assert_eq!(m.messages.len(), 2);
    assert_eq!(
        lock_msg(&m.messages[0]).kind,
        MessageType::AssistantReasoningBlock
    );
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::ToolCall);
    assert_eq!(lock_msg(&m.messages[1]).tool_call.id, "new");
}

#[test]
fn break_message_group_reset_on_load() {
    let mut m = new_model(80, 24);
    m.add_user_message("old conversation");
    m.append_to_last_message("root", "old reply");
    m.break_message_group();
    let sess = Session::new();
    m.load_from_session(&sess, None);
    m.append_to_last_message("root", "new");
    m.append_to_last_message("root", " reply");

    assert_eq!(m.messages.len(), 1);
    assert_eq!(lock_msg(&m.messages[0]).content, "new reply");
}

#[test]
fn message_group_rebased_after_pending_tools_removed() {
    let mut m = new_model(80, 24);
    m.append_to_last_message("root", "old reply");
    for i in 0..4 {
        m.add_or_update_tool_call(
            "root",
            ToolCall {
                id: i.to_string(),
                function: FunctionCall {
                    name: "shell".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool::default(),
            ToolStatus::Running,
        );
    }
    m.break_message_group();
    m.append_to_last_message("root", "new");
    m.add_or_update_tool_call(
        "root",
        ToolCall {
            id: "later".to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        Tool::default(),
        ToolStatus::Pending,
    );
    m.remove_pending_tool_call_messages();
    m.append_to_last_message("root", " reply");

    assert_eq!(m.group_start, 1);
    assert_eq!(m.messages.len(), 2);
    assert_eq!(lock_msg(&m.messages[0]).content, "old reply");
    assert_eq!(lock_msg(&m.messages[1]).content, "new reply");
}

#[test]
fn message_group_rebased_after_loading_removed() {
    let mut m = new_model(80, 24);
    m.add_loading_message("Loading command");
    m.append_to_last_message("root", "old reply");
    m.break_message_group();
    m.replace_loading_with_user("new question", 0);

    assert_eq!(m.group_start, 1);
    m.append_to_last_message("root", "new");
    m.append_to_last_message("root", " reply");
    assert_eq!(m.messages.len(), 3);
    assert_eq!(lock_msg(&m.messages[2]).content, "new reply");
}

#[test]
fn remove_tool_calls() {
    let mut m = new_model(80, 24);
    m.append_reasoning("root", "plan");
    for id in ["in-block", "kept-in-block"] {
        m.add_or_update_tool_call(
            "root",
            ToolCall {
                id: id.to_string(),
                function: FunctionCall {
                    name: "shell".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool::default(),
            ToolStatus::Pending,
        );
    }
    m.break_message_group();
    for id in ["standalone", "kept"] {
        m.add_or_update_tool_call(
            "root",
            ToolCall {
                id: id.to_string(),
                function: FunctionCall {
                    name: "shell".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool::default(),
            ToolStatus::Pending,
        );
    }

    let tool_count =
        with_reasoning_block(&m.views[0], |b| b.tool_count()).expect("reasoning block");
    assert_eq!(tool_count, 2);

    m.remove_tool_calls(&["in-block".to_string(), "standalone".to_string()]);

    let (has_retracted, has_kept, count, view) = with_reasoning_block(&m.views[0], |b| {
        b.set_expanded(true);
        (
            b.has_tool_call("in-block"),
            b.has_tool_call("kept-in-block"),
            b.tool_count(),
            crate::core::layout::Model::view(b),
        )
    })
    .unwrap();
    assert!(!has_retracted);
    assert!(has_kept);
    assert_eq!(count, 1);

    let standalone: Vec<String> = m
        .messages
        .iter()
        .filter_map(|msg| {
            let guard = lock_msg(msg);
            if guard.kind == MessageType::ToolCall {
                Some(guard.tool_call.id.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(standalone, vec!["kept".to_string()]);
    assert!(!view.contains("in-block"));
}
