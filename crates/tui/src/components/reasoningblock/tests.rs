use super::*;
use crate::components::tool::defaults;
use crate::service::{SessionState, StaticSessionState};
use crate::types::tool_call_message;
use ruagent_core::tools::{FunctionCall, Tool, ToolAnnotations, ToolCall, ToolCallResult};

fn static_state() -> Arc<dyn SessionStateReader> {
    Arc::new(StaticSessionState::default())
}

#[test]
fn test_reasoning_block_collapsed_by_default_from_session_state() {
    let _guard = styles::test_lock();
    let ss = Arc::new(SessionState::new(None));
    let mut block = ReasoningBlock::new(Runtime::new(), "test-default-collapsed", "root", ss);
    block.set_size(80, 24);
    let long_reasoning = "1. First point about the problem\n2. Second point to consider\n3. Third important aspect\n4. Fourth consideration here\n5. Fifth point for analysis\n6. Final conclusion drawn";
    block.set_reasoning(long_reasoning);

    assert!(!block.is_expanded());
    assert!(ansi::strip(&block.view()).contains("Thinking [+]"));
}

#[test]
fn test_reasoning_block_can_default_expanded_from_session_state() {
    let _guard = styles::test_lock();
    let ss = Arc::new(SessionState::new(None));
    ss.set_expand_thinking(true);
    let mut block = ReasoningBlock::new(Runtime::new(), "test-default-expanded", "root", ss);
    block.set_size(80, 24);
    block.set_reasoning("Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6");

    assert!(block.is_expanded());
    assert!(ansi::strip(&block.view()).contains("Thinking [-]"));
}

#[test]
fn test_reasoning_block_collapsed() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Let me think about this problem carefully.");

    assert!(!block.is_expanded());
    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("Thinking"));
    assert!(!stripped.contains("click to expand"));
    assert!(stripped.contains("think"));
}

#[test]
fn test_reasoning_block_collapsed_with_long_content() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("1. First point about the problem\n2. Second point to consider\n3. Third important aspect\n4. Fourth consideration here\n5. Fifth point for analysis\n6. Final conclusion drawn");

    assert!(!block.is_expanded());
    assert!(ansi::strip(&block.view()).contains("Thinking [+]"));
}

#[test]
fn test_reasoning_block_expanded() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6");

    block.toggle();
    assert!(block.is_expanded());
    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("Thinking [-]"));
    assert!(stripped.contains("Line 1"));
    assert!(stripped.contains("Line 6"));
}

#[test]
fn test_reasoning_block_with_tool_call() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Let me think...");

    let tool_msg = tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: r#"{"path": "/tmp/test.txt"}"#.to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    let _ = block.add_tool_call(tool_msg);

    assert_eq!(1, block.tool_count());
    assert!(block.has_tool_call("call-1"));
    assert!(!block.has_tool_call("call-2"));

    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("read_file"));
    assert!(stripped.contains("1 tool"));
}

#[test]
fn test_reasoning_block_expanded_shows_full_tool_renderer() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(
        Runtime::new(),
        "test-expanded-tool-renderer",
        "root",
        static_state(),
    )
    .with_tool_renderers(Arc::new(defaults::new_registry()));
    block.set_size(100, 24);
    block.set_expanded(true);
    block.set_reasoning("Need to write the file.");

    let mut tool_msg = tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "shell".to_string(),
                arguments: r#"{"cmd":"echo hi","timeout":10}"#.to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "shell".to_string(),
            annotations: ToolAnnotations {
                title: "Shell".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    tool_msg.content = "new line\n".to_string();
    let _ = block.add_tool_call(tool_msg);

    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("Shell"));
    assert!(stripped.contains("echo hi"));
    assert!(stripped.contains("new line"));
}

