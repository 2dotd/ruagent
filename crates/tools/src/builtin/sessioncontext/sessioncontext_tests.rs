//! Port of `pkg/tools/builtin/sessioncontext/sessioncontext_test.go`.

use chrono::TimeZone;
use ruagent_core::chat::{MessagePart, MessagePartType};
use ruagent_core::tools::{FunctionCall, ToolCall};

use super::*;

fn user_msg(content: &str) -> Message {
    Message {
        role: MessageRole::User,
        content: content.into(),
        ..Default::default()
    }
}

fn assistant_msg(content: &str) -> Message {
    Message {
        role: MessageRole::Assistant,
        content: content.into(),
        ..Default::default()
    }
}

fn header(id: &str) -> Header {
    Header {
        id: id.into(),
        ..Default::default()
    }
}

/// Go `TestToolsMetadata`.
#[tokio::test]
async fn test_tools_metadata() {
    let defs = SessionContextToolSet::new()
        .tools(&Context::background())
        .await
        .unwrap();
    let mut names: Vec<_> = defs.iter().map(|d| d.name.clone()).collect();
    for d in &defs {
        assert_eq!(
            d.annotations.read_only_hint,
            Some(true),
            "{} should be read-only",
            d.name
        );
        // The runtime owns the handlers.
        assert!(d.handler.is_none(), "{}", d.name);
        assert_eq!(d.runtime_handler, d.name);
    }
    names.sort();
    assert_eq!(names, [TOOL_NAME_LIST_SESSIONS, TOOL_NAME_READ_SESSION]);
}

/// Go `TestInstructionsMentionBothTools`.
#[test]
fn test_instructions_mention_both_tools() {
    let instr = SessionContextToolSet.instructions();
    assert!(instr.contains(TOOL_NAME_LIST_SESSIONS));
    assert!(instr.contains(TOOL_NAME_READ_SESSION));
}

/// Go `TestClampLimit`.
#[test]
fn test_clamp_limit() {
    assert_eq!(clamp_limit(0), DEFAULT_LIST_LIMIT);
    assert_eq!(clamp_limit(-5), DEFAULT_LIST_LIMIT);
    assert_eq!(clamp_limit(7), 7);
    assert_eq!(clamp_limit(MAX_LIST_LIMIT + 1), MAX_LIST_LIMIT);
    assert_eq!(clamp_limit(10_000), MAX_LIST_LIMIT);
}

/// Go `TestRenderTranscriptHeaderAndBody`.
#[test]
fn test_render_transcript_header_and_body() {
    let created = chrono::Utc
        .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
        .unwrap()
        .fixed_offset();
    let out = render_transcript(
        &Header {
            id: "abc123".into(),
            title: "Investigate flaky test".into(),
            created_at: Some(created),
            num_messages: 2,
        },
        &[
            user_msg("why does TestFoo flake?"),
            assistant_msg("it depends on wall-clock time"),
        ],
        0,
    );

    assert!(out.contains("# Session abc123 — Investigate flaky test"));
    assert!(out.contains("Created: 2026-01-02T03:04:05Z"));
    assert!(out.contains("Messages: 2"));
    assert!(out.contains("## user"));
    assert!(out.contains("why does TestFoo flake?"));
    assert!(out.contains("## assistant"));
    assert!(out.contains("it depends on wall-clock time"));
    assert!(!out.contains("omitted"));
}

/// Go `TestRenderTranscriptUntitled`.
#[test]
fn test_render_transcript_untitled() {
    let out = render_transcript(&header("x"), &[user_msg("hi")], 0);
    assert!(out.contains("# Session x — (untitled)"));
    // A zero CreatedAt is omitted rather than printing a year-1 timestamp.
    assert!(!out.contains("Created:"));
}

/// Go `TestRenderTranscriptRendersToolCalls`.
#[test]
fn test_render_transcript_renders_tool_calls() {
    let msg = Message {
        role: MessageRole::Assistant,
        tool_calls: vec![ToolCall {
            function: FunctionCall {
                name: "read_file".into(),
                arguments: r#"{"path":"main.go"}"#.into(),
            },
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = render_transcript(&header("x"), &[msg], 0);
    assert!(out.contains(r#"→ called tool `read_file` with {"path":"main.go"}"#));
}

/// Go `TestRenderTranscriptSkipsEmptyMessages`.
#[test]
fn test_render_transcript_skips_empty_messages() {
    let out = render_transcript(
        &header("x"),
        &[
            Message {
                role: MessageRole::Assistant,
                content: "   ".into(),
                ..Default::default()
            },
            user_msg("real content"),
        ],
        0,
    );
    // The whitespace-only assistant message produces no block.
    assert_eq!(out.matches("## ").count(), 1);
    assert!(out.contains("real content"));
}

/// Go `TestRenderTranscriptMultiContentFallback`.
#[test]
fn test_render_transcript_multi_content_fallback() {
    let part = |text: &str| MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.into(),
        image_url: None,
        file: None,
        document: None,
    };
    let msg = Message {
        role: MessageRole::User,
        multi_content: vec![part("part one"), part("part two")],
        ..Default::default()
    };
    let out = render_transcript(&header("x"), &[msg], 0);
    assert!(out.contains("part one"));
    assert!(out.contains("part two"));
}

/// Go `TestRenderTranscriptTruncatesOldestFirst`.
#[test]
fn test_render_transcript_truncates_oldest_first() {
    let msgs = [
        user_msg(&format!("OLDEST oldest oldest {}", "a".repeat(200))),
        assistant_msg(&format!("MIDDLE middle middle {}", "b".repeat(200))),
        user_msg(&format!("NEWEST newest newest {}", "c".repeat(200))),
    ];
    // Budget large enough for the header + roughly one message block.
    let out = render_transcript(
        &Header {
            id: "x".into(),
            num_messages: msgs.len() as i64,
            ..Default::default()
        },
        &msgs,
        350,
    );

    assert!(out.contains("omitted"));
    assert!(
        out.contains("NEWEST"),
        "the most recent message must be kept"
    );
    assert!(
        !out.contains("OLDEST"),
        "the oldest message must be dropped first"
    );
    assert!(out.len() <= 400, "output should respect the char budget");
}

/// Go `TestRenderTranscriptKeepsAtLeastOneBlock`.
#[test]
fn test_render_transcript_keeps_at_least_one_block() {
    // Even with an impossibly small budget, the single newest block is kept so
    // read_session never returns a header with no conversation.
    let out = render_transcript(
        &Header {
            id: "x".into(),
            num_messages: 1,
            ..Default::default()
        },
        &[user_msg(&format!("the only message {}", "z".repeat(500)))],
        10,
    );
    assert!(out.contains("the only message"));
}

/// Rust-only: tool results render under their own heading, tool calls with
/// no name or arguments still show, and a message with no blocks renders the
/// header alone.
#[test]
fn test_render_transcript_tool_result_and_unnamed_call() {
    let out = render_transcript(
        &header("x"),
        &[
            Message {
                role: MessageRole::Tool,
                content: "42".into(),
                ..Default::default()
            },
            Message {
                role: MessageRole::Assistant,
                tool_calls: vec![ToolCall::default()],
                ..Default::default()
            },
        ],
        0,
    );
    assert!(out.contains("## tool result\n42"));
    assert!(out.contains("→ called tool `(unknown)`\n"));

    let empty = render_transcript(&header("x"), &[], 0);
    assert_eq!(empty, "# Session x — (untitled)\nMessages: 0\n");
}
