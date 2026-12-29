//! Port of `messages_test.go`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::chat::{Message as ChatMessage, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};
use ruagent_tools::builtin::transfertask;

use crate::animation::{self, Runtime, Subscription, TickMsg};
use crate::ansi;
use crate::components::tool::defaults;
use crate::core::layout::{Focusable, Help, Model as LayoutModel, Sizeable};
use crate::messages::{EditUserMessageMsg, OpenURLMsg, RetryMsg, ThemeChangedMsg};
use crate::styles;
use crate::tea::{
    self, Cmd, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg, MouseMotionMsg, Msg,
    PasteMsg, KEY_DOWN, KEY_UP,
};
use crate::types::{self, AssistantMedia, Message, MessageType, ToolStatus};

use super::super::common::{lock_msg, shared_message, view_view, with_reasoning_block, wrap_view};
use super::super::{Model, ToolCallResponseEvent};
use super::{find_label, hover_action_model, new_model, new_state};

#[test]
fn theme_changed_restyles_existing_user_prompt() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    struct Reset(Option<Arc<styles::Theme>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            styles::apply_theme(self.0.clone());
        }
    }
    let _reset = Reset(Some(original));
    styles::apply_theme(Some(Arc::new(styles::default_theme())));

    let prompt = "Explain the code";
    let new_transcript = || {
        let mut m = new_model(80, 24);
        m.add_user_message(prompt);
        m
    };
    let mut existing = new_transcript();
    let before = existing.view();
    assert!(ansi::strip(&before).contains(prompt));

    let mut theme = styles::default_theme();
    theme.colors.text_primary = "#123456".to_string();
    theme.colors.background_alt = "#abcdef".to_string();
    theme.colors.accent = "#316497".to_string();
    styles::apply_theme(Some(Arc::new(theme)));

    existing.update(tea::msg(ThemeChangedMsg));
    let want = new_transcript().view();
    assert_ne!(want, before);
    assert_eq!(ansi::strip(&before), ansi::strip(&want));
    assert_eq!(existing.view(), want);
}

#[test]
fn theme_changed_restyles_inline_edit() {
    let _guard = styles::test_lock();
    let original = styles::current_theme();
    struct Reset(Option<Arc<styles::Theme>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            styles::apply_theme(self.0.clone());
        }
    }
    let _reset = Reset(Some(original));
    styles::apply_theme(Some(Arc::new(styles::default_theme())));

    let new_editor = |content: &str| {
        let mut m = new_model(80, 24);
        m.add_user_message("original prompt");
        m.start_inline_edit(0, 0, content);
        m
    };
    let mut m = new_editor("draft");
    m.update(tea::msg(PasteMsg {
        content: " text".to_string(),
    }));
    let before = m.view();

    let mut theme = styles::default_theme();
    theme.colors.text_primary = "#123456".to_string();
    theme.colors.background_alt = "#abcdef".to_string();
    theme.colors.accent = "#316497".to_string();
    styles::apply_theme(Some(Arc::new(theme)));
    m.update(tea::msg(ThemeChangedMsg));

    assert_eq!(
        m.inline_edit_textarea.as_ref().unwrap().value(),
        "draft text"
    );
    let mut want_m = new_editor("draft text");
    let want = want_m.view();
    assert_ne!(want, before);
    assert_eq!(ansi::strip(&before), ansi::strip(&want));
    assert_eq!(m.view(), want);
}

#[test]
fn view_does_not_wrap_wide_lines() {
    let mut m = new_model(20, 5);
    m.set_size(20, 5);
    let msg = shared_message(types::agent(MessageType::Assistant, "", &"x".repeat(200)));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);

    let out = m.view();
    for line in out.split('\n') {
        assert!(ansi::string_width(line) <= 20);
    }
}

#[tokio::test]
async fn mouse_click_on_url_opens_url() {
    let mut m = new_model(80, 24);
    m.rendered_lines = vec!["visit https://example.com for more".to_string()];
    m.total_height = 1;
    m.render_dirty = false;

    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: 10,
        y: 0,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("open url msg");
    let open = msg.downcast_ref::<OpenURLMsg>().expect("OpenURLMsg");
    assert_eq!(open.url, "https://example.com");
}

#[tokio::test]
async fn mouse_click_on_retry_label_emits_retry_msg() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    m.add_error_message("boom");
    let _ = m.view();

    let (line, col) = find_label(&m, types::ERROR_RETRY_LABEL);
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("retry msg");
    assert!(msg.is::<RetryMsg>());
}

#[test]
fn load_from_session_includes_reasoning_content() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    sess.id = "test-session".to_string();
    sess.messages
        .push(Item::message(SessionMessage::user("Hello")));
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "Hello back!");
    assistant.reasoning_content = "Let me think about this...".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 3);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::User);
    assert_eq!(lock_msg(&m.messages[0]).content, "Hello");
    assert_eq!(
        lock_msg(&m.messages[1]).kind,
        MessageType::AssistantReasoningBlock
    );
    assert_eq!(
        lock_msg(&m.messages[1]).content,
        "Let me think about this..."
    );
    assert_eq!(lock_msg(&m.messages[1]).sender, "root");
    assert_eq!(
        with_reasoning_block(&m.views[1], |b| b.reasoning()).unwrap(),
        "Let me think about this..."
    );
    assert_eq!(lock_msg(&m.messages[2]).kind, MessageType::Assistant);
    assert_eq!(lock_msg(&m.messages[2]).content, "Hello back!");
    assert_eq!(lock_msg(&m.messages[2]).sender, "root");
}

