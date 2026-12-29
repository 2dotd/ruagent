use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::commands::{Category, Item, Parser};
use crate::core::cmd_handler;
use crate::core::layout::Model as _;
use std::sync::Mutex;

use ruagent_runtime::runtime::message_queue::is_recall;
use ruagent_runtime::runtime::QueuedMessage;

use crate::components::notification;
use crate::messages::{RestorePendingMessagesMsg, SendMode, SendMsg, StartupPromptsMsg};
use crate::tea;
use crate::tea::{Key, KeyMod, KeyPressMsg, KEY_UP};

use super::super::app::ChatApp;
use super::super::chat::{
    cleanup, defer_startup_prompts, with_send_mode, ChatPage, FollowUpSentMsg, Page as _,
    SteerFailedMsg, SteerSentMsg, MAX_QUEUED_MESSAGES,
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

// --- Remaining `queue_test.go` cases. ---

fn page_with_app(
    mock: MockChatApp,
    opts: Vec<super::super::chat::PageOption>,
) -> (ChatPage, Arc<MockChatApp>) {
    let mock = Arc::new(mock);
    let app: Arc<dyn ChatApp> = Arc::clone(&mock) as Arc<dyn ChatApp>;
    let sess = app.session().unwrap();
    let p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        opts,
    );
    (p, mock)
}

fn send(content: &str) -> SendMsg {
    SendMsg {
        content: content.to_string(),
        ..Default::default()
    }
}

async fn run_one(cmd: tea::Cmd) -> tea::Msg {
    cmd.0.expect("command").await.expect("message")
}

async fn run_all(cmd: tea::Cmd) -> Vec<tea::Msg> {
    let Some(msg) = cmd.run().await else {
        return Vec::new();
    };
    match msg.downcast::<tea::BatchMsg>() {
        Ok(batch) => {
            let mut out = Vec::new();
            for inner in batch.0 {
                out.extend(Box::pin(run_all(inner)).await);
            }
            out
        }
        Err(msg) => vec![msg],
    }
}

/// Go `synctest.Wait`: `process_message` spawns the run on the runtime.
async fn wait_until(cond: impl Fn() -> bool) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

fn alt_up() -> KeyPressMsg {
    KeyPressMsg(Key::new(KEY_UP, KeyMod::ALT))
}

#[test]
fn queue_flow_pop_from_queue() {
    let mut p = new_test_chat_page();
    for c in ["first", "second", "third"] {
        let _ = p.handle_send_msg(SendMsg {
            content: c.to_string(),
            queue: true,
            ..Default::default()
        });
    }
    assert_eq!(p.message_queue.len(), 3);

    let popped = p.message_queue.remove(0);
    p.sync_queue_to_sidebar();
    assert_eq!("first", popped.content);
    assert_eq!(p.message_queue.len(), 2);
    assert_eq!("second", p.message_queue[0].content);
    assert_eq!("third", p.message_queue[1].content);

    let popped = p.message_queue.remove(0);
    assert_eq!("second", popped.content);
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("third", p.message_queue[0].content);

    let popped = p.message_queue.remove(0);
    assert_eq!("third", popped.content);
    assert!(p.message_queue.is_empty());
}

#[tokio::test]
async fn read_only_allows_slash_commands() {
    let (mut p, _) = page_with_app(
        MockChatApp {
            read_only: true,
            ..Default::default()
        },
        vec![],
    );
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

    let msg = run_one(p.handle_send_msg(send("/now please"))).await;
    assert_eq!(
        msg.downcast_ref::<ImmediateCommandMsg>().unwrap(),
        &ImmediateCommandMsg {
            arg: "please".to_string()
        }
    );
}

/// Go `skillCommandParser`: an immediate slash command whose Execute
/// re-emits the slash text as a BypassQueue SendMsg.
fn skill_command_parser(name: &'static str) -> Parser {
    Parser::new(vec![Category {
        name: "Skills".to_string(),
        commands: vec![Item {
            slash_command: format!("/{name}"),
            immediate: true,
            execute: Some(Arc::new(move |arg| {
                let mut input = format!("/{name}");
                let arg = arg.trim();
                if !arg.is_empty() {
                    input.push(' ');
                    input.push_str(arg);
                }
                cmd_handler(SendMsg {
                    content: input,
                    bypass_queue: true,
                    ..Default::default()
                })
            })),
            ..Default::default()
        }],
    }])
}

