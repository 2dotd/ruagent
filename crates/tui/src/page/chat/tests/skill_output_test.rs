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
use crate::messages::StreamCancelledMsg;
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

/// Joins runs of same-identity content chunks inside one delivery batch, as
/// the App's throttled subscription does before events reach the page.
fn merge_batch(batch: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::new();
    for ev in batch {
        if let Some(prev) = out.last_mut() {
            match (prev, &ev) {
                (
                    Event::AgentChoice {
                        ctx: a,
                        session_id: sa,
                        message_id: ma,
                        content: ca,
                        ..
                    },
                    Event::AgentChoice {
                        ctx: b,
                        session_id: sb,
                        message_id: mb,
                        content: cb,
                        ..
                    },
                )
                | (
                    Event::AgentChoiceReasoning {
                        ctx: a,
                        session_id: sa,
                        message_id: ma,
                        content: ca,
                        ..
                    },
                    Event::AgentChoiceReasoning {
                        ctx: b,
                        session_id: sb,
                        message_id: mb,
                        content: cb,
                        ..
                    },
                ) if a.agent_name == b.agent_name && sa == sb && ma == mb => {
                    ca.push_str(cb);
                    continue;
                }
                _ => {}
            }
        }
        out.push(ev);
    }
    out
}

/// DEVIATION: Go drives the batches through `app.SubscribeWith`'s throttled
/// bus (ruagent-app, which ruagent-tui cannot depend on); Rust applies the
/// same per-batch chunk merge and delivers each batch in order.
fn render_app_event_batches(batches: impl FnOnce(&str) -> Vec<Vec<Event>>) -> ChatPage {
    let (mut p, sess_id) = new_skill_page(false);
    for batch in batches(&sess_id) {
        for ev in merge_batch(batch) {
            let _ = p.handle_runtime_event(&tea::msg(ev));
        }
    }
    p
}

#[test]
fn app_batched_skill_content_keeps_session_identity() {
    for reasoning in [false, true] {
        let content_event = |text: &str| {
            if reasoning {
                Event::agent_choice_reasoning("root", "child", text, "")
            } else {
                Event::agent_choice("root", "child", text, "")
            }
        };
        let message_type = if reasoning {
            MessageType::AssistantReasoningBlock
        } else {
            MessageType::Assistant
        };
        let p = render_app_event_batches(|sess_id| {
            vec![
                vec![
                    Event::stream_started(sess_id, "root"),
                    Event::stream_started("child", "root"),
                    content_event("first"),
                ],
                vec![
                    content_event(" second"),
                    content_event(" third"),
                    Event::stream_stopped("child", "root", "normal", None),
                    Event::stream_stopped(sess_id, "root", "normal", None),
                ],
            ]
        });
        assert_eq!(
            p.messages.message_type_count(message_type),
            1,
            "reasoning={reasoning}"
        );
    }
}

#[test]
fn app_batched_parallel_skill_content_stays_separate() {
    let p = render_app_event_batches(|root| {
        vec![vec![
            Event::stream_started(root, "root"),
            Event::stream_started("first", "root"),
            Event::stream_started("second", "root"),
            Event::agent_choice("root", "first", "first ", ""),
            Event::agent_choice("root", "first", "reply", ""),
            Event::agent_choice("root", "second", "second reply", ""),
            Event::agent_choice("root", "first", "first again", ""),
            Event::stream_stopped("first", "root", "normal", None),
            Event::stream_stopped("second", "root", "normal", None),
            Event::stream_stopped(root, "root", "normal", None),
        ]]
    });
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 3);
}

#[test]
fn delayed_cancellation_cleanup_does_not_split_next_reply() {
    let (mut p, sess_id) = new_skill_page(false);
    let _ = p.messages.set_size(100, 40);
    let _ = p.handle_runtime_event(&tea::msg(Event::stream_started(&sess_id, "root")));
    let _ = p.handle_runtime_event(&tea::msg(Event::agent_choice(
        "root",
        &sess_id,
        "old reply",
        "",
    )));
    for i in 0..4 {
        let _ = p.handle_runtime_event(&tea::msg(Event::tool_call(
            ToolCall {
                id: i.to_string(),
                function: FunctionCall {
                    name: "shell".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
            Tool::default(),
            "root",
        )));
    }
    p.msg_cancel = Some(Context::background().child());
    let _ = p.cancel_stream(false);
    let _ = p.handle_runtime_event(&tea::msg(Event::stream_stopped(
        &sess_id, "root", "canceled", None,
    )));
    let _ = p.messages.add_user_message("next question");
    let _ = p.handle_runtime_event(&tea::msg(Event::stream_started(&sess_id, "root")));
    let _ = p.update(tea::msg(StreamCancelledMsg::default()));
    for chunk in ["next", " answer", "."] {
        let _ = p.handle_runtime_event(&tea::msg(Event::agent_choice("root", &sess_id, chunk, "")));
    }
    let _ = p.handle_runtime_event(&tea::msg(Event::stream_stopped(
        &sess_id, "root", "normal", None,
    )));

    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 2);
    assert!(ansi::strip(&p.messages.view()).contains("next answer."));
}
