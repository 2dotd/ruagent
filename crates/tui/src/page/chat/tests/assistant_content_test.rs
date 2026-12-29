use std::sync::Arc;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};
use ruagent_runtime::session::Message as SessionMessage;

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::tea;
use crate::types::MessageType;

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, QueuedMessage};
use super::MockChatApp;

fn new_content_test_page() -> (ChatPage, String) {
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

#[test]
fn canonical_assistant_content_appears_without_reload() {
    let (mut p, sess_id) = new_content_test_page();
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "answer".to_string(),
            content: "CANONICAL-FINAL-ANSWER".to_string(),
            ..Default::default()
        },
    );
    for ev in [
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        },
        Event::MessageAdded {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message: Box::new(Some(msg)),
            assistant_message_empty: false,
            has_tool_calls: false,
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id,
            reason: "normal".to_string(),
            finish_reason: None,
        },
    ] {
        let _ = p.handle_runtime_event(&tea::msg(ev));
    }
    assert!(ansi::strip(&p.messages.view()).contains("CANONICAL-FINAL-ANSWER"));
    assert!(p.has_received_assistant_content);
    cleanup(&mut p);
}

#[test]
fn canonical_assistant_repairs_missing_content_without_duplicates() {
    for partial in ["FINAL-", "ANSWER", "FINAL-ANSWER"] {
        let (mut p, sess_id) = new_content_test_page();
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        }));
        let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "answer".to_string(),
            content: partial.to_string(),
        }));
        let msg = SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                message_id: "answer".to_string(),
                content: "FINAL-ANSWER".to_string(),
                ..Default::default()
            },
        );
        for _ in 0..2 {
            let _ = p.handle_runtime_event(&tea::msg(Event::MessageAdded {
                ctx: AgentContext::new("root"),
                session_id: sess_id.clone(),
                message: Box::new(Some(msg.clone())),
                assistant_message_empty: false,
                has_tool_calls: false,
            }));
        }
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id,
            reason: "normal".to_string(),
            finish_reason: None,
        }));
        let frame = ansi::strip(&p.messages.view());
        assert_eq!(frame.matches("FINAL-ANSWER").count(), 1);
        assert_eq!(p.messages.message_type_count(MessageType::Assistant), 1);
        cleanup(&mut p);
    }
}

#[test]
fn different_message_ids_keep_retry_answer_visible() {
    let (mut p, sess_id) = new_content_test_page();
    for ev in [
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "attempt-one".to_string(),
            content: "[diagnostic](".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "attempt-two".to_string(),
            content: "FINAL-ANSWER)".to_string(),
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id,
            reason: "normal".to_string(),
            finish_reason: None,
        },
    ] {
        let _ = p.handle_runtime_event(&tea::msg(ev));
    }
    assert!(ansi::strip(&p.messages.view()).contains("FINAL-ANSWER"));
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
    cleanup(&mut p);
}

#[test]
fn canonical_assistant_does_not_merge_with_previous_turn() {
    let (mut p, sess_id) = new_content_test_page();
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            content: "second".to_string(),
            ..Default::default()
        },
    );
    for ev in [
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: String::new(),
            content: "first".to_string(),
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id.clone(),
            reason: "normal".to_string(),
            finish_reason: None,
        },
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        },
        Event::MessageAdded {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message: Box::new(Some(msg)),
            assistant_message_empty: false,
            has_tool_calls: false,
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id,
            reason: "normal".to_string(),
            finish_reason: None,
        },
    ] {
        let _ = p.handle_runtime_event(&tea::msg(ev));
    }
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
    assert!(ansi::strip(&p.messages.view()).contains("second"));
    cleanup(&mut p);
}

#[test]
fn pending_spinner_does_not_merge_distinct_message_ids() {
    let (mut p, sess_id) = new_content_test_page();
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
        message_id: "first".to_string(),
        content: "[diagnostic](".to_string(),
    }));
    let _ = p.set_pending_response(true);
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: sess_id,
        message_id: "second".to_string(),
        content: "FINAL-ANSWER)".to_string(),
    }));
    assert!(ansi::strip(&p.messages.view()).contains("FINAL-ANSWER"));
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
    cleanup(&mut p);
}

#[test]
fn canonical_content_cannot_reveal_suppressed_tool_xml() {
    let (mut p, sess_id) = new_content_test_page();
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "answer".to_string(),
            content: r#"safe prefix<tool_call>{"arguments":"PRIVATE-TOOL-ARGUMENT"#.to_string(),
            ..Default::default()
        },
    );
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
        message_id: "answer".to_string(),
        content: "safe prefix".to_string(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(Event::MessageAdded {
        ctx: AgentContext::new("root"),
        session_id: sess_id,
        message: Box::new(Some(msg.clone())),
        assistant_message_empty: false,
        has_tool_calls: false,
    }));
    let view = ansi::strip(&p.messages.view());
    assert!(view.contains("safe prefix"));
    assert!(!view.contains("PRIVATE-TOOL-ARGUMENT"));

    let sess = p.app.as_ref().unwrap().session().unwrap();
    sess.write().unwrap().add_message(msg);
    {
        let guard = sess.read().unwrap();
        let _ = p.messages.load_from_session(&guard, None);
    }
    assert!(!ansi::strip(&p.messages.view()).contains("PRIVATE-TOOL-ARGUMENT"));
    cleanup(&mut p);
}

#[test]
fn recovered_session_clears_nested_busy_without_starting_queued_run() {
    let (mut p, sess_id) = new_content_test_page();
    for id in [sess_id.as_str(), "child", "nested"] {
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: id.to_string(),
        }));
    }
    p.message_queue = vec![QueuedMessage {
        content: "must not run".to_string(),
        ..Default::default()
    }];
    let _ = p.handle_runtime_event(&tea::msg(Event::SessionRecovered {
        ctx: AgentContext::new("root"),
        session_id: sess_id,
    }));
    assert_eq!(p.stream_depth, 0);
    assert!(p.agent_stack.is_empty());
    assert!(!p.working);
    assert_eq!(p.message_queue.len(), 1);
    cleanup(&mut p);
}

#[test]
fn reasoning_reset_runtime_event_reaches_message_list() {
    let (mut p, sess_id) = new_content_test_page();
    for ev in [
        Event::AgentChoiceReasoning {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "answer".to_string(),
            content: "DECLINED".to_string(),
        },
        Event::AgentChoiceReasoningReset {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "answer".to_string(),
        },
        Event::AgentChoiceReasoning {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: "answer".to_string(),
            content: "FALLBACK".to_string(),
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id,
            reason: "normal".to_string(),
            finish_reason: None,
        },
    ] {
        let (handled, _) = p.handle_runtime_event(&tea::msg(ev));
        assert!(handled);
    }
    assert_eq!(
        p.messages
            .message_type_count(MessageType::AssistantReasoningBlock),
        1
    );
    assert!(!ansi::strip(&p.messages.view()).contains("DECLINED"));
    cleanup(&mut p);
}