#[test]
fn load_from_session_reasoning_order_with_tool_calls() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "Tool result processed.");
    assistant.reasoning_content = "I should call a tool...".to_string();
    assistant.tool_calls = vec![ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "test_tool".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    }];
    assistant.tool_definitions = vec![Tool {
        name: "test_tool".to_string(),
        description: "A test tool".to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 3);
    assert_eq!(
        lock_msg(&m.messages[0]).kind,
        MessageType::AssistantReasoningBlock
    );
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| (b.reasoning(), b.tool_count())).unwrap(),
        ("I should call a tool...".to_string(), 0)
    );
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::Assistant);
    assert_eq!(lock_msg(&m.messages[1]).content, "Tool result processed.");
    assert_eq!(lock_msg(&m.messages[2]).kind, MessageType::ToolCall);
    assert_eq!(
        lock_msg(&m.messages[2]).tool_call.function.name,
        "test_tool"
    );
}

#[test]
fn load_from_session_reasoning_only_no_content() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "");
    assistant.reasoning_content = "Thinking deeply...".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 1);
    assert_eq!(
        lock_msg(&m.messages[0]).kind,
        MessageType::AssistantReasoningBlock
    );
    assert_eq!(lock_msg(&m.messages[0]).content, "Thinking deeply...");
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| b.reasoning()).unwrap(),
        "Thinking deeply..."
    );
}

#[test]
fn load_from_session_tool_calls_only_no_reasoning() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "Done.");
    assistant.tool_calls = vec![ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "test_tool".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    }];
    assistant.tool_definitions = vec![Tool {
        name: "test_tool".to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 2);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::Assistant);
    assert_eq!(lock_msg(&m.messages[0]).content, "Done.");
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::ToolCall);
    assert_eq!(
        lock_msg(&m.messages[1]).tool_call.function.name,
        "test_tool"
    );
}

#[test]
fn load_from_session_with_tool_results() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "");
    assistant.reasoning_content = "Let me check this...".to_string();
    assistant.tool_calls = vec![
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: r#"{"path": "test.txt"}"#.to_string(),
            },
            ..Default::default()
        },
        ToolCall {
            id: "call-2".to_string(),
            function: FunctionCall {
                name: "list_dir".to_string(),
                arguments: r#"{"path": "."}"#.to_string(),
            },
            ..Default::default()
        },
    ];
    assistant.tool_definitions = vec![
        Tool {
            name: "read_file".to_string(),
            ..Default::default()
        },
        Tool {
            name: "list_dir".to_string(),
            ..Default::default()
        },
    ];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));
    for (id, content) in [
        ("call-1", "File content here"),
        ("call-2", "file1.txt\nfile2.txt"),
    ] {
        let mut t = ChatMessage::new(MessageRole::Tool, content);
        t.tool_call_id = id.to_string();
        sess.messages
            .push(Item::message(SessionMessage::agent("root", t)));
    }
    sess.messages.push(Item::message(SessionMessage::agent(
        "root",
        ChatMessage::new(MessageRole::Assistant, "I found the files."),
    )));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 2);
    assert_eq!(
        lock_msg(&m.messages[0]).kind,
        MessageType::AssistantReasoningBlock
    );
    let (reasoning, count, view) = with_reasoning_block(&m.views[0], |b| {
        b.set_expanded(true);
        (b.reasoning(), b.tool_count(), LayoutModel::view(b))
    })
    .unwrap();
    assert_eq!(reasoning, "Let me check this...");
    assert_eq!(count, 2);
    assert!(view.contains("read_file"));
    assert!(view.contains("list_dir"));
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::Assistant);
    assert_eq!(lock_msg(&m.messages[1]).content, "I found the files.");
}

#[test]
fn load_from_session_combines_consecutive_reasoning_blocks() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    for (idx, (reason, tool, res)) in [
        ("First reasoning chunk.", "tool1", "Result 1"),
        ("Second reasoning chunk.", "tool2", "Result 2"),
        ("Third reasoning chunk.", "tool3", "Result 3"),
    ]
    .iter()
    .enumerate()
    {
        let id = format!("call-{}", idx + 1);
        let mut assistant = ChatMessage::new(MessageRole::Assistant, "");
        assistant.reasoning_content = (*reason).to_string();
        assistant.tool_calls = vec![ToolCall {
            id: id.clone(),
            function: FunctionCall {
                name: (*tool).to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        }];
        assistant.tool_definitions = vec![Tool {
            name: (*tool).to_string(),
            ..Default::default()
        }];
        sess.messages
            .push(Item::message(SessionMessage::agent("root", assistant)));
        let mut t = ChatMessage::new(MessageRole::Tool, *res);
        t.tool_call_id = id;
        sess.messages
            .push(Item::message(SessionMessage::agent("root", t)));
    }
    sess.messages.push(Item::message(SessionMessage::agent(
        "root",
        ChatMessage::new(MessageRole::Assistant, "All done!"),
    )));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 2);
    let (reasoning, count, view) = with_reasoning_block(&m.views[0], |b| {
        b.set_expanded(true);
        (b.reasoning(), b.tool_count(), LayoutModel::view(b))
    })
    .unwrap();
    assert_eq!(count, 3);
    assert!(reasoning.contains("First reasoning chunk"));
    assert!(reasoning.contains("Second reasoning chunk"));
    assert!(reasoning.contains("Third reasoning chunk"));
    assert!(view.contains("tool1"));
    assert!(view.contains("tool2"));
    assert!(view.contains("tool3"));
    assert_eq!(lock_msg(&m.messages[1]).content, "All done!");
}

#[test]
fn load_from_session_standalone_tool_calls_with_results() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "");
    assistant.tool_calls = vec![ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "test_tool".to_string(),
            arguments: r#"{"arg": "value"}"#.to_string(),
        },
        ..Default::default()
    }];
    assistant.tool_definitions = vec![Tool {
        name: "test_tool".to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));
    let mut t = ChatMessage::new(MessageRole::Tool, "Tool execution result");
    t.tool_call_id = "call-1".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", t)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 1);
    let guard = lock_msg(&m.messages[0]);
    assert_eq!(guard.kind, MessageType::ToolCall);
    assert_eq!(guard.tool_call.function.name, "test_tool");
    assert_eq!(guard.content, "Tool execution result");
    assert_eq!(guard.tool_status, ToolStatus::Completed);
}

