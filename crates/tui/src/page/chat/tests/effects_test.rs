use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::messages::{InterruptMode, SendMsg};
use crate::tea::{self, KeyMod, KeyPressMsg, KEY_ESCAPE};

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, Page as _};
use super::MockChatApp;

#[tokio::test]
async fn hidden_effects_preserve_queue_progression_and_cancellation() {
    let (tx, rx) = tokio::sync::oneshot::channel::<Context>();
    let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
    let mock = MockChatApp {
        on_run: Some(Box::new(move |ctx, _| {
            if let Some(s) = tx.lock().unwrap().take() {
                let _ = s.send(ctx.clone());
            }
        })),
        ..Default::default()
    };

    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        super::new_session_state(&sess),
        vec![],
    );
    p.set_interrupt_mode(InterruptMode::None);

    let _ = p.update_effects(tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.update_effects(tea::msg(SendMsg {
        content: "next turn".to_string(),
        queue: true,
        ..Default::default()
    }));
    assert_eq!(p.queue_length(), 1);

    let effects = p.update_effects(tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("root"),
        stream_id: String::new(),
        session_id: sess_id.clone(),
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert!(effects.cmd(false).is_none());
    assert_eq!(p.queue_length(), 0);
    let run_ctx = rx.await.unwrap();
    assert!(p.is_working());

    let _ = p.update_effects(tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id,
    }));
    let _ = p.update_effects(tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("child"),
        session_id: "child-session".to_string(),
    }));
    let nested = p.update_effects(tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("child"),
        stream_id: String::new(),
        session_id: "child-session".to_string(),
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert!(nested.cmd(false).is_none());
    assert!(p.msg_cancel.is_some());
    assert!(!run_ctx.is_cancelled());

    let _ = p.update_effects(tea::msg(KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE)));
    assert!(run_ctx.is_cancelled());
    assert!(!p.is_working());

    cleanup(&mut p);
}
