use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::messages::InterruptMode;
use crate::tea::{self, KeyMod, KeyPressMsg, KEY_ESCAPE};

use super::super::app::ChatApp;
use super::super::chat::{with_interrupt_mode, ChatPage, QueuedMessage};
use super::MockChatApp;

fn compaction_event(session_id: &str, outcome: &str) -> Event {
    Event::SessionCompaction {
        ctx: AgentContext::new("worker"),
        session_id: session_id.to_string(),
        status: "completed".to_string(),
        outcome: outcome.to_string(),
    }
}

fn new_compaction_page(interrupt_mode: InterruptMode) -> (ChatPage, String) {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        super::new_session_state(&sess),
        vec![with_interrupt_mode(interrupt_mode)],
    );
    (p, sess_id)
}

#[test]
fn sub_session_compaction_keeps_root_work_state() {
    let (mut p, _) = new_compaction_page(InterruptMode::Always);
    p.msg_cancel = Some(Context::background().child());
    p.working = true;
    p.message_queue = vec![QueuedMessage {
        content: "queued while working".to_string(),
        ..Default::default()
    }];

    let (handled, _) =
        p.handle_runtime_event(&tea::msg(compaction_event("sub-session-1", "applied")));
    assert!(handled);
    assert!(p.working);
    assert!(p.msg_cancel.is_some());
    assert_eq!(p.message_queue.len(), 1);
}

#[test]
fn standalone_root_compaction_resets_work_state() {
    let (mut p, sess_id) = new_compaction_page(InterruptMode::Always);
    p.msg_cancel = Some(Context::background().child());
    p.working = true;
    assert_eq!(p.stream_depth, 0);

    let (handled, _) = p.handle_runtime_event(&tea::msg(compaction_event(&sess_id, "applied")));
    assert!(handled);
    assert!(!p.working);
    assert!(p.msg_cancel.is_none());
}

#[test]
fn auto_root_compaction_mid_stream_keeps_work_state() {
    for outcome in ["applied", "skipped", "failed"] {
        let (mut p, sess_id) = new_compaction_page(InterruptMode::Always);
        p.msg_cancel = Some(Context::background().child());
        p.message_queue = vec![QueuedMessage {
            content: "queued while working".to_string(),
            ..Default::default()
        }];

        let (handled, _) = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
            ctx: AgentContext::new("root"),
            session_id: sess_id.clone(),
        }));
        assert!(handled);
        assert_eq!(p.stream_depth, 1);
        assert!(p.working);

        let (handled, _) = p.handle_runtime_event(&tea::msg(compaction_event(&sess_id, outcome)));
        assert!(handled);
        assert!(p.working);
        assert!(p.msg_cancel.is_some());
        assert_eq!(p.stream_depth, 1);
        assert_eq!(p.message_queue.len(), 1);
    }
}

#[test]
fn stream_stopped_after_mid_stream_compaction_cleans_up() {
    let (mut p, sess_id) = new_compaction_page(InterruptMode::Always);
    p.msg_cancel = Some(Context::background().child());

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(compaction_event(&sess_id, "applied")));
    assert!(p.working);

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("root"),
        stream_id: String::new(),
        session_id: sess_id,
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert!(handled);
    assert!(!cmd.is_none());
    assert_eq!(p.stream_depth, 0);
    assert!(!p.working);
    assert!(p.msg_cancel.is_none());
}

#[test]
fn stream_stopped_after_mid_stream_compaction_processes_queue() {
    let (mut p, sess_id) = new_compaction_page(InterruptMode::Always);
    p.msg_cancel = Some(Context::background().child());
    p.message_queue = vec![QueuedMessage {
        content: "queued while working".to_string(),
        ..Default::default()
    }];

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(compaction_event(&sess_id, "applied")));
    assert_eq!(p.message_queue.len(), 1);

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("root"),
        stream_id: String::new(),
        session_id: sess_id,
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert!(handled);
    assert!(!cmd.is_none());
    assert!(p.message_queue.is_empty());
    assert!(p.working);
    assert!(p.msg_cancel.is_some());
    assert_eq!(p.stream_depth, 0);
}

#[test]
fn esc_cancels_stream_after_mid_stream_compaction() {
    let (mut p, sess_id) = new_compaction_page(InterruptMode::None);
    let ctx = Context::background().child();
    p.msg_cancel = Some(ctx.clone());

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(compaction_event(&sess_id, "applied")));

    let cmd = p.handle_key_press(&KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE));
    assert!(!cmd.is_none());
    assert!(ctx.is_cancelled());
    assert!(p.msg_cancel.is_none());
}

#[test]
fn is_sub_session_event_classifications() {
    let (p, sess_id) = new_compaction_page(InterruptMode::Always);
    assert!(!p.is_sub_session_event(""));
    assert!(!p.is_sub_session_event(&sess_id));
    assert!(p.is_sub_session_event("some-other-session"));
}
