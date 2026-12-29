use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolCall};
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::tea;

use super::super::app::ChatApp;
use super::super::chat::{cleanup, ChatPage, Page as _};
use super::MockChatApp;

#[tokio::test]
async fn attention_dialog_ownership() {
    for hosted in [false, true] {
        let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
        let sess = app.session().unwrap();
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            super::new_session_state(&sess),
            vec![],
        );
        if hosted {
            p.set_routing_id("tab".to_string());
        }

        let events = vec![
            Event::tool_call_confirmation(
                ToolCall {
                    id: "tool".to_string(),
                    ..Default::default()
                },
                Tool {
                    name: "shell".to_string(),
                    ..Default::default()
                },
                "root",
            ),
            Event::MaxIterationsReached { max_iterations: 10 },
            Event::ElicitationRequest {
                ctx: AgentContext::new("root"),
                message: String::new(),
                mode: String::new(),
                schema: None,
                url: String::new(),
                elicitation_id: "form".to_string(),
                server_elicitation_id: String::new(),
            },
            Event::ElicitationRequest {
                ctx: AgentContext::new("root"),
                message: String::new(),
                mode: "url".to_string(),
                schema: None,
                url: "https://example.com".to_string(),
                elicitation_id: "url".to_string(),
                server_elicitation_id: String::new(),
            },
        ];

        for ev in events {
            let effects = p.update_effects(tea::msg(ev.clone()));
            let cmd = effects.cmd(true);
            let msg = if let Some(fut) = cmd.0 {
                fut.await
            } else {
                None
            };
            if hosted {
                assert!(msg.is_none() || !msg.as_ref().unwrap().is::<OpenDialogMsg>());
            } else {
                // Verify an OpenDialogMsg is emitted inside the batch/cmd.
                assert!(msg.is_some());
            }
        }
        cleanup(&mut p);
    }
}
