use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage};
use super::{new_session_state, MockChatApp};

#[test]
fn bang_command_progress_appears_in_messages() {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    let _ = p.set_size(100, 30);

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::ShellOutput {
        ctx: AgentContext::new(""),
        command_id: "bang-1".to_string(),
        command: "printf first; printf second".to_string(),
        output: String::new(),
        error: String::new(),
        done: false,
    }));
    assert!(handled);
    assert!(ansi::strip(&p.messages.view()).contains("printf first; printf second"));

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::ShellOutput {
        ctx: AgentContext::new(""),
        command_id: "bang-1".to_string(),
        command: String::new(),
        output: "first".to_string(),
        error: String::new(),
        done: false,
    }));
    assert!(handled);
    assert!(ansi::strip(&p.messages.view()).contains("first"));

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::ShellOutput {
        ctx: AgentContext::new(""),
        command_id: "bang-1".to_string(),
        command: "printf first; printf second".to_string(),
        output: "firstsecond".to_string(),
        error: String::new(),
        done: true,
    }));
    assert!(handled);
    let view = ansi::strip(&p.messages.view());
    assert!(view.contains("firstsecond"));
    assert!(!view.to_lowercase().contains("running"));
    cleanup(&mut p);
}
