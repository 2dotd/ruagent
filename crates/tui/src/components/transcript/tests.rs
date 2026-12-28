use std::sync::Arc;

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::transfertask::TOOL_NAME_TRANSFER_TASK;

use crate::animation::Runtime;
use crate::ansi;
use crate::service::StaticSessionState;
use crate::types::{agent, spinner, tool_call_message, user, MessageType, ToolStatus};

use super::Transcript;

const TEST_AGENT: &str = "Gordon";

fn new_test_transcript() -> Transcript {
    Transcript::new(
        Runtime::new(),
        Arc::new(StaticSessionState {
            agent_name: TEST_AGENT.to_string(),
            ..Default::default()
        }),
        vec![],
    )
}

fn tool_call(id: &str) -> (ToolCall, Tool) {
    let call = ToolCall {
        id: id.to_string(),
        function: FunctionCall {
            name: "shell".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    let def = Tool {
        name: "shell".to_string(),
        ..Default::default()
    };
    (call, def)
}

#[test]
fn append_and_render() {
    let mut tr = new_test_transcript();
    tr.append(user("hello"));
    tr.append(agent(MessageType::Assistant, TEST_AGENT, "hi there"));

    let out = tr.render(80);
    assert!(out.contains("hello"));
    assert!(out.contains("hi there"));
    assert!(out.contains("\n\n"));
}

#[test]
fn append_to_last_message_streams_into_same_message() {
    let mut tr = new_test_transcript();
    tr.append_to_last_message(TEST_AGENT, "first");
    tr.append_to_last_message(TEST_AGENT, " second");

    assert!(tr.last_is(MessageType::Assistant));
    assert_eq!(tr.messages().len(), 1);
    assert_eq!(tr.messages()[0].lock().unwrap().content, "first second");
    assert!(tr.render(80).contains("first second"));
}

#[test]
fn append_to_last_message_replaces_spinner() {
    let mut tr = new_test_transcript();
    tr.append(spinner());
    tr.append_to_last_message(TEST_AGENT, "reply");

    assert_eq!(tr.messages().len(), 1);
    assert_eq!(
        tr.messages()[0].lock().unwrap().kind,
        MessageType::Assistant
    );
    tr.stop_animations();
}

#[test]
fn append_to_last_message_new_message_per_sender() {
    let mut tr = new_test_transcript();
    tr.append_to_last_message("agent-a", "from a");
    tr.append_to_last_message("agent-b", "from b");

    assert_eq!(tr.messages().len(), 2);
    assert_eq!(tr.messages()[0].lock().unwrap().content, "from a");
    assert_eq!(tr.messages()[1].lock().unwrap().content, "from b");
}

#[test]
fn add_or_update_tool_call() {
    let mut tr = new_test_transcript();
    let (call, def) = tool_call("call-1");
    tr.add_or_update_tool_call(TEST_AGENT, call.clone(), def.clone(), ToolStatus::Running);
    assert_eq!(tr.messages().len(), 1);
    assert_eq!(
        tr.messages()[0].lock().unwrap().tool_status,
        ToolStatus::Running
    );

    tr.add_or_update_tool_call(TEST_AGENT, call, def, ToolStatus::Completed);
    assert_eq!(tr.messages().len(), 1);
    assert_eq!(
        tr.messages()[0].lock().unwrap().tool_status,
        ToolStatus::Completed
    );

    let (call2, def2) = tool_call("call-2");
    tr.add_or_update_tool_call(TEST_AGENT, call2, def2, ToolStatus::Running);
    assert_eq!(tr.messages().len(), 2);
    tr.stop_animations();
}

#[test]
fn set_tool_status() {
    let mut tr = new_test_transcript();
    let (call, def) = tool_call("call-1");
    tr.append(tool_call_message(
        TEST_AGENT,
        call,
        def,
        ToolStatus::Confirmation,
    ));

    let (_, ok) = tr.set_tool_status("call-1", ToolStatus::Running);
    assert!(ok);
    assert_eq!(
        tr.messages()[0].lock().unwrap().tool_status,
        ToolStatus::Running
    );

    let (_, ok) = tr.set_tool_status("no-such-call", ToolStatus::Error);
    assert!(!ok);
    tr.stop_animations();
}

#[test]
fn finalize_tool_calls() {
    let mut tr = new_test_transcript();
    let (running, running_def) = tool_call("call-1");
    let (done, done_def) = tool_call("call-2");
    tr.append(tool_call_message(
        TEST_AGENT,
        running,
        running_def,
        ToolStatus::Running,
    ));
    tr.append(tool_call_message(
        TEST_AGENT,
        done,
        done_def,
        ToolStatus::Completed,
    ));

    tr.finalize_tool_calls(ToolStatus::Error);

    assert_eq!(
        tr.messages()[0].lock().unwrap().tool_status,
        ToolStatus::Error
    );
    assert_eq!(
        tr.messages()[1].lock().unwrap().tool_status,
        ToolStatus::Completed
    );
    tr.stop_animations();
}

#[test]
fn consecutive_tool_calls_group_tightly() {
    let mut tr = new_test_transcript();
    let (call1, def1) = tool_call("call-1");
    let (call2, def2) = tool_call("call-2");
    tr.append(tool_call_message(
        TEST_AGENT,
        call1,
        def1,
        ToolStatus::Completed,
    ));
    tr.append(tool_call_message(
        TEST_AGENT,
        call2,
        def2,
        ToolStatus::Completed,
    ));

    for line in tr.render(80).split('\n') {
        assert!(
            !line.trim().is_empty(),
            "consecutive tool calls must not be separated by a blank line"
        );
    }
    tr.stop_animations();
}

#[test]
fn remove_last() {
    let mut tr = new_test_transcript();
    tr.append(user("hello"));
    tr.append(spinner());
    assert!(tr.last_is(MessageType::Spinner));

    tr.remove_last(MessageType::Spinner);
    assert!(tr.last_is(MessageType::User));

    tr.remove_last(MessageType::Spinner);
    assert!(tr.last_is(MessageType::User));
    tr.stop_animations();
}

#[test]
fn rebuild_preserves_content() {
    let mut tr = new_test_transcript();
    tr.append(user("hello"));
    let (call, def) = tool_call("call-1");
    tr.append(tool_call_message(
        TEST_AGENT,
        call,
        def,
        ToolStatus::Completed,
    ));
    let before = tr.render(80);

    tr.rebuild();

    assert_eq!(before, tr.render(80));
    tr.stop_animations();
}

#[test]
fn render_reflows_on_width_change() {
    let mut tr = new_test_transcript();
    tr.append(agent(
        MessageType::Assistant,
        TEST_AGENT,
        &"word ".repeat(40),
    ));

    let wide = tr.render(120);
    let narrow = tr.render(40);
    assert_ne!(wide, narrow);
    for line in narrow.split('\n') {
        assert!(ansi::string_width(line) <= 40);
    }
}

#[test]
fn add_or_update_tool_call_arguments_and_started_at() {
    let mut tr = new_test_transcript();
    let (mut call, def) = tool_call("call-1");
    call.function.arguments = r#"{"cmd":"#.to_string();
    tr.add_or_update_tool_call(TEST_AGENT, call.clone(), def.clone(), ToolStatus::Pending);
    call.function.arguments = r#""ls"}"#.to_string();
    tr.add_or_update_tool_call(TEST_AGENT, call.clone(), def.clone(), ToolStatus::Pending);

    assert_eq!(tr.messages().len(), 1);
    assert_eq!(
        tr.messages()[0]
            .lock()
            .unwrap()
            .tool_call
            .function
            .arguments,
        r#"{"cmd":"ls"}"#
    );
    assert!(tr.messages()[0].lock().unwrap().started_at.is_none());

    call.function.arguments = r#"{"cmd":"ls -la"}"#.to_string();
    tr.add_or_update_tool_call(TEST_AGENT, call, def, ToolStatus::Running);
    assert_eq!(
        tr.messages()[0]
            .lock()
            .unwrap()
            .tool_call
            .function
            .arguments,
        r#"{"cmd":"ls -la"}"#
    );
    assert!(tr.messages()[0].lock().unwrap().started_at.is_some());
    tr.stop_animations();
}

#[test]
fn set_tool_status_running_sets_started_at() {
    let mut tr = new_test_transcript();
    let (call, def) = tool_call("call-1");
    tr.append(tool_call_message(
        TEST_AGENT,
        call,
        def,
        ToolStatus::Confirmation,
    ));
    assert!(tr.messages()[0].lock().unwrap().started_at.is_none());

    let (_, ok) = tr.set_tool_status("call-1", ToolStatus::Running);
    assert!(ok);
    assert!(tr.messages()[0].lock().unwrap().started_at.is_some());
    assert!(tr.messages()[0].lock().unwrap().finished_at.is_none());

    let (_, ok) = tr.set_tool_status("call-1", ToolStatus::Completed);
    assert!(ok);
    let finished = tr.messages()[0].lock().unwrap().finished_at;
    assert!(finished.is_some());
    assert!(ansi::strip(&tr.render(80)).contains("Completed in 0s"));

    let (_, ok) = tr.set_tool_status("call-1", ToolStatus::Completed);
    assert!(ok);
    assert_eq!(tr.messages()[0].lock().unwrap().finished_at, finished);
    tr.stop_animations();
}

#[test]
fn transfer_task_gets_separator() {
    let mut tr = new_test_transcript();
    let (call1, def1) = tool_call("call-1");
    tr.append(tool_call_message(
        TEST_AGENT,
        call1,
        def1,
        ToolStatus::Completed,
    ));
    let transfer = ToolCall {
        id: "call-2".to_string(),
        function: FunctionCall {
            name: TOOL_NAME_TRANSFER_TASK.to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    tr.append(tool_call_message(
        TEST_AGENT,
        transfer,
        Tool {
            name: TOOL_NAME_TRANSFER_TASK.to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));

    assert!(tr.render(80).contains("\n\n"));
    tr.stop_animations();
}

#[test]
fn messages_returns_slice() {
    let mut tr = new_test_transcript();
    assert!(tr.messages().is_empty());

    tr.append(user("hello"));
    tr.append_to_last_message(TEST_AGENT, "hi");

    let msgs = tr.messages();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].lock().unwrap().kind, MessageType::User);
    assert_eq!(msgs[1].lock().unwrap().content, "hi");
}
