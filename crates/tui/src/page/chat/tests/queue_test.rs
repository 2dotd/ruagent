use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::commands::{Category, Item, Parser};
use crate::core::cmd_handler;
use crate::messages::{SendMsg, StartupPromptsMsg};
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{
    cleanup, defer_startup_prompts, ChatPage, Page as _, MAX_QUEUED_MESSAGES,
};
use super::{new_session_state, new_test_chat_page, MockChatApp};

#[derive(Debug, PartialEq, Eq)]
struct ImmediateCommandMsg {
    arg: String,
}

#[tokio::test]
async fn queue_flow_busy_agent_immediate_slash_command_bypasses_queue() {
    let mut p = new_test_chat_page();
    p.command_parser = Some(Parser::new(vec![Category {
        name: "Test".to_string(),
        commands: vec![Item {
            slash_command: "/now".to_string(),
            immediate: true,
            execute: Some(Arc::new(|arg| {
                cmd_handler(ImmediateCommandMsg {
                    arg: arg.to_string(),
                })
            })),
            ..Default::default()
        }],
    }]));

    let cmd = p.handle_send_msg(SendMsg {
        content: "/now please".to_string(),
        ..Default::default()
    });
    assert!(p.message_queue.is_empty());
    assert!(!cmd.is_none());
    let msg = cmd.0.unwrap().await.unwrap();
    assert_eq!(
        msg.downcast_ref::<ImmediateCommandMsg>().unwrap(),
        &ImmediateCommandMsg {
            arg: "please".to_string()
        }
    );
}

#[test]
fn editor_waits_for_startup_prompts_after_shell_command() {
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
    p.shell_commands.insert("running".to_string());
    let pending = StartupPromptsMsg {
        session_id: sess_id,
        prompts: vec!["/login".to_string(), "task".to_string()],
        first_attachment: None,
        err: None,
    };
    assert!(defer_startup_prompts(&mut p, pending.clone()));
    let _ = p.handle_send_msg(SendMsg {
        content: "editor".to_string(),
        ..Default::default()
    });
    assert!(!p.working);
    assert_eq!(p.queue_length(), 3);
    let _ = p.handle_runtime_event(&tea::msg(Event::ShellOutput {
        ctx: AgentContext::new(""),
        command_id: "running".to_string(),
        command: "echo test".to_string(),
        output: "test".to_string(),
        error: String::new(),
        done: true,
    }));
    assert!(p.startup_dispatching);
    assert_eq!(
        p.startup_prompts.as_ref().map(|s| &s.prompts),
        Some(&pending.prompts)
    );
    assert_eq!(p.message_queue.len(), 1);
    cleanup(&mut p);
}

#[test]
fn queue_flow_busy_agent_bang_command_bypasses_queue() {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    p.working = true;
    let cancel = Context::background().child();
    p.msg_cancel = Some(cancel.clone());

    let cmd = p.handle_send_msg(SendMsg {
        content: "!".to_string(),
        ..Default::default()
    });
    assert!(p.message_queue.is_empty());
    assert!(!cmd.is_none());
    assert!(!cancel.is_cancelled());
}

#[tokio::test]
async fn queue_flow_skill_command_dispatches_once_without_looping() {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    p.command_parser = Some(Parser::new(vec![Category {
        name: "Skills".to_string(),
        commands: vec![Item {
            slash_command: "/myskill".to_string(),
            immediate: true,
            execute: Some(Arc::new(move |_| {
                calls_c.fetch_add(1, Ordering::Relaxed);
                cmd_handler(SendMsg {
                    content: "/myskill".to_string(),
                    bypass_queue: true,
                    ..Default::default()
                })
            })),
            ..Default::default()
        }],
    }]));

    let cmd = p.handle_send_msg(SendMsg {
        content: "/myskill".to_string(),
        ..Default::default()
    });
    assert!(!cmd.is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let msg = cmd.0.unwrap().await.unwrap();
    let redispatch = msg.downcast_ref::<SendMsg>().expect("SendMsg").clone();
    assert!(redispatch.bypass_queue);

    let cmd2 = p.handle_send_msg(redispatch);
    assert!(!cmd2.is_none());
    assert!(p.message_queue.is_empty());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn queue_flow_busy_agent_queues_message() {
    let mut p = new_test_chat_page();
    let cmd = p.handle_send_msg(SendMsg {
        content: "first message".to_string(),
        queue: true,
        ..Default::default()
    });
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!(p.message_queue[0].content, "first message");
    assert!(!cmd.is_none());

    let _ = p.handle_send_msg(SendMsg {
        content: "second message".to_string(),
        queue: true,
        ..Default::default()
    });
    assert_eq!(p.message_queue.len(), 2);
}

#[test]
fn queue_flow_queue_full_rejects_message() {
    let mut p = new_test_chat_page();
    for i in 0..MAX_QUEUED_MESSAGES {
        let _ = p.handle_send_msg(SendMsg {
            content: "message".to_string(),
            queue: true,
            ..Default::default()
        });
        assert_eq!(p.message_queue.len(), i + 1);
    }
    let cmd = p.handle_send_msg(SendMsg {
        content: "overflow message".to_string(),
        queue: true,
        ..Default::default()
    });
    assert_eq!(p.message_queue.len(), MAX_QUEUED_MESSAGES);
    assert!(!cmd.is_none());
}

#[test]
fn queue_flow_clear_queue() {
    let mut p = new_test_chat_page();
    let _ = p.handle_send_msg(SendMsg {
        content: "first".to_string(),
        queue: true,
        ..Default::default()
    });
    let _ = p.handle_send_msg(SendMsg {
        content: "second".to_string(),
        queue: true,
        ..Default::default()
    });
    assert_eq!(p.queue_length(), 2);
    let _ = p.handle_send_msg(SendMsg {
        content: "third".to_string(),
        queue: true,
        ..Default::default()
    });
    assert_eq!(p.queue_length(), 3);
    p.reset_queue();
    assert_eq!(p.queue_length(), 0);
}

#[test]
fn read_only_rejects_messages() {
    let mock = MockChatApp {
        read_only: true,
        ..Default::default()
    };
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    let cmd = p.handle_send_msg(SendMsg {
        content: "hello".to_string(),
        ..Default::default()
    });
    assert!(p.message_queue.is_empty());
    assert!(!cmd.is_none());
}
