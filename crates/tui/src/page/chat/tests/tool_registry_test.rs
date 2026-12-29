use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_runtime::runtime::event::Event;

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::components::tool::Registry;
use crate::core::layout::{Model as _, Sizeable};
use crate::dialog::common::dialog::OpenDialogMsg;
use crate::tea::{Cmd, Msg};
use crate::types::{MessageType, ToolStatus};

use super::super::app::ChatApp;
use super::super::chat::{cleanup, with_tool_renderers, ChatPage};
use super::{new_session_state, MockChatApp};

struct StaticToolView(String);

impl Sizeable for StaticToolView {
    fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
        Cmd::none()
    }
}

impl crate::core::layout::Model for StaticToolView {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }
    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }
    fn view(&mut self) -> String {
        self.0.clone()
    }
}

#[tokio::test]
async fn tool_renderer_option_reaches_messages_and_confirmation() {
    let call = ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "weather".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    let def = Tool {
        name: "weather".to_string(),
        ..Default::default()
    };

    let mut pages = Vec::new();
    for label in ["first-renderer", "second-renderer"] {
        let r = Arc::new(Registry::new());
        let label_owned = label.to_string();
        r.register(
            "weather",
            Arc::new(move |_ar, _msg, _ss| Some(Box::new(StaticToolView(label_owned.clone())))),
        );
        let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
        let sess = app.session().unwrap();
        let ss = new_session_state(&sess);
        ss.set_expand_thinking(true);
        let mut p = ChatPage::new(
            AnimationRuntime::new(),
            &Context::background(),
            Some(app),
            ss,
            vec![with_tool_renderers(Arc::clone(&r))],
        );
        assert!(Arc::ptr_eq(&r, &p.tool_renderers));
        let _ = p.messages.set_size(100, 30);
        let _ = p.messages.add_or_update_tool_call(
            "root",
            call.clone(),
            def.clone(),
            ToolStatus::Completed,
        );
        let _ = p
            .messages
            .append_reasoning("root", "Checking the forecast.");
        let mut second_call = call.clone();
        second_call.id = "call-2".to_string();
        let _ = p.messages.add_or_update_tool_call(
            "root",
            second_call,
            def.clone(),
            ToolStatus::Completed,
        );
        assert_eq!(p.messages.message_type_count(MessageType::ToolCall), 1);
        assert_eq!(
            p.messages
                .message_type_count(MessageType::AssistantReasoningBlock),
            1
        );
        pages.push(p);
    }

    for (i, label) in ["first-renderer", "second-renderer"].iter().enumerate() {
        let out = ansi::strip(&pages[i].messages.view());
        assert_eq!(out.matches(label).count(), 2);
        let other = if i == 0 {
            "second-renderer"
        } else {
            "first-renderer"
        };
        assert!(!out.contains(other));
        let event = Event::tool_call_confirmation(call.clone(), def.clone(), "root");
        let cmd = pages[i].attention_dialog_cmd(event);
        assert!(!cmd.is_none());
        let msg = cmd.0.unwrap().await.unwrap();
        let mut open = msg.downcast::<OpenDialogMsg>().expect("OpenDialogMsg");
        let _ = open.model.set_size(120, 40);
        let view = ansi::strip(&open.model.view());
        assert!(view.contains(label));
        assert!(!view.contains(other));
    }

    for mut p in pages {
        cleanup(&mut p);
    }
}
