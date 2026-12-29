use std::sync::Arc;

use ruagent_core::chat::{
    ArtifactRootKind, Document, DocumentSource, Message as ChatMessage, MessagePart,
    MessagePartType, MessageRole,
};
use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::{AgentContext, Event};
use ruagent_runtime::session::Message as SessionMessage;

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::tea;
use crate::types::MessageType;

use super::super::app::ChatApp;
use super::super::chat::ChatPage;
use super::{new_session_state, MockChatApp};

fn new_skill_page(can_resolve: bool) -> (ChatPage, String) {
    let mock = MockChatApp {
        can_resolve_generated_files: can_resolve,
        ..Default::default()
    };
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    let _ = p.messages.set_size(160, 40);
    (p, sess_id)
}

#[test]
fn fork_skill_reply_does_not_merge_with_parent() {
    let (mut p, sess_id) = new_skill_page(false);
    let url = "https://github.com/example/project/pull/2287";
    let reply = "Opened PR #2287 — fix: flush a ping before waiting for stream events.";
    let call = ToolCall {
        id: "skill".to_string(),
        function: FunctionCall {
            name: "run_skill".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };

    for ev in [
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        },
        Event::tool_call(
            call,
            Tool {
                name: "run_skill".to_string(),
                ..Default::default()
            },
            "root",
        ),
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: "skill-session".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: "skill-session".to_string(),
            message_id: String::new(),
            content: "https://github.com/example/project/pull/".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: "skill-session".to_string(),
            message_id: String::new(),
            content: "2287".to_string(),
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: "skill-session".to_string(),
            reason: "normal".to_string(),
            finish_reason: None,
        },
        Event::tool_call_response(
            "skill",
            Tool {
                name: "run_skill".to_string(),
                ..Default::default()
            },
            Some(ToolCallResult {
                output: url.to_string(),
                ..Default::default()
            }),
            url,
            "root",
        ),
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: String::new(),
            content: "Opened PR #2287".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: String::new(),
            content: reply.strip_prefix("Opened PR #2287").unwrap().to_string(),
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
    let view = ansi::strip(&p.messages.view());
    assert!(view.contains(url));
    assert!(view.contains(reply));
    assert!(!view.contains(&format!("{url}Opened")));
    assert!(!p.working);
}

#[test]
fn same_agent_content_session_boundaries() {
    for reasoning in [false, true] {
        let (mut p, sess_id) = new_skill_page(false);
        let msg_type = if reasoning {
            MessageType::AssistantReasoningBlock
        } else {
            MessageType::Assistant
        };
        let make_ev = |sid: &str, content: &str| {
            if reasoning {
                Event::AgentChoiceReasoning {
                    ctx: AgentContext::new("root"),
                    session_id: sid.to_string(),
                    message_id: String::new(),
                    content: content.to_string(),
                }
            } else {
                Event::AgentChoice {
                    ctx: AgentContext::new("root"),
                    session_id: sid.to_string(),
                    message_id: String::new(),
                    content: content.to_string(),
                }
            }
        };

        for ev in [
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: sess_id.clone(),
            },
            make_ev(&sess_id, "parent"),
            make_ev("", " legacy chunk"),
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "first-skill".to_string(),
            },
            Event::StreamStarted {
                ctx: AgentContext::new("root"),
                session_id: "second-skill".to_string(),
            },
            make_ev("first-skill", "first"),
            make_ev("first-skill", " chunk"),
            make_ev("second-skill", "second"),
            make_ev("first-skill", "first again"),
        ] {
            let _ = p.handle_runtime_event(&tea::msg(ev));
        }
        assert_eq!(p.messages.message_type_count(msg_type), 4);
    }
}

#[test]
fn same_session_new_stream_starts_new_message() {
    let (mut p, sess_id) = new_skill_page(false);
    for _ in 0..2 {
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        }));
        let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
            message_id: String::new(),
            content: "reply".to_string(),
        }));
        let _ = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: sess_id.clone(),
            reason: "normal".to_string(),
            finish_reason: None,
        }));
    }
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
}

#[test]
fn same_agent_media_sessions_stay_separate() {
    let (mut p, _) = new_skill_page(true);
    let make_media_added = |sid: &str, name: &str| Event::MessageAdded {
        ctx: AgentContext::new("root"),
        session_id: sid.to_string(),
        message: Box::new(Some(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                multi_content: vec![MessagePart {
                    kind: Some(MessagePartType::Document),
                    text: String::new(),
                    image_url: None,
                    file: None,
                    document: Some(Document {
                        name: name.to_string(),
                        mime_type: "image/png".to_string(),
                        source: DocumentSource {
                            artifact_root: Some(ArtifactRootKind::Workspace),
                            artifact_path: name.to_string(),
                            artifact_owner_session_id: sid.to_string(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                }],
                ..Default::default()
            },
        ))),
        assistant_message_empty: false,
        has_tool_calls: false,
    };

    let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: "child".to_string(),
        message_id: String::new(),
        content: "child text".to_string(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(make_media_added("child", "child.png")));
    let _ = p.handle_runtime_event(&tea::msg(make_media_added("parent", "parent.png")));
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("root"),
        session_id: "parent".to_string(),
        message_id: String::new(),
        content: "parent text".to_string(),
    }));
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
}

#[test]
fn sibling_stream_lifecycle_does_not_split_content() {
    let (mut p, sess_id) = new_skill_page(false);
    for ev in [
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id,
        },
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: "first-skill".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: "first-skill".to_string(),
            message_id: String::new(),
            content: "https://github.com/".to_string(),
        },
        Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: "second-skill".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: "first-skill".to_string(),
            message_id: String::new(),
            content: "example/project/pull/".to_string(),
        },
        Event::StreamStopped {
            ctx: AgentContext::new("root"),
            stream_id: String::new(),
            session_id: "second-skill".to_string(),
            reason: "normal".to_string(),
            finish_reason: None,
        },
        Event::AgentChoice {
            ctx: AgentContext::new("root"),
            session_id: "first-skill".to_string(),
            message_id: String::new(),
            content: "2287".to_string(),
        },
    ] {
        let _ = p.handle_runtime_event(&tea::msg(ev));
    }
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 1);
    assert!(
        ansi::strip(&p.messages.view()).contains("https://github.com/example/project/pull/2287")
    );
}