/// Go `dispatchTypedSkill`: hop 1 parses and re-emits; hop 2 must reach
/// processMessage instead of re-emitting another SendMsg.
async fn dispatch_typed_skill(p: &mut ChatPage, content: &str) {
    let msg = run_one(p.handle_send_msg(send(content))).await;
    let redispatch = *msg
        .downcast::<SendMsg>()
        .expect("typed skill should resolve to a re-dispatched SendMsg");
    assert!(redispatch.bypass_queue, "re-dispatch must bypass the queue");
    let cmd = p.handle_send_msg(redispatch);
    for m in run_all(cmd).await {
        assert!(
            m.downcast_ref::<SendMsg>().is_none(),
            "skill SendMsg was re-emitted: dispatch is looping"
        );
    }
}

#[tokio::test]
async fn handle_send_msg_fork_skill_runs_via_fork() {
    let mock = MockChatApp::default();
    mock.fork_skills.lock().unwrap().insert(
        "/services please".to_string(),
        ("services".to_string(), "please".to_string()),
    );
    let (mut p, mock) = page_with_app(mock, vec![]);
    p.command_parser = Some(skill_command_parser("services"));

    dispatch_typed_skill(&mut p, "/services please").await;
    wait_until(|| !mock.fork_runs.lock().unwrap().is_empty()).await;

    let forks = mock.fork_runs.lock().unwrap().clone();
    assert_eq!(forks, vec![("services".to_string(), "please".to_string())]);
    assert!(
        mock.runs.lock().unwrap().is_empty(),
        "fork skills must not use the inline run path"
    );
}

#[tokio::test]
async fn handle_send_msg_inline_skill_runs_via_resolve_input() {
    let (mut p, mock) = page_with_app(MockChatApp::default(), vec![]);
    p.command_parser = Some(skill_command_parser("services"));

    dispatch_typed_skill(&mut p, "/services please").await;
    wait_until(|| !mock.runs.lock().unwrap().is_empty()).await;

    assert!(
        mock.fork_runs.lock().unwrap().is_empty(),
        "inline skills must not use fork dispatch"
    );
    let runs = mock.runs.lock().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].1, "/services please");
}

