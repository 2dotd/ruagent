use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::tea::{self, KeyMod, KeyPressMsg, KEY_HOME};

use super::super::app::ChatApp;
use super::super::chat::ChatPage;
use super::{new_session_state, MockChatApp};

#[test]
fn nested_stream_stop_does_not_finalize_scrolled_up_parent_tail() {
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
    let _ = p.messages.set_size(60, 8);

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("root"),
        session_id: sess_id.clone(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStarted {
        ctx: AgentContext::new("child"),
        session_id: "child-session".to_string(),
    }));
    assert_eq!(p.stream_depth, 2);

    let _ = p.messages.add_user_message(&"history line\n".repeat(40));
    let _ = p.messages.add_assistant_message("root", "");
    let _ = p
        .messages
        .append_to_last_message("root", "parent tail start\n");
    let _ = p.messages.view();
    let _ = p
        .messages
        .update(tea::msg(KeyPressMsg::new(KEY_HOME, KeyMod::NONE)));
    let _ = p
        .messages
        .append_to_last_message("root", "deferred parent marker\n");

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("child"),
        stream_id: String::new(),
        session_id: "child-session".to_string(),
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert_eq!(p.stream_depth, 1);
    assert!(p.working);

    let _ = p.handle_runtime_event(&tea::msg(Event::StreamStopped {
        ctx: AgentContext::new("root"),
        stream_id: String::new(),
        session_id: sess_id,
        reason: "normal".to_string(),
        finish_reason: None,
    }));
    assert_eq!(p.stream_depth, 0);
    assert!(!p.working);
}