#[test]
fn test_reasoning_block_collapsed_uses_collapsed_tool_renderer() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(
        Runtime::new(),
        "test-collapsed-tool-renderer",
        "root",
        static_state(),
    )
    .with_tool_renderers(Arc::new(defaults::new_registry()));
    block.set_size(100, 24);
    block.set_expanded(false);
    block.set_reasoning("Need to write the file.");

    let mut tool_msg = tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: r#"{"path":"/tmp/test.txt"}"#.to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "read_file".to_string(),
            annotations: ToolAnnotations {
                title: "Read".to_string(),
                ..Default::default()
            },
            ..Default::default()
        },
        ToolStatus::Running,
    );
    tool_msg.content = "new line\n".to_string();
    let _ = block.add_tool_call(tool_msg);

    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("Read"));
    assert!(!stripped.contains("new line"));
}

#[test]
fn test_reasoning_block_collapsed_shows_tool_views() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");

    let tool_msg = tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "edit_file".to_string(),
                arguments: r#"{"path": "/tmp/test.txt"}"#.to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "edit_file".to_string(),
            description: "Edit a file".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    let _ = block.add_tool_call(tool_msg);

    assert!(!block.is_expanded());
    assert!(ansi::strip(&block.view()).contains("edit_file"));
}

#[test]
fn test_reasoning_block_collapsed_hides_completed_tools() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");

    let tool_msg = tool_call_message(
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
            description: "A tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    let _ = block.add_tool_call(tool_msg);

    assert!(!block.is_expanded());
    let stripped = ansi::strip(&block.view());
    assert!(!stripped.contains("completed_tool"));
    assert!(stripped.contains("1 tool"));

    block.toggle();
    assert!(block.is_expanded());
    assert!(ansi::strip(&block.view()).contains("completed_tool"));
}

#[test]
fn test_reasoning_block_toggle() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Some reasoning");

    assert!(!block.is_expanded());
    block.toggle();
    assert!(block.is_expanded());
    block.toggle();
    assert!(!block.is_expanded());
}

#[test]
fn test_reasoning_block_header_footer_line_detection() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("1. First point\n2. Second point\n3. Third point\n4. Fourth point\n5. Fifth point\n6. Sixth point");

    assert!(block.is_header_line(0));
    assert!(block.is_toggle_line(0));
    assert!(!block.is_toggle_line(1));

    block.set_expanded(true);
    assert!(block.is_header_line(0));
    assert!(block.is_toggle_line(0));
    assert!(!block.is_toggle_line(1));
}

#[test]
fn test_reasoning_block_has_no_agent_badge() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-badge", "developer", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Working through the problem.");
    block.set_expanded(true);

    let stripped = ansi::strip(&block.view());
    assert!(!stripped.contains("developer"));
    assert!(stripped.trim_start().starts_with("Thinking"));
    assert!(block.is_header_line(0));
    assert!(block.is_toggle_line(0));
}

#[test]
fn test_reasoning_block_collapsed_fades_rejected_handoff() {
    let _guard = styles::test_lock();
    let fake_now = Arc::new(Mutex::new(Instant::now()));
    let now_clone = Arc::clone(&fake_now);
    let mut block = ReasoningBlock::new(Runtime::new(), "test-handoff", "root", static_state())
        .with_tool_renderers(Arc::new(defaults::new_registry()));
    block.now = Arc::new(move || *now_clone.lock().unwrap());
    block.set_size(80, 24);
    block.set_expanded(false);
    block.set_reasoning("Considering a handoff.");

    for (id, tool) in [
        ("rejected", "handoff"),
        ("successful", "handoff"),
        ("transfer", "transfer_task"),
    ] {
        let _ = block.add_tool_call(tool_call_message(
            "root",
            ToolCall {
                id: id.to_string(),
                function: FunctionCall {
                    name: tool.to_string(),
                    arguments: r#"{"agent":"developer","task":"help"}"#.to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: tool.to_string(),
                ..Default::default()
            },
            ToolStatus::Running,
        ));
    }

    let failure = "Target agent not in handoffs list.";
    let boundary = "root ─► developer";
    let err_res = ToolCallResult::error(failure);
    let _ = block.update_tool_result("rejected", failure, ToolStatus::Error, Some(&err_res));
    let out = ansi::strip(&block.view())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(out.contains(failure));
    assert!(block.needs_tick());

    let ok_res = ToolCallResult::success("done");
    let _ = block.update_tool_result("successful", "done", ToolStatus::Completed, Some(&ok_res));
    let _ = block.update_tool_result("transfer", "done", ToolStatus::Completed, Some(&ok_res));

    *fake_now.lock().unwrap() += COMPLETED_TOOL_VISIBLE_DURATION + COMPLETED_TOOL_FADE_DURATION / 2;
    let _ = block.update(Box::new(TickMsg::default()));
    assert!((block.get_tool_fade_progress("rejected") - 0.5).abs() < 0.001);
    assert!(block.get_tool_fade_progress("successful").abs() < 0.001);

    *fake_now.lock().unwrap() += COMPLETED_TOOL_FADE_DURATION;
    let _ = block.update(Box::new(TickMsg::default()));
    let out = ansi::strip(&block.view())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!out.contains(failure));
    assert_eq!(1, out.matches(boundary).count());
    assert!(out.contains("root calls developer"));
    assert!(!block.needs_tick());

    block.set_expanded(true);
    let exp = ansi::strip(&block.view())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(exp.contains(failure));
}