#[test]
fn read_only_rejects_bypass_queue_commands() {
    let (mut p, mock) = page_with_app(
        MockChatApp {
            read_only: true,
            ..Default::default()
        },
        vec![],
    );
    let cmd = p.handle_send_msg(SendMsg {
        content: "/myskill".to_string(),
        bypass_queue: true,
        ..Default::default()
    });
    assert!(!cmd.is_none());
    assert!(p.message_queue.is_empty());
    assert!(
        !p.working,
        "read-only must not start processing a BypassQueue message"
    );
    assert!(
        p.msg_cancel.is_none(),
        "read-only must not start a stream for a BypassQueue message"
    );
    assert!(mock.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn follow_up_flow_busy_agent_uses_runtime_follow_up_queue() {
    let (mut p, mock) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;

    let cmd = p.handle_send_msg(SendMsg {
        content: "do this next".to_string(),
        follow_up: true,
        ..Default::default()
    });
    let msg = run_one(cmd).await;
    assert!(msg.downcast_ref::<FollowUpSentMsg>().is_some());
    assert!(p.message_queue.is_empty());
    assert!(mock.steered.lock().unwrap().is_empty());
    let followed = mock.followed_up.lock().unwrap();
    assert_eq!(followed.len(), 1);
    assert_eq!("do this next", followed[0].content);
}

#[tokio::test]
async fn steer_flow_busy_agent_steers_message() {
    let (mut p, mock) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;

    let cmd = p.handle_send_msg(send("extra context"));
    assert!(!cmd.is_none());
    assert!(
        p.message_queue.is_empty(),
        "steered messages must not enter the local queue"
    );
    let msg = run_one(cmd).await;
    assert!(msg.downcast_ref::<SteerSentMsg>().is_some());
    let steered = mock.steered.lock().unwrap();
    assert_eq!(steered.len(), 1);
    assert_eq!("extra context", steered[0].content);
}

/// Go asserts `QueuedMessage.Recall` / the persisted message's `Recall`;
/// the Rust app seam carries recall on the context (`with_recall`).
#[tokio::test]
async fn recall_flow_keeps_provenance() {
    let recalls: Arc<Mutex<Vec<(&'static str, bool)>>> = Arc::default();
    let (r1, r2, r3) = (
        Arc::clone(&recalls),
        Arc::clone(&recalls),
        Arc::clone(&recalls),
    );
    let mock = MockChatApp {
        steer_fn: Some(Box::new(move |ctx, content| {
            r1.lock().unwrap().push(("steer", is_recall(ctx)));
            Ok(QueuedMessage {
                id: "s1".into(),
                content: content.into(),
                ..Default::default()
            })
        })),
        follow_up_fn: Some(Box::new(move |ctx, content| {
            r2.lock().unwrap().push(("follow_up", is_recall(ctx)));
            Ok(QueuedMessage {
                id: "f1".into(),
                content: content.into(),
                ..Default::default()
            })
        })),
        on_run: Some(Box::new(move |ctx, _| {
            r3.lock().unwrap().push(("run", is_recall(ctx)));
        })),
        ..Default::default()
    };
    let (mut p, _) = page_with_app(mock, vec![]);
    p.working = true;
    let recall = SendMsg {
        content: "job finished".to_string(),
        recall: true,
        ..Default::default()
    };

    let msg = run_one(p.handle_send_msg(recall.clone())).await;
    assert!(msg.downcast_ref::<SteerSentMsg>().is_some());

    let mut follow_up = recall.clone();
    follow_up.follow_up = true;
    let msg = run_one(p.handle_send_msg(follow_up)).await;
    assert!(msg.downcast_ref::<FollowUpSentMsg>().is_some());

    let _ = p.enqueue_message(recall);
    p.working = false;
    let cmd = p.process_next_queued_message();
    assert!(!cmd.is_none());
    let _ = run_all(cmd).await;
    wait_until(|| recalls.lock().unwrap().len() == 3).await;

    assert_eq!(
        *recalls.lock().unwrap(),
        vec![("steer", true), ("follow_up", true), ("run", true)]
    );
}

#[tokio::test]
async fn option_up_recalls_startup_prompts() {
    let mut p = new_test_chat_page();
    p.working = true;
    assert!(defer_startup_prompts(
        &mut p,
        StartupPromptsMsg {
            prompts: vec!["first".into(), "second".into()],
            session_id: String::new(),
            first_attachment: None,
            err: None,
        }
    ));
    let msgs = run_all(p.handle_key_press(&alt_up())).await;
    assert!(msgs
        .iter()
        .any(|m| m.downcast_ref::<RestorePendingMessagesMsg>()
            == Some(&RestorePendingMessagesMsg {
                content: "first\nsecond".into(),
                ..Default::default()
            })));
    assert_eq!(0, p.queue_length());
    p.working = false;
    assert!(p.process_next_queued_message().is_none());
}

#[tokio::test]
async fn option_up_restores_all_pending_message_types() {
    let (mut p, mock) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;

    let steer = run_one(p.handle_send_msg(send("first steer"))).await;
    let _ = p.update(steer);
    let follow = run_one(p.handle_send_msg(SendMsg {
        content: "then follow up".to_string(),
        follow_up: true,
        ..Default::default()
    }))
    .await;
    let _ = p.update(follow);
    assert!(defer_startup_prompts(
        &mut p,
        StartupPromptsMsg {
            prompts: vec!["startup one".into(), "startup two".into()],
            session_id: String::new(),
            first_attachment: None,
            err: None,
        }
    ));
    let _ = p.enqueue_message(SendMsg {
        content: "locally queued".to_string(),
        queue: true,
        ..Default::default()
    });

    let cmd = p.handle_key_press(&alt_up());

    let cancelled = mock.cancelled_pending.lock().unwrap().clone();
    assert_eq!(
        cancelled,
        vec![
            ("steer-1".to_string(), false),
            ("followup-1".to_string(), true)
        ],
        "both runtime-queued messages are withdrawn"
    );
    assert!(p.pending_messages.is_empty());
    assert!(p.message_queue.is_empty());
    let msgs = run_all(cmd).await;
    assert!(msgs
        .iter()
        .any(|m| m.downcast_ref::<RestorePendingMessagesMsg>()
            == Some(&RestorePendingMessagesMsg {
                content: "first steer\nthen follow up\nstartup one\nstartup two\nlocally queued"
                    .into(),
                ..Default::default()
            })));
    assert_eq!(0, p.queue_length());
}

#[tokio::test]
async fn consumed_steer_is_not_restored() {
    let (mut p, _) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;

    let steer = run_one(p.handle_send_msg(send("already consumed"))).await;
    let _ = p.update(steer);
    assert_eq!(p.pending_messages.len(), 1);
    p.consume_pending_message("already consumed");

    let msgs = run_all(p.handle_key_press(&alt_up())).await;
    assert!(p.pending_messages.is_empty());
    assert!(msgs.iter().any(|m| m
        .downcast_ref::<notification::ShowMsg>()
        .is_some_and(|n| n.text == "No pending messages" && n.kind == notification::Type::Info)));
}

#[test]
fn steer_flow_explicit_queue_skips_steering() {
    let (mut p, mock) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;
    let cmd = p.handle_send_msg(SendMsg {
        content: "for later".to_string(),
        queue: true,
        ..Default::default()
    });
    assert!(!cmd.is_none());
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("for later", p.message_queue[0].content);
    assert!(mock.steered.lock().unwrap().is_empty());
}

#[tokio::test]
async fn steer_flow_queue_send_mode_queues_plain_send() {
    let (mut p, mock) = page_with_app(
        MockChatApp::default(),
        vec![with_send_mode(SendMode::Queue)],
    );
    p.working = true;

    let cmd = p.handle_send_msg(send("for later"));
    assert!(!cmd.is_none());
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("for later", p.message_queue[0].content);
    assert!(mock.steered.lock().unwrap().is_empty());

    p.set_send_mode(SendMode::Steer);
    let msg = run_one(p.handle_send_msg(send("right away"))).await;
    assert!(msg.downcast_ref::<SteerSentMsg>().is_some());
    let steered = mock.steered.lock().unwrap();
    assert_eq!(steered.len(), 1);
    assert_eq!("right away", steered[0].content);
}

#[tokio::test]
async fn steer_flow_steer_rejected_falls_back_to_queue() {
    let (mut p, _) = page_with_app(
        MockChatApp {
            steer_fn: Some(Box::new(|_, _| Err("steer queue full".to_string()))),
            ..Default::default()
        },
        vec![],
    );
    p.working = true;

    let msg = run_one(p.handle_send_msg(send("extra context"))).await;
    let failed = msg
        .downcast_ref::<SteerFailedMsg>()
        .expect("a rejected steer must come back as SteerFailedMsg");
    assert_eq!("extra context", failed.original.content);

    let cmd = p.update(msg);
    assert!(!cmd.is_none());
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("extra context", p.message_queue[0].content);
}

#[test]
fn steer_flow_fork_skill_while_busy_queues() {
    let mock = MockChatApp::default();
    mock.fork_skills.lock().unwrap().insert(
        "/services please".to_string(),
        ("services".to_string(), "please".to_string()),
    );
    let (mut p, mock) = page_with_app(mock, vec![]);
    p.working = true;

    let cmd = p.handle_send_msg(send("/services please"));
    assert!(!cmd.is_none());
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("/services please", p.message_queue[0].content);
    assert!(
        mock.fork_runs.lock().unwrap().is_empty(),
        "fork skill must not run while another stream is active"
    );
}

#[test]
fn steer_flow_no_app_falls_back_to_queue() {
    let mut p = new_test_chat_page();
    let cmd = p.handle_send_msg(send("hello"));
    assert!(!cmd.is_none());
    assert_eq!(p.message_queue.len(), 1);
    assert_eq!("hello", p.message_queue[0].content);
}

#[test]
fn handle_send_msg_bypass_queue_executes_while_working() {
    let (mut p, _) = page_with_app(MockChatApp::default(), vec![]);
    p.working = true;
    p.send_mode = SendMode::Queue;
    let cmd = p.handle_send_msg(SendMsg {
        content: "resolved skill prompt".to_string(),
        bypass_queue: true,
        ..Default::default()
    });
    assert!(!cmd.is_none());
    assert_eq!(
        0,
        p.queue_length(),
        "BypassQueue message must not be queued while working"
    );
}