#[test]
fn load_from_session_tool_calls_during_reasoning_no_content() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "");
    assistant.reasoning_content = "Let me think and use a tool...".to_string();
    assistant.tool_calls = vec![ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "think_tool".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    }];
    assistant.tool_definitions = vec![Tool {
        name: "think_tool".to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));
    let mut t = ChatMessage::new(MessageRole::Tool, "Thought result");
    t.tool_call_id = "call-1".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", t)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 1);
    assert_eq!(
        lock_msg(&m.messages[0]).kind,
        MessageType::AssistantReasoningBlock
    );
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| (b.reasoning(), b.tool_count())).unwrap(),
        ("Let me think and use a tool...".to_string(), 1)
    );
}

#[test]
fn load_from_session_reasoning_with_content_tool_results_standalone() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "Done.");
    assistant.reasoning_content = "Need to call a tool...".to_string();
    assistant.tool_calls = vec![ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "test_tool".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    }];
    assistant.tool_definitions = vec![Tool {
        name: "test_tool".to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));
    let mut t = ChatMessage::new(MessageRole::Tool, "Result\tvalue");
    t.tool_call_id = "call-1".to_string();
    sess.messages
        .push(Item::message(SessionMessage::agent("root", t)));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 3);
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| b.tool_count()).unwrap(),
        0
    );
    assert_eq!(lock_msg(&m.messages[1]).content, "Done.");
    assert_eq!(lock_msg(&m.messages[2]).content, "Result    value");
    assert_eq!(lock_msg(&m.messages[2]).tool_status, ToolStatus::Completed);
}

#[test]
fn load_from_session_multiple_standalone_tool_calls_with_content_and_results() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let mut sess = Session::new();
    let mut assistant = ChatMessage::new(MessageRole::Assistant, "Here you go.");
    assistant.tool_calls = vec![
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "tool1".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        ToolCall {
            id: "call-2".to_string(),
            function: FunctionCall {
                name: "tool2".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
    ];
    assistant.tool_definitions = vec![
        Tool {
            name: "tool1".to_string(),
            ..Default::default()
        },
        Tool {
            name: "tool2".to_string(),
            ..Default::default()
        },
    ];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", assistant)));
    for (id, content) in [("call-2", "Second\tresult"), ("call-1", "First result")] {
        let mut t = ChatMessage::new(MessageRole::Tool, content);
        t.tool_call_id = id.to_string();
        sess.messages
            .push(Item::message(SessionMessage::agent("root", t)));
    }

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 3);
    assert_eq!(lock_msg(&m.messages[0]).content, "Here you go.");
    assert_eq!(lock_msg(&m.messages[1]).tool_call.function.name, "tool1");
    assert_eq!(lock_msg(&m.messages[1]).content, "First result");
    assert_eq!(lock_msg(&m.messages[2]).tool_call.function.name, "tool2");
    assert_eq!(lock_msg(&m.messages[2]).content, "Second    result");
}

#[test]
fn render_cache_invalidates_on_child_update() {
    struct DynamicView {
        frame: usize,
    }
    impl Sizeable for DynamicView {
        fn set_size(&mut self, _width: usize, _height: usize) -> Cmd {
            Cmd::none()
        }
    }
    impl LayoutModel for DynamicView {
        fn init(&mut self) -> Cmd {
            Cmd::none()
        }
        fn update(&mut self, _msg: Msg) -> Cmd {
            self.frame += 1;
            Cmd::from_fn(|| None)
        }
        fn view(&mut self) -> String {
            format!("frame-{}", self.frame)
        }
    }

    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    m.messages.push(shared_message(types::spinner()));
    m.views.push(wrap_view(DynamicView { frame: 0 }));
    m.render_dirty = true;

    let view1 = m.view();
    assert!(view1.contains("frame-0"));

    m.update(Box::new(()));
    let view2 = m.view();
    assert!(view2.contains("frame-1"));
    assert_ne!(view1, view2);
}

#[test]
fn render_cache_invalidates_on_animation_tick_with_animated_content() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let tool_msg = shared_message(types::tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "running_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "running_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));
    let tool_view = m.create_tool_call_view(&tool_msg);
    m.messages.push(tool_msg);
    m.views.push(tool_view);
    m.render_dirty = true;

    assert!(m.view().contains("running_tool"));
    m.render_dirty = false;
    m.update(tea::msg(TickMsg::default()));
    assert!(!m.rendered_lines.is_empty());
    assert!(m.view().contains("running_tool"));
}