#[test]
fn test_reasoning_block_multiple_tool_calls() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Planning steps...");

    for i in 0..3 {
        let _ = block.add_tool_call(tool_call_message(
            "root",
            ToolCall {
                id: format!("call-{i}"),
                function: FunctionCall {
                    name: format!("tool_{i}"),
                    arguments: "{}".to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: format!("tool_{i}"),
                ..Default::default()
            },
            ToolStatus::Running,
        ));
    }

    assert_eq!(3, block.tool_count());
    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("3 tools"));
    assert!(stripped.contains("tool_0"));
    assert!(stripped.contains("tool_1"));
    assert!(stripped.contains("tool_2"));
}

#[test]
fn test_reasoning_block_append_reasoning() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("First part");
    assert_eq!("First part", block.reasoning());
    block.append_reasoning(" second part");
    assert_eq!("First part second part", block.reasoning());
}

#[test]
fn test_reasoning_block_empty_reasoning() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);

    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "test_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "test_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));

    let stripped = ansi::strip(&block.view());
    assert!(stripped.contains("Thinking"));
    assert!(stripped.contains("test_tool"));
}

#[test]
fn test_reasoning_block_update_tool_call() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "test_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "test_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Pending,
    ));
    block.update_tool_call("call-1", ToolStatus::Completed, r#"{"result": "done"}"#);
    assert!(block.has_tool_call("call-1"));
}

#[test]
fn test_reasoning_block_update_tool_result() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "test_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "test_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));
    let res = ToolCallResult::success("Success!");
    let _ = block.update_tool_result("call-1", "Success!", ToolStatus::Completed, Some(&res));
    assert!(block.has_tool_call("call-1"));
}

#[test]
fn test_reasoning_block_completed_tool_grace_period() {
    let _guard = styles::test_lock();
    let fake_now = Arc::new(Mutex::new(Instant::now()));
    let now_clone = Arc::clone(&fake_now);

    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.now = Arc::new(move || *now_clone.lock().unwrap());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");

    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "grace_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "grace_tool".to_string(),
            description: "A tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));
    assert!(ansi::strip(&block.view()).contains("grace_tool"));

    let res = ToolCallResult::success("Done!");
    let _ = block.update_tool_result("call-1", "Done!", ToolStatus::Completed, Some(&res));
    assert!(ansi::strip(&block.view()).contains("grace_tool"));
    assert!(block.get_tool_fade_progress("call-1").abs() < 0.001);

    let total = COMPLETED_TOOL_VISIBLE_DURATION + COMPLETED_TOOL_FADE_DURATION;
    *fake_now.lock().unwrap() += total + Duration::from_secs(1);
    let _ = block.update(Box::new(TickMsg::default()));

    let stripped = ansi::strip(&block.view());
    assert!(!stripped.contains("grace_tool"));
    assert!(stripped.contains("1 tool"));
}

