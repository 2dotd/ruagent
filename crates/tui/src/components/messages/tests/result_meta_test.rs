//! Port of `result_meta_test.go`.

use std::sync::Arc;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use ruagent_tools::builtin::filesystem::types::{decode_edit_file_meta, new_edit_file_meta};

use crate::animation::Runtime;
use crate::components::tool::{self, api};
use crate::core::layout::Model as LayoutModel;
use crate::service::StaticSessionState;
use crate::types::{Message, ToolStatus};

use super::super::common::{lock_msg, with_reasoning_block};
use super::super::{with_tool_renderers, Model};
use super::new_state;

#[test]
fn load_from_session_restores_tool_result_meta() {
    for reasoning in ["", "thinking"] {
        let meta = new_edit_file_meta("gone.txt", "before\n", "after\n").expect("meta");
        let meta_val = serde_json::to_value(&meta).expect("json");

        let mut assistant_msg = ChatMessage::new(MessageRole::Assistant, "");
        assistant_msg.reasoning_content = reasoning.to_string();
        assistant_msg.tool_calls = vec![ToolCall {
            id: "edit".to_string(),
            function: FunctionCall {
                name: "edit_file".to_string(),
                arguments: r#"{"path":"gone.txt"}"#.to_string(),
            },
            ..Default::default()
        }];
        assistant_msg.tool_definitions = vec![Tool {
            name: "edit_file".to_string(),
            ..Default::default()
        }];

        let mut tool_msg = ChatMessage::new(MessageRole::Tool, "post-edit failed");
        tool_msg.tool_call_id = "edit".to_string();
        tool_msg.is_error = true;
        tool_msg.tool_result_meta = Some(meta_val);

        let mut sess = Session::new();
        sess.messages
            .push(Item::message(SessionMessage::agent("root", assistant_msg)));
        sess.messages
            .push(Item::message(SessionMessage::agent("root", tool_msg)));

        let data = serde_json::to_vec(&sess).expect("marshal");
        let restored: Session = serde_json::from_slice(&data).expect("unmarshal");

        let captured: Arc<std::sync::Mutex<Option<Message>>> =
            Arc::new(std::sync::Mutex::new(None));
        let captured_clone = Arc::clone(&captured);
        let registry = tool::Registry::new();
        registry.register(
            "edit_file",
            Arc::new(move |ar, msg, _state| {
                *captured_clone.lock().unwrap() = Some(lock_msg(&msg).clone());
                Some(api::new(ar, msg, Arc::new(StaticSessionState::default())))
            }),
        );

        let mut m = Model::new_scrollable_view(
            Runtime::new(),
            120,
            30,
            new_state(),
            vec![with_tool_renderers(Arc::new(registry))],
        );
        m.load_from_session(&restored, None);
        if !reasoning.is_empty() {
            with_reasoning_block(&m.views[0], |b| {
                let _ = LayoutModel::view(b);
            });
        }

        let got = captured.lock().unwrap().clone().expect("captured msg");
        let tr = got.tool_result.expect("tool_result");
        let decoded = decode_edit_file_meta(tr.meta.as_ref()).expect("decoded meta");
        assert_eq!(decoded, meta);
        assert_eq!(got.tool_status, ToolStatus::Error);
    }
}