#[tokio::test]
async fn terminal_reasoning_fade_tick_invalidates_transcript() {
    struct FakeSched {
        now: Mutex<std::time::SystemTime>,
    }
    impl animation::Scheduler for FakeSched {
        fn now(&self) -> std::time::SystemTime {
            *self.now.lock().unwrap()
        }
        fn tick(
            &self,
            d: Duration,
            make_msg: Arc<dyn Fn(std::time::SystemTime) -> Msg + Send + Sync>,
        ) -> Cmd {
            let next = *self.now.lock().unwrap() + d;
            *self.now.lock().unwrap() = next;
            Cmd::from_fn(move || Some(make_msg(next)))
        }
    }

    let sched = Arc::new(FakeSched {
        now: Mutex::new(std::time::UNIX_EPOCH + Duration::from_secs(10)),
    });
    let ar = Runtime::with_scheduler(Arc::clone(&sched) as Arc<dyn animation::Scheduler>);
    let mut m = Model::new_scrollable_view(Arc::clone(&ar), 80, 24, new_state(), Vec::new());
    m.set_size(80, 24);

    let fake_now = Arc::new(Mutex::new(std::time::Instant::now()));
    let fake_now_rb = Arc::clone(&fake_now);
    m.append_reasoning("root", "Thinking...");
    with_reasoning_block(&m.views[0], |b| {
        b.now = Arc::new(move || *fake_now_rb.lock().unwrap());
    });
    let call = ToolCall {
        id: "call-1".to_string(),
        function: FunctionCall {
            name: "fading_tool".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    let def = Tool {
        name: "fading_tool".to_string(),
        ..Default::default()
    };
    m.add_or_update_tool_call("root", call.clone(), def, ToolStatus::Running);
    m.add_tool_result(
        &ToolCallResponseEvent {
            tool_call_id: call.id,
            response: "done".to_string(),
            result: Some(ToolCallResult {
                output: "done".to_string(),
                ..Default::default()
            }),
        },
        ToolStatus::Completed,
    );

    assert!(ansi::strip(&m.view()).contains("fading_tool"));
    *fake_now.lock().unwrap() += Duration::from_millis(2600);
    *sched.now.lock().unwrap() += Duration::from_millis(2600);
    let cmd = ar.ensure_running();
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("tick");
    let raw = msg.downcast_ref::<TickMsg>().expect("TickMsg");
    let (tick, ok) = ar.accept(raw.clone());
    assert!(ok);
    m.update(tea::msg(tick));
    assert!(!ansi::strip(&m.view()).contains("fading_tool"));
}

#[tokio::test]
async fn render_cache_not_invalidated_on_animation_tick_without_animated_content() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let ar = Arc::clone(&m.ar);

    let tool_msg = shared_message(types::tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "completed_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "completed_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));
    let tool_view = m.create_tool_call_view(&tool_msg);
    m.messages.push(tool_msg);
    m.views.push(tool_view);
    m.render_dirty = true;

    assert!(m.view().contains("completed_tool"));
    m.render_dirty = false;

    let mut sub = Subscription::new(Arc::clone(&ar));
    let cmd = sub.start();
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("tick");
    let raw = msg.downcast_ref::<TickMsg>().expect("TickMsg");
    let (tick, ok) = ar.accept(raw.clone());
    assert!(ok);
    tick.mark_dirty();
    m.update(tea::msg(tick));
    assert!(!m.render_dirty);
    sub.stop();
}

