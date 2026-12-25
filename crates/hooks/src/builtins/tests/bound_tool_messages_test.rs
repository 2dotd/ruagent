//! Port of `bound_tool_messages_test.go`. Go's `BoundToolMessages` returns
//! the input slice when nothing changed; the Rust port returns `None`, so
//! [`bound`] restores the Go shape for the assertions.

use ruagent_core::chat::{Message, MessageImageUrl, MessagePart, MessagePartType, MessageRole};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::builtins::{bound_tool_messages, bound_tool_result};

const LIMIT: usize = 50 * 1024;

fn bound(msgs: &[Message]) -> Vec<Message> {
    bound_tool_messages(msgs).unwrap_or_else(|| msgs.to_vec())
}

fn call_with(id: &str, name: &str, category: &str) -> Message {
    Message {
        role: MessageRole::Assistant,
        tool_calls: vec![ToolCall {
            id: id.into(),
            function: FunctionCall {
                name: name.into(),
                ..Default::default()
            },
            ..Default::default()
        }],
        tool_definitions: vec![Tool {
            name: name.into(),
            category: category.into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn part(kind: MessagePartType, text: &str, image_url: Option<MessageImageUrl>) -> MessagePart {
    MessagePart {
        kind: Some(kind),
        text: text.into(),
        image_url,
        file: None,
        document: None,
    }
}

#[test]
fn bound_tool_result_allow_list() {
    for category in [
        "filesystem",
        "shell",
        "mcp",
        "a2a",
        "background_jobs",
        "memory",
        "fetch",
        "skills",
        "",
        "custom",
    ] {
        let payload = "世".repeat(LIMIT);
        let got = bound_tool_result(category, "test", &payload, "Output could not be saved.");
        match category {
            "filesystem" | "shell" | "mcp" | "a2a" | "background_jobs" => {
                assert!(got.len() <= LIMIT, "{category}: {}", got.len());
                assert!(got.contains("Output could not be saved"), "{category}");
                assert_eq!(
                    got,
                    bound_tool_result(category, "test", &got, "Output could not be saved."),
                    "{category}"
                );
            }
            _ => assert_eq!(payload, got, "{category}"),
        }
    }
}

#[test]
fn bound_tool_messages_preserves_history_and_pairing() {
    let payload = "世".repeat(LIMIT);
    let media = MessageImageUrl {
        url: "data:image/png;base64,aGVsbG8=".into(),
        detail: None,
    };
    let msgs = vec![
        Message::user(payload.clone()),
        call_with("call", "logs", "background_jobs"),
        Message {
            role: MessageRole::Tool,
            tool_call_id: "call".into(),
            is_error: true,
            content: payload.clone(),
            multi_content: vec![
                part(MessagePartType::Text, &payload, None),
                part(MessagePartType::ImageUrl, "", Some(media.clone())),
            ],
            ..Default::default()
        },
        Message::tool_result("unknown", payload.clone(), false),
    ];
    let got = bound(&msgs);
    assert_eq!(got.len(), msgs.len());
    assert_eq!(msgs[0], got[0]);
    assert_eq!(msgs[1], got[1]);
    assert_eq!(msgs[3], got[3]);
    assert_eq!(got[2].tool_call_id, "call");
    assert!(got[2].is_error);
    assert!(got[2].content.len() <= LIMIT);
    assert_eq!(got[2].content, got[2].multi_content[0].text);
    assert_eq!(got[2].multi_content[1].image_url.as_ref(), Some(&media));
    assert_eq!(msgs[2].content, payload);
    assert_eq!(msgs[2].multi_content[0].text, payload);
    assert_eq!(got, bound(&got));
}

#[test]
fn bound_tool_messages_requires_matching_saved_definition() {
    for category in ["", "memory", "custom"] {
        let msgs = vec![
            call_with("call", "shell", category),
            Message::tool_result("call", "x".repeat(100_000), false),
        ];
        assert_eq!(msgs, bound(&msgs), "{category}");
    }
}

#[test]
fn bound_tool_messages_read_file_head_and_empty_id() {
    let payload = format!("important beginning\n{}discarded tail", "x".repeat(100_000));
    for id in ["call", ""] {
        let msgs = vec![
            call_with(id, "read_file", "filesystem"),
            Message::tool_result(id, payload.clone(), false),
        ];
        let got = bound(&msgs);
        if id.is_empty() {
            assert_eq!(msgs, got);
            continue;
        }
        assert!(got[1].content.contains("important beginning"));
        assert!(!got[1].content.contains("discarded tail"));
        assert!(got[1].content.len() <= LIMIT);
    }
}

#[test]
fn bound_tool_result_boundaries() {
    for size in [0, LIMIT - 1, LIMIT, LIMIT + 1] {
        let payload = "x".repeat(size);
        let got = bound_tool_result("shell", "shell", &payload, "Not saved.");
        assert!(got.len() <= LIMIT, "{size}");
        if size <= LIMIT {
            assert_eq!(payload, got, "{size}");
        } else {
            assert!(got.contains("Not saved."), "{size}");
        }
    }
}