#[test]
fn test_reasoning_block_fading_state() {
    let _guard = styles::test_lock();
    let completion_time = Instant::now();
    let fake_now = Arc::new(Mutex::new(completion_time));
    let now_clone = Arc::clone(&fake_now);

    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.now = Arc::new(move || *now_clone.lock().unwrap());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");

    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "fade_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "fade_tool".to_string(),
            description: "A tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));
    let res = ToolCallResult::success("Done!");
    let _ = block.update_tool_result("call-1", "Done!", ToolStatus::Completed, Some(&res));
    assert!(block.get_tool_fade_progress("call-1").abs() < 0.001);

    let view_before_fade = block.view();
    let fade_start = completion_time + COMPLETED_TOOL_VISIBLE_DURATION;
    *fake_now.lock().unwrap() = fade_start + Duration::from_millis(1);
    let _ = block.update(Box::new(TickMsg::default()));
    assert!(block.get_tool_fade_progress("call-1") > 0.0);

    let view_after_fade = block.view();
    assert!(ansi::strip(&view_after_fade).contains("fade_tool"));
    assert_ne!(view_before_fade, view_after_fade);

    for (elapsed, expected) in [
        (COMPLETED_TOOL_FADE_DURATION / 4, 0.25),
        (COMPLETED_TOOL_FADE_DURATION / 2, 0.5),
        (COMPLETED_TOOL_FADE_DURATION * 3 / 4, 0.75),
        (COMPLETED_TOOL_FADE_DURATION, 1.0),
    ] {
        *fake_now.lock().unwrap() = fade_start + elapsed;
        let _ = block.update(Box::new(TickMsg::default()));
        assert!((block.get_tool_fade_progress("call-1") - expected).abs() < 0.001);
    }
}

#[test]
fn test_reasoning_block_completed_tool_no_grace_period_when_added_as_completed() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");

    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "restored_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "restored_tool".to_string(),
            description: "A restored tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Completed,
    ));

    assert!(!ansi::strip(&block.view()).contains("restored_tool"));
    block.toggle();
    assert!(ansi::strip(&block.view()).contains("restored_tool"));
}

#[test]
fn test_reasoning_block_id() {
    let _guard = styles::test_lock();
    let mut block = ReasoningBlock::new(Runtime::new(), "test-block-123", "root", static_state());
    block.set_size(80, 24);
    assert_eq!("test-block-123", block.id());
}

#[test]
fn test_reasoning_block_needs_tick() {
    let _guard = styles::test_lock();
    let completion_time = Instant::now();
    let fake_now = Arc::new(Mutex::new(completion_time));
    let now_clone = Arc::clone(&fake_now);

    let mut block = ReasoningBlock::new(Runtime::new(), "test-1", "root", static_state());
    block.now = Arc::new(move || *now_clone.lock().unwrap());
    block.set_size(80, 24);
    block.set_reasoning("Thinking...");
    assert!(!block.needs_tick());

    let _ = block.add_tool_call(tool_call_message(
        "root",
        ToolCall {
            id: "call-1".to_string(),
            function: FunctionCall {
                name: "test_tool".to_string(),
                arguments: "{}".to_string(),
            },
            ..Default::default()
        },
        Tool {
            name: "test_tool".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    ));
    assert!(block.needs_tick());

    let res = ToolCallResult::success("Done!");
    let _ = block.update_tool_result("call-1", "Done!", ToolStatus::Completed, Some(&res));
    assert!(block.needs_tick());

    *fake_now.lock().unwrap() = completion_time + COMPLETED_TOOL_VISIBLE_DURATION / 2;
    let _ = block.update(Box::new(TickMsg::default()));
    assert!(block.needs_tick());

    *fake_now.lock().unwrap() =
        completion_time + COMPLETED_TOOL_VISIBLE_DURATION + COMPLETED_TOOL_FADE_DURATION / 2;
    let _ = block.update(Box::new(TickMsg::default()));
    assert!(block.needs_tick());

    *fake_now.lock().unwrap() =
        completion_time + COMPLETED_TOOL_VISIBLE_DURATION + COMPLETED_TOOL_FADE_DURATION + Duration::from_secs(1);
    let _ = block.update(Box::new(TickMsg::default()));
    assert!(!block.needs_tick());
}