#[test]
#[allow(clippy::type_complexity)]
fn test_has_animated_content() {
    let cases: &[(&str, fn(&mut Model), bool)] = &[
        ("empty model", |_| {}, false),
        (
            "spinner message",
            |m| {
                let msg = shared_message(types::spinner());
                let view = m.create_message_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            true,
        ),
        (
            "loading message",
            |m| {
                let msg = shared_message(types::loading("Loading..."));
                let view = m.create_message_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            true,
        ),
        (
            "pending tool call",
            |m| {
                let msg = shared_message(types::tool_call_message(
                    "root",
                    ToolCall {
                        id: "call-1".to_string(),
                        function: FunctionCall {
                            name: "pending_tool".to_string(),
                            arguments: "{}".to_string(),
                        },
                        ..Default::default()
                    },
                    Tool {
                        name: "pending_tool".to_string(),
                        ..Default::default()
                    },
                    ToolStatus::Pending,
                ));
                let view = m.create_tool_call_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            true,
        ),
        (
            "running tool call",
            |m| {
                let msg = shared_message(types::tool_call_message(
                    "root",
                    ToolCall {
                        id: "call-1".to_string(),
                        function: FunctionCall {
                            name: "running_tool".to_string(),
                            arguments: "{}".to_string(),
                        },
                        ..Default::default()
                    },
                    Tool {
                        name: "running_tool".to_string(),
                        ..Default::default()
                    },
                    ToolStatus::Running,
                ));
                let view = m.create_tool_call_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            true,
        ),
        (
            "completed tool call",
            |m| {
                let msg = shared_message(types::tool_call_message(
                    "root",
                    ToolCall {
                        id: "call-1".to_string(),
                        function: FunctionCall {
                            name: "completed_tool".to_string(),
                            arguments: "{}".to_string(),
                        },
                        ..Default::default()
                    },
                    Tool {
                        name: "completed_tool".to_string(),
                        ..Default::default()
                    },
                    ToolStatus::Completed,
                ));
                let view = m.create_tool_call_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            false,
        ),
        (
            "assistant message",
            |m| {
                let msg = shared_message(types::agent(MessageType::Assistant, "root", "Hello"));
                let view = m.create_message_view(&msg);
                m.messages.push(msg);
                m.views.push(view);
            },
            false,
        ),
    ];

    for (name, setup, want) in cases {
        let mut m = new_model(80, 24);
        m.set_size(80, 24);
        setup(&mut m);
        assert_eq!(m.has_animated_content(), *want, "{name}");
    }
}

#[test]
fn test_is_selectable_message() {
    let cases = [
        (
            "assistant message is selectable",
            types::agent(MessageType::Assistant, "root", "Hello"),
            true,
        ),
        (
            "reasoning block is selectable",
            types::agent(MessageType::AssistantReasoningBlock, "root", "Thinking..."),
            true,
        ),
        (
            "user message with session position is selectable",
            Message {
                kind: MessageType::User,
                content: "Hello".to_string(),
                session_position: Some(1),
                ..Default::default()
            },
            true,
        ),
        (
            "user message without session position is not selectable",
            Message {
                kind: MessageType::User,
                content: "Hello".to_string(),
                session_position: None,
                ..Default::default()
            },
            false,
        ),
        (
            "tool call is not selectable",
            types::tool_call_message(
                "root",
                ToolCall {
                    id: "call-1".to_string(),
                    function: FunctionCall {
                        name: "test".to_string(),
                        arguments: "{}".to_string(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: "test".to_string(),
                    ..Default::default()
                },
                ToolStatus::Completed,
            ),
            false,
        ),
        ("spinner is not selectable", types::spinner(), false),
    ];

    for (name, msg, want) in cases {
        let mut m = new_model(80, 24);
        m.set_size(80, 24);
        let shared = shared_message(msg);
        let view = m.create_message_view(&shared);
        m.messages.push(shared);
        m.views.push(view);
        assert_eq!(m.is_selectable_message(0), want, "{name}");
    }
}

#[tokio::test]
async fn key_e_emits_edit_user_message_msg() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let user_msg = shared_message(Message {
        kind: MessageType::User,
        content: "Hello world".to_string(),
        session_position: Some(1),
        ..Default::default()
    });
    let view = m.create_message_view(&user_msg);
    m.messages.push(user_msg);
    m.views.push(view);
    m.focus();
    m.selected_message_index = 0;

    let cmd = m.update(tea::msg(KeyPressMsg::rune('e')));
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("edit msg");
    let edit = msg
        .downcast_ref::<EditUserMessageMsg>()
        .expect("EditUserMessageMsg");
    assert_eq!(edit.msg_index, 0);
    assert_eq!(edit.session_position, 1);
    assert_eq!(edit.original_content, "Hello world");
}

#[test]
fn key_e_no_op_for_non_editable_user_message() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let user_msg = shared_message(Message {
        kind: MessageType::User,
        content: "Hello world".to_string(),
        session_position: None,
        ..Default::default()
    });
    let view = m.create_message_view(&user_msg);
    m.messages.push(user_msg);
    m.views.push(view);
    m.focus();
    m.selected_message_index = 0;

    let cmd = m.update(tea::msg(KeyPressMsg::rune('e')));
    assert!(cmd.is_none());
}

#[test]
fn key_e_no_op_for_assistant_message() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let msg = shared_message(types::agent(MessageType::Assistant, "root", "Hello"));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    m.focus();
    m.selected_message_index = 0;

    let cmd = m.update(tea::msg(KeyPressMsg::rune('e')));
    assert!(cmd.is_none());
}

#[test]
fn user_message_navigation_with_arrow_keys() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    for msg in [
        Message {
            kind: MessageType::User,
            content: "First user message".to_string(),
            session_position: Some(1),
            ..Default::default()
        },
        types::agent(MessageType::Assistant, "root", "Response"),
        Message {
            kind: MessageType::User,
            content: "Second user message".to_string(),
            session_position: Some(2),
            ..Default::default()
        },
    ] {
        let shared = shared_message(msg);
        let view = m.create_message_view(&shared);
        m.messages.push(shared);
        m.views.push(view);
    }

    m.focus();
    assert_eq!(m.selected_message_index, 1);

    m.update(tea::msg(KeyPressMsg::new(KEY_UP, KeyMod::NONE)));
    assert_eq!(m.selected_message_index, 0);

    m.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    assert_eq!(m.selected_message_index, 1);

    m.update(tea::msg(KeyPressMsg::new(KEY_DOWN, KeyMod::NONE)));
    assert_eq!(m.selected_message_index, 2);
}

#[test]
fn bindings_includes_edit_key_when_user_message_selected() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let user_msg = shared_message(Message {
        kind: MessageType::User,
        content: "Hello world".to_string(),
        session_position: Some(1),
        ..Default::default()
    });
    let view = m.create_message_view(&user_msg);
    m.messages.push(user_msg);
    m.views.push(view);
    m.focus();

    let found_e = m
        .bindings()
        .iter()
        .any(|b| b.keys().iter().any(|k| k == "e"));
    assert!(found_e);
}

#[test]
fn add_or_update_tool_call_finds_tool_in_non_active_reasoning_block() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let tool_call = ToolCall {
        id: "call_1".to_string(),
        function: FunctionCall {
            name: "go_workspace".to_string(),
            arguments: "{}".to_string(),
        },
        ..Default::default()
    };
    let tool_def = Tool {
        name: "go_workspace".to_string(),
        ..Default::default()
    };

    m.append_reasoning("root", "Thinking...");
    assert_eq!(m.messages.len(), 1);
    m.add_or_update_tool_call(
        "root",
        tool_call.clone(),
        tool_def.clone(),
        ToolStatus::Pending,
    );
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| b.has_tool_call("call_1")),
        Some(true)
    );

    m.append_to_last_message("root", "Here is the answer.");
    assert_eq!(m.messages.len(), 2);

    m.add_or_update_tool_call("root", tool_call, tool_def, ToolStatus::Running);
    assert_eq!(m.messages.len(), 2);
    assert_eq!(
        with_reasoning_block(&m.views[0], |b| (b.has_tool_call("call_1"), b.tool_count())),
        Some((true, 1))
    );
}

