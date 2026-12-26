//! Port of `writefile/writefile_test.go`.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::filesystem::TOOL_NAME_WRITE_FILE;

use crate::ansi;
use crate::animation::Runtime;
use crate::components::tool::writefile;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, Message, ToolStatus};

/// `TestStreamingArgumentsKeepLastPathWhenJSONTemporarilyInvalid`.
#[test]
fn test_streaming_arguments_keep_last_path_when_json_temporarily_invalid() {
    let msg: Arc<Mutex<Message>> = Arc::new(Mutex::new(tool_call_message(
        "agent",
        ToolCall {
            id: "call-1".into(),
            function: FunctionCall {
                name: TOOL_NAME_WRITE_FILE.into(),
                arguments: r#"{"path": "/tmp/file""#.into(),
            },
            ..Default::default()
        },
        Tool {
            name: TOOL_NAME_WRITE_FILE.into(),
            ..Default::default()
        },
        ToolStatus::Pending,
    )));

    let mut view = writefile::new(
        Runtime::new(),
        msg.clone(),
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    view.set_size(80, 0);

    let first = ansi::strip(&view.view());
    assert!(first.contains("/tmp/file"), "first render: {first}");

    msg.lock().unwrap().tool_call.function.arguments.push(',');
    let next = ansi::strip(&view.view());
    assert!(next.contains("/tmp/file"), "next render: {next}");
}
