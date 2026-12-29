use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::components::notification::ShowMsg;
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::ChatPage;
use super::{new_session_state, MockChatApp};

#[tokio::test]
async fn warning_routing_is_session_scoped() {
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

    let cases = [
        (
            Event::Warning {
                ctx: AgentContext::new("root"),
                session_id: sess_id,
                message: "root warning".to_string(),
            },
            "root warning",
        ),
        (
            Event::Warning {
                ctx: AgentContext::new("worker"),
                session_id: "sub-session-1".to_string(),
                message: "sub warning".to_string(),
            },
            "worker: sub warning",
        ),
        (
            Event::Warning {
                ctx: AgentContext::new("root"),
                session_id: String::new(),
                message: "untagged warning".to_string(),
            },
            "untagged warning",
        ),
    ];

    for (ev, want) in cases {
        let (handled, cmd) = p.handle_runtime_event(&tea::msg(ev));
        assert!(handled);
        let msg = cmd.0.unwrap().await.unwrap();
        let show = msg.downcast_ref::<ShowMsg>().expect("ShowMsg");
        assert_eq!(show.text, want);
    }
}