fn flatten(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn replies_have_no_agent_badge() {
    let mut m = Model::new_scrollable_view(
        Runtime::new(),
        80,
        24,
        new_state(),
        vec![super::super::with_tool_renderers(Arc::new(
            defaults::new_registry(),
        ))],
    );
    m.set_size(80, 24);

    m.add_user_message("hi");
    m.append_to_last_message("root", "Let me delegate.");
    let transfer_call = ToolCall {
        id: "call_transfer".to_string(),
        function: FunctionCall {
            name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
            arguments: r#"{"agent":"developer","task":"fix it"}"#.to_string(),
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        transfer_call,
        Tool {
            name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    m.append_reasoning("developer", "Analyzing the request...");
    m.append_to_last_message("developer", "Fixed it.");

    assert_eq!(
        m.message_type_count(MessageType::AssistantReasoningBlock),
        1
    );
    assert_eq!(m.message_type_count(MessageType::ToolCall), 1);
    assert!(!ansi::strip(&m.view()).contains("─►"));

    let mut checked_block = false;
    for (i, msg) in m.messages.iter().enumerate() {
        let view = ansi::strip(&view_view(&m.views[i]));
        let guard = lock_msg(msg);
        match guard.kind {
            MessageType::Assistant | MessageType::AssistantReasoningBlock => {
                if guard.kind == MessageType::AssistantReasoningBlock {
                    checked_block = true;
                    assert!(view.trim().starts_with("Thinking"));
                }
                assert!(!view.contains(&guard.sender));
            }
            MessageType::ToolCall => {
                assert!(flatten(&view).contains("root calls developer"));
            }
            _ => {}
        }
    }
    assert!(checked_block);
}

#[test]
fn transfer_inside_collapsed_reasoning_stays_visible() {
    let mut m = Model::new_scrollable_view(
        Runtime::new(),
        80,
        24,
        new_state(),
        vec![super::super::with_tool_renderers(Arc::new(
            defaults::new_registry(),
        ))],
    );
    m.set_size(80, 24);

    m.append_reasoning("root", "I should delegate this.");
    let transfer_call = ToolCall {
        id: "call_transfer".to_string(),
        function: FunctionCall {
            name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
            arguments: r#"{"agent":"developer","task":"fix it"}"#.to_string(),
        },
        ..Default::default()
    };
    m.add_or_update_tool_call(
        "root",
        transfer_call,
        Tool {
            name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    m.append_to_last_message("developer", "Fixed it.");
    m.add_tool_result(
        &ToolCallResponseEvent {
            tool_call_id: "call_transfer".to_string(),
            response: "done".to_string(),
            result: None,
        },
        ToolStatus::Completed,
    );

    assert_eq!(
        m.message_type_count(MessageType::AssistantReasoningBlock),
        1
    );
    assert_eq!(m.message_type_count(MessageType::Assistant), 1);
    assert!(!ansi::strip(&m.view()).contains("─►"));
    let (has_call, block_view) = with_reasoning_block(&m.views[0], |b| {
        b.set_expanded(false);
        (b.has_tool_call("call_transfer"), LayoutModel::view(b))
    })
    .unwrap();
    assert!(has_call);
    assert!(flatten(&ansi::strip(&block_view)).contains("root calls developer"));
    let last_ord = m.last_ordinary_source() as usize;
    assert!(!ansi::strip(&view_view(&m.views[last_ord])).contains("developer"));
}

#[test]
fn load_from_session_replies_have_no_agent_badge() {
    let mut m = Model::new_scrollable_view(
        Runtime::new(),
        80,
        24,
        new_state(),
        vec![super::super::with_tool_renderers(Arc::new(
            defaults::new_registry(),
        ))],
    );
    m.set_size(80, 24);

    let mut sess = Session::new();
    sess.messages
        .push(Item::message(SessionMessage::user("Hello")));
    let mut a1 = ChatMessage::new(MessageRole::Assistant, "");
    a1.reasoning_content = "I should delegate.".to_string();
    a1.tool_calls = vec![ToolCall {
        id: "call_transfer".to_string(),
        function: FunctionCall {
            name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
            arguments: r#"{"agent":"developer","task":"fix it"}"#.to_string(),
        },
        ..Default::default()
    }];
    a1.tool_definitions = vec![Tool {
        name: transfertask::TOOL_NAME_TRANSFER_TASK.to_string(),
        ..Default::default()
    }];
    sess.messages
        .push(Item::message(SessionMessage::agent("root", a1)));
    sess.messages.push(Item::message(SessionMessage::agent(
        "root",
        ChatMessage::new(MessageRole::Assistant, "Fixed it."),
    )));

    m.load_from_session(&sess, None);
    assert_eq!(m.messages.len(), 3);
    let block_view = with_reasoning_block(&m.views[1], |b| {
        b.set_expanded(false);
        LayoutModel::view(b)
    })
    .unwrap();
    assert!(!block_view.contains("root ─►"));
    assert!(flatten(&ansi::strip(&block_view)).contains("root calls developer"));
    assert!(!ansi::strip(&view_view(&m.views[2])).contains("root"));
}

#[test]
fn bindings_excludes_edit_key_when_assistant_message_selected() {
    let mut m = new_model(80, 24);
    m.set_size(80, 24);
    let msg = shared_message(types::agent(MessageType::Assistant, "root", "Hello"));
    let view = m.create_message_view(&msg);
    m.messages.push(msg);
    m.views.push(view);
    m.focus();

    let found_e = m
        .bindings()
        .iter()
        .any(|b| b.keys().iter().any(|k| k == "e"));
    assert!(!found_e);
}

#[test]
fn key_g_and_shift_g_scroll_messages_view() {
    let mut m = new_model(80, 10);
    m.set_size(80, 10);
    for i in 0..20 {
        let content = format!("Message {i}: {}", "line\n".repeat(5));
        let msg = shared_message(types::agent(MessageType::Assistant, "root", &content));
        let view = m.create_message_view(&msg);
        m.messages.push(msg);
        m.views.push(view);
    }
    m.focus();
    let _ = m.view();
    assert!(m.scroll_offset > 0);

    m.update(tea::msg(KeyPressMsg::rune('g')));
    assert_eq!(m.scroll_offset, 0);

    m.update(tea::msg(KeyPressMsg::rune('G')));
    let _ = m.view();
    let want_offset = m.total_scrollable_height().saturating_sub(m.height);
    assert_eq!(m.scroll_offset, want_offset);
}

#[test]
fn key_g_and_g_with_empty_messages() {
    let mut m = new_model(80, 10);
    m.set_size(80, 10);
    m.update(tea::msg(KeyPressMsg::rune('g')));
    assert_eq!(m.scroll_offset, 0);
    m.update(tea::msg(KeyPressMsg::rune('G')));
    assert_eq!(m.scroll_offset, 0);
}

#[test]
fn key_g_and_g_during_inline_edit() {
    let mut m = new_model(80, 10);
    m.set_size(80, 10);
    let user_msg = shared_message(Message {
        kind: MessageType::User,
        content: "test".to_string(),
        session_position: Some(0),
        ..Default::default()
    });
    let view = m.create_message_view(&user_msg);
    m.messages.push(user_msg);
    m.views.push(view);

    m.start_inline_edit(0, 0, "test");
    assert_eq!(m.inline_edit_msg_index, 0);

    let initial_value = m.inline_edit_textarea.as_ref().unwrap().value();
    let initial_offset = m.scroll_offset;

    m.update(tea::msg(KeyPressMsg::rune('g')));
    let val = m.inline_edit_textarea.as_ref().unwrap().value();
    assert!(val.contains('g'));
    assert_ne!(val, initial_value);
    assert_eq!(m.scroll_offset, initial_offset);

    m.update(tea::msg(KeyPressMsg::rune('G')));
    let val = m.inline_edit_textarea.as_ref().unwrap().value();
    assert!(val.contains('G'));
    assert_eq!(m.scroll_offset, initial_offset);
}

#[test]
fn hover_user_message_shows_edit_and_copy_labels() {
    let user_msg = Message {
        kind: MessageType::User,
        content: "do the thing".to_string(),
        session_position: Some(0),
        ..Default::default()
    };
    let mut m = hover_action_model(user_msg);
    let out = ansi::strip(&m.view());
    assert!(!out.contains(types::USER_MESSAGE_EDIT_LABEL));
    assert!(!out.contains(types::MESSAGE_COPY_LABEL));

    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let out = ansi::strip(&m.view());
    assert!(out.contains(&format!(
        "{}{}{}",
        types::USER_MESSAGE_EDIT_LABEL,
        types::MESSAGE_ACTION_SEPARATOR,
        types::MESSAGE_COPY_LABEL
    )));
}

#[test]
fn hover_non_editable_user_message_shows_only_copy_label() {
    let mut m = hover_action_model(types::user("just text"));
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let out = ansi::strip(&m.view());
    assert!(!out.contains(types::USER_MESSAGE_EDIT_LABEL));
    assert!(out.contains(types::MESSAGE_COPY_LABEL));
}

#[tokio::test]
async fn click_edit_label_on_hovered_user_message() {
    let user_msg = Message {
        kind: MessageType::User,
        content: "edit me".to_string(),
        session_position: Some(3),
        ..Default::default()
    };
    let mut m = hover_action_model(user_msg);
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let _ = m.view();

    let (line, col) = find_label(&m, types::USER_MESSAGE_EDIT_LABEL);
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!cmd.is_none());
    let msg = cmd.run().await.expect("edit msg");
    let edit = msg
        .downcast_ref::<EditUserMessageMsg>()
        .expect("EditUserMessageMsg");
    assert_eq!(edit.msg_index, 0);
    assert_eq!(edit.session_position, 3);
    assert_eq!(edit.original_content, "edit me");
}

#[test]
fn click_copy_label_on_hovered_user_message_flashes_copied() {
    let user_msg = Message {
        kind: MessageType::User,
        content: "copy me".to_string(),
        session_position: Some(0),
        ..Default::default()
    };
    let mut m = hover_action_model(user_msg);
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let _ = m.view();

    let (line, col) = find_label(&m, types::MESSAGE_COPY_LABEL);
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(!cmd.is_none());
    assert!(m.copied_flash.is_some());

    let out = ansi::strip(&m.view());
    assert!(out.contains(types::COPIED_FEEDBACK_LABEL));
    assert!(!out.contains(types::MESSAGE_COPY_LABEL));
}

#[test]
fn edit_label_in_content_is_not_clickable() {
    let user_msg = Message {
        kind: MessageType::User,
        content: format!("please click {} now", types::USER_MESSAGE_EDIT_LABEL),
        session_position: Some(0),
        ..Default::default()
    };
    let mut m = hover_action_model(user_msg.clone());
    let (line, col) = find_label(&m, types::USER_MESSAGE_EDIT_LABEL);
    assert!(line > 0);
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: col as i32,
        y: line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(cmd.is_none());

    let mut m = hover_action_model(user_msg);
    m.update(tea::msg(MouseMotionMsg(Mouse {
        x: 5,
        y: 1,
        ..Default::default()
    })));
    let _ = m.view();
    let content_line = 1;
    let plain = ansi::strip(&m.rendered_lines[content_line]);
    let (before, _) = plain
        .split_once(types::USER_MESSAGE_EDIT_LABEL)
        .expect("label in content");
    let cmd = m.update(tea::msg(MouseClickMsg(Mouse {
        x: ansi::string_width(before) as i32,
        y: content_line as i32,
        button: MouseButton::Left,
        ..Default::default()
    })));
    assert!(cmd.is_none());
}

#[test]
fn add_agent_return_keeps_spinner_last() {
    let mut m = new_model(80, 24);
    m.add_assistant_message("researcher", "root → researcher");
    assert_eq!(
        lock_msg(m.messages.last().unwrap()).kind,
        MessageType::Spinner
    );

    let cmd = m.add_agent_return("researcher", "root");
    assert!(!cmd.is_none());
    assert_eq!(m.messages.len(), 2);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::AgentReturn);
    assert_eq!(lock_msg(&m.messages[0]).sender, "researcher");
    assert_eq!(lock_msg(&m.messages[0]).content, "root");
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::Spinner);
    assert_eq!(lock_msg(&m.messages[1]).sender, "researcher");
    assert_eq!(lock_msg(&m.messages[1]).content, "root → researcher");

    m.remove_spinner();
    assert_eq!(m.messages.len(), 1);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::AgentReturn);
}

#[test]
fn add_agent_return_without_spinner_appends() {
    let mut m = new_model(80, 24);
    m.add_user_message("go");
    assert!(!m.add_agent_return("researcher", "root").is_none());
    assert_eq!(m.messages.len(), 2);
    assert_eq!(lock_msg(&m.messages[1]).kind, MessageType::AgentReturn);

    assert!(m.add_agent_return("", "root").is_none());
    assert!(m.add_agent_return("researcher", "").is_none());
    assert_eq!(m.messages.len(), 2);
}

#[test]
fn append_first_assistant_chunk_after_spinner_removal() {
    let mut m = new_model(80, 24);
    let sp = shared_message(types::agent(MessageType::Spinner, "root", "working"));
    let sp_v = m.create_message_view(&sp);
    m.messages.push(sp);
    m.views.push(sp_v);
    m.append_to_last_message("root", "first chunk");

    assert_eq!(m.messages.len(), 1);
    assert_eq!(lock_msg(&m.messages[0]).kind, MessageType::Assistant);
    assert_eq!(lock_msg(&m.messages[0]).content, "first chunk");
}

#[test]
fn agent_return_is_inert_in_list() {
    let mut m = new_model(80, 24);
    m.add_agent_return("researcher", "root");
    assert_eq!(m.messages.len(), 1);
    assert!(!m.is_selectable_message(0));
    assert!(!m.should_cache_message(0));
    assert!(!m.has_animated_content());

    let out = ansi::strip(&m.view());
    assert!(out.contains("researcher"));
    assert!(out.contains(types::AGENT_RETURN_LABEL));
    assert!(!out.contains(types::MESSAGE_COPY_LABEL));
}

#[test]
fn message_cache_bounds_historical_rerender() {
    let mut m = new_model(120, 40);
    let mut sess = Session::new();
    sess.id = "work".to_string();
    let body = "word ".repeat(1000);
    for i in 0..1000 {
        let role = if i % 2 == 1 {
            MessageRole::Assistant
        } else {
            MessageRole::User
        };
        sess.messages.push(Item::message(SessionMessage::agent(
            "root",
            ChatMessage::new(role, body.clone()),
        )));
    }
    m.load_from_session(&sess, None);
    let _ = m.view();
    assert!(!m.render_dirty);
    let before = m.rendered_items.len();
    m.update(tea::msg(TickMsg::default()));
    let _ = m.view();
    assert_eq!(m.rendered_items.len(), before);
    m.append_to_last_message("root", " small");
    let _ = m.view();
    assert!(!m.render_dirty);
    assert_eq!(m.rendered_items.len(), before);
}

#[test]
fn append_assistant_media_joins_same_agent_assistant_message() {
    let mut m = new_model(80, 24);
    m.add_user_message("draw");
    m.append_to_last_message("root", "Here it is:");
    assert_eq!(m.message_type_count(MessageType::Assistant), 1);

    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            fallback: "img-1".to_string(),
            ..Default::default()
        }],
    );
    assert_eq!(m.message_type_count(MessageType::Assistant), 1);
    {
        let guard = lock_msg(m.messages.last().unwrap());
        assert_eq!(guard.content, "Here it is:");
        assert_eq!(guard.assistant_media.len(), 1);
        assert_eq!(guard.assistant_media[0].fallback, "img-1");
    }

    m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            fallback: "img-2".to_string(),
            ..Default::default()
        }],
    );
    let guard = lock_msg(m.messages.last().unwrap());
    assert_eq!(guard.assistant_media.len(), 2);
    assert_eq!(guard.assistant_media[0].fallback, "img-1");
    assert_eq!(guard.assistant_media[1].fallback, "img-2");
}

#[test]
fn append_assistant_media_starts_media_only_message_and_replaces_spinner() {
    let mut m = new_model(80, 24);
    m.add_assistant_message("root", "");
    assert_eq!(m.message_type_count(MessageType::Spinner), 1);

    let cmd = m.append_assistant_media(
        "root",
        vec![AssistantMedia {
            fallback: "img-1".to_string(),
            ..Default::default()
        }],
    );
    assert!(!cmd.is_none());
    assert_eq!(m.message_type_count(MessageType::Spinner), 0);
    assert_eq!(m.message_type_count(MessageType::Assistant), 1);
    let guard = lock_msg(m.messages.last().unwrap());
    assert!(guard.content.is_empty());
    assert_eq!(guard.sender, "root");
    assert_eq!(guard.assistant_media.len(), 1);
}

#[test]
fn append_assistant_media_different_agent_starts_new_message() {
    let mut m = new_model(80, 24);
    m.add_user_message("draw");
    m.append_to_last_message("root", "parent text");
    assert_eq!(m.message_type_count(MessageType::Assistant), 1);

    let cmd = m.append_assistant_media(
        "researcher",
        vec![AssistantMedia {
            fallback: "img-1".to_string(),
            ..Default::default()
        }],
    );
    assert!(!cmd.is_none());
    assert_eq!(m.message_type_count(MessageType::Assistant), 2);
    assert!(lock_msg(&m.messages[1]).assistant_media.is_empty());
    assert_eq!(lock_msg(&m.last_message().unwrap()).sender, "researcher");
}

#[test]
fn append_assistant_media_empty_is_no_op() {
    let mut m = new_model(80, 24);
    m.add_assistant_message("root", "");
    assert!(m.append_assistant_media("root", Vec::new()).is_none());
    assert_eq!(m.message_type_count(MessageType::Spinner), 1);
}

#[test]
fn nested_tool_results_keep_invocation_order() {
    for reasoning in [false, true] {
        let mut m = new_model(120, 40);
        if reasoning {
            m.append_reasoning("root", "Planning tools");
        }
        for name in ["javascript_parent", "inner_first", "inner_second"] {
            m.add_or_update_tool_call(
                "root",
                ToolCall {
                    id: name.to_string(),
                    function: FunctionCall {
                        name: name.to_string(),
                        arguments: r#"{"value":"test"}"#.to_string(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: name.to_string(),
                    ..Default::default()
                },
                ToolStatus::Running,
            );
        }
        let assert_order = |m: &Model| {
            let mut parts = Vec::new();
            for v in &m.views {
                with_reasoning_block(v, |b| b.set_expanded(true));
                parts.push(ansi::strip(&view_view(v)));
            }
            let text = parts.join("\n");
            let parent = text.find("javascript_parent").expect("parent");
            let first = text.find("inner_first").expect("first");
            let second = text.find("inner_second").expect("second");
            assert!(parent < first);
            assert!(first < second);
        };
        assert_order(&m);
        for name in ["inner_second", "inner_first", "javascript_parent"] {
            m.add_tool_result(
                &ToolCallResponseEvent {
                    tool_call_id: name.to_string(),
                    response: "done".to_string(),
                    result: Some(ToolCallResult {
                        output: "done".to_string(),
                        ..Default::default()
                    }),
                },
                ToolStatus::Completed,
            );
            assert_order(&m);
        }
    }
}
