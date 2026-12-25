//! Port of `oaistream/messages_test.go`.

use super::*;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{ImageUrlDetail, MessageImageUrl};
use ruagent_core::tools::{FunctionCall, ToolCall};
use serde_json::{json, Value};

fn caps() -> ModelCapabilities {
    crate::modelinfo::caps_with(true, true, true, false)
}

fn text(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn image(url: &str, detail: Option<ImageUrlDetail>) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: url.into(),
            detail,
        }),
        file: None,
        document: None,
    }
}

fn msg(role: MessageRole) -> Message {
    Message {
        role,
        ..Default::default()
    }
}

fn tool_calls(ids: &[&str]) -> Message {
    Message {
        role: MessageRole::Assistant,
        tool_calls: ids
            .iter()
            .map(|id| ToolCall {
                id: (*id).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap()
}

#[test]
fn test_convert_multi_content() {
    let no_url = MessagePart {
        image_url: None,
        ..image("", None)
    };
    for (name, parts, want) in [
        ("empty", vec![], 0),
        ("text only", vec![text("Hello"), text("World")], 2),
        (
            "with image",
            vec![
                text("Check this out"),
                image("http://example.com/img.png", None),
            ],
            2,
        ),
        ("image with nil URL produces no part", vec![no_url], 0),
        (
            "whitespace-only text part forwarded as-is",
            vec![text("   "), text("hello")],
            2,
        ),
    ] {
        assert_eq!(convert_multi_content(&parts, &caps()).len(), want, "{name}");
    }
}

#[test]
fn test_convert_messages() {
    let with = |role, content: &str| Message {
        content: content.into(),
        ..msg(role)
    };
    let reasoning = |r: &str| Message {
        reasoning_content: r.into(),
        ..msg(MessageRole::Assistant)
    };
    let cases: Vec<(&str, Vec<Message>, usize)> = vec![
        ("empty", vec![], 0),
        (
            "system message",
            vec![with(MessageRole::System, "You are helpful")],
            1,
        ),
        ("user message", vec![with(MessageRole::User, "Hello")], 1),
        (
            "assistant message",
            vec![with(MessageRole::Assistant, "Hi there!")],
            1,
        ),
        (
            "skip empty assistant message",
            vec![with(MessageRole::Assistant, "   ")],
            0,
        ),
        (
            "assistant with tool calls not skipped",
            vec![tool_calls(&["1"])],
            1,
        ),
        (
            "reasoning-only assistant message not skipped",
            vec![reasoning("thinking")],
            1,
        ),
        (
            "whitespace-only reasoning assistant message skipped",
            vec![reasoning("   ")],
            0,
        ),
        (
            "tool message",
            vec![Message::tool_result("call_123", "Result", false)],
            1,
        ),
        (
            "full conversation",
            vec![
                with(MessageRole::System, "You are helpful"),
                with(MessageRole::User, "Hello"),
                with(MessageRole::Assistant, "Hi!"),
            ],
            3,
        ),
    ];
    for (name, messages, want) in cases {
        assert_eq!(convert_messages(&messages, &caps()).len(), want, "{name}");
    }
}

#[test]
fn test_merge_consecutive_messages() {
    for (name, input, want) in [
        ("empty", vec![], 0),
        ("single message", vec![ChatMessage::system("Hello")], 1),
        (
            "two consecutive system messages",
            vec![
                ChatMessage::system("You are helpful"),
                ChatMessage::system("Be concise"),
            ],
            1,
        ),
        (
            "two consecutive user messages",
            vec![ChatMessage::user("Hello"), ChatMessage::user("World")],
            1,
        ),
        (
            "alternating roles",
            vec![
                ChatMessage::system("System"),
                ChatMessage::user("User"),
                ChatMessage::user("User2"),
            ],
            2,
        ),
        (
            "no merging needed",
            vec![ChatMessage::system("System"), ChatMessage::user("User")],
            2,
        ),
    ] {
        assert_eq!(merge_consecutive_messages(&input).len(), want, "{name}");
    }
}

fn part_texts(m: &ChatMessage) -> Vec<String> {
    match m {
        ChatMessage::System {
            content: Content::Parts(p),
        }
        | ChatMessage::User {
            content: Content::Parts(p),
        } => p
            .iter()
            .filter_map(|x| match x {
                ContentPart::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

#[test]
fn test_merge_mixed_content_preserves_order() {
    for role in ["user", "system"] {
        let mk = |c: Content| {
            if role == "user" {
                ChatMessage::user(c)
            } else {
                ChatMessage::system(c)
            }
        };
        let input = vec![
            mk("before".into()),
            mk(vec![ContentPart::text("part one")].into()),
            mk("between".into()),
            mk(vec![ContentPart::text("part two")].into()),
            mk("after".into()),
        ];
        let merged = merge_consecutive_messages(&input);
        assert_eq!(merged.len(), 1);
        assert_eq!(
            part_texts(&merged[0]),
            ["before", "part one", "between", "part two", "after"],
            "{role}"
        );
    }
}

#[test]
fn test_merge_consecutive_messages_exact_content() {
    let merged = merge_consecutive_messages(&[
        ChatMessage::system("first system"),
        ChatMessage::system("second system"),
        ChatMessage::user("first user"),
        ChatMessage::user("second user"),
    ]);
    assert_eq!(
        merged,
        vec![
            ChatMessage::system("first system\nsecond system"),
            ChatMessage::user("first user\nsecond user"),
        ]
    );
}

#[test]
fn test_merge_keeps_assistant_and_tool_turns() {
    let assistant = ChatMessage::Assistant(AssistantMessage {
        content: Some("calling tools".into()),
        tool_calls: vec![ToolCallParam {
            id: "call-a".into(),
            kind: "function",
            function: FunctionCallParam {
                name: "read_file".into(),
                arguments: r#"{"path":"a"}"#.into(),
            },
        }],
        ..Default::default()
    });
    let tool = |id: &str, c: &str| ChatMessage::Tool {
        content: c.into(),
        tool_call_id: id.into(),
    };
    let input = vec![
        assistant,
        tool("call-a", "result a"),
        tool("call-b", "result b"),
    ];
    assert_eq!(merge_consecutive_messages(&input), input);
}

#[test]
fn test_merge_does_not_hoist_late_system() {
    let input = vec![
        ChatMessage::system("leading"),
        ChatMessage::user("question"),
        ChatMessage::system("late"),
        ChatMessage::user("follow-up"),
    ];
    assert_eq!(merge_consecutive_messages(&input), input);
}

#[test]
fn test_merge_preserves_multimodal_order() {
    let url = "https://example.com/image.png";
    let merged = merge_consecutive_messages(&[
        ChatMessage::user(vec![
            ContentPart::text("before"),
            ContentPart::image(url, "high"),
        ]),
        ChatMessage::user("after"),
    ]);
    assert_eq!(
        merged,
        vec![ChatMessage::user(vec![
            ContentPart::text("before"),
            ContentPart::image(url, "high"),
            ContentPart::text("after"),
        ])]
    );
}

#[test]
fn test_merge_idempotent_and_does_not_mutate_input() {
    let input = vec![
        ChatMessage::system("system a"),
        ChatMessage::system("system b"),
        ChatMessage::user(vec![
            ContentPart::text("look"),
            ContentPart::image("https://example.com/i.png", ""),
        ]),
        ChatMessage::user("thanks"),
    ];
    let before = input.clone();
    let once = merge_consecutive_messages(&input);
    assert_eq!(merge_consecutive_messages(&once), once);
    assert_eq!(input, before);
}

#[test]
fn test_convert_tool_images_as_attachments() {
    let url = "data:image/png;base64,AQID";
    let nil_url = MessagePart {
        image_url: None,
        ..image("", None)
    };
    for (name, part, want) in [
        ("image URL", image(url, None), Some(url)),
        ("nil image URL", nil_url, None),
    ] {
        let messages = vec![
            tool_calls(&["A", "B"]),
            Message {
                tool_call_id: "A".into(),
                multi_content: vec![text("Read image file"), part],
                ..msg(MessageRole::Tool)
            },
            Message::tool_result("B", "Done", false),
        ];
        let result = convert_messages(
            &messages,
            &crate::modelinfo::caps_with(true, true, false, false),
        );
        match want {
            None => assert_eq!(result.len(), 3, "{name}"),
            Some(url) => {
                assert_eq!(result.len(), 4, "{name}");
                let j = to_json(&result[3]);
                assert!(j["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("tool_call_id=A"));
                assert_eq!(j["content"][1]["image_url"]["url"], url);
            }
        }
        assert_eq!(
            to_json(&result[1]),
            json!({"role":"tool","tool_call_id":"A","content":[{"type":"text","text":"Read image file"}]}),
            "{name}"
        );
        assert_eq!(to_json(&result[2])["tool_call_id"], "B");
    }
}

#[test]
fn test_tool_attachments_follow_complete_results() {
    let url = "data:image/png;base64,AQID";
    let assistant = tool_calls(&["A", "B"]);
    let image_msg = |id: &str| Message {
        tool_call_id: id.into(),
        multi_content: vec![
            text(&format!("read {id}")),
            image(url, Some(ImageUrlDetail::High)),
        ],
        ..msg(MessageRole::Tool)
    };
    let failure = Message::tool_result("A", "read failed", true);
    let user = Message::user("continue");
    let empty_assistant = Message::assistant(" \n");
    type Case<'a> = (&'a str, Vec<Message>, Vec<&'a str>, Vec<&'a str>);
    let cases: Vec<Case> = vec![
        (
            "reverse completion",
            vec![assistant.clone(), image_msg("B"), image_msg("A")],
            vec!["assistant", "tool", "tool", "user", "user"],
            vec!["B", "A"],
        ),
        (
            "tool error",
            vec![assistant.clone(), image_msg("B"), failure.clone()],
            vec!["assistant", "tool", "tool", "user"],
            vec!["B"],
        ),
        (
            "empty assistant",
            vec![
                assistant.clone(),
                image_msg("B"),
                empty_assistant,
                image_msg("A"),
            ],
            vec!["assistant", "tool", "tool", "user", "user"],
            vec!["B", "A"],
        ),
        (
            "following user",
            vec![assistant.clone(), image_msg("B"), failure.clone(), user],
            vec!["assistant", "tool", "tool", "user", "user"],
            vec!["B"],
        ),
        (
            "consecutive batches",
            vec![
                assistant.clone(),
                failure.clone(),
                image_msg("B"),
                assistant.clone(),
                image_msg("A"),
                image_msg("B"),
            ],
            vec![
                "assistant",
                "tool",
                "tool",
                "user",
                "assistant",
                "tool",
                "tool",
                "user",
                "user",
            ],
            vec!["B", "A", "B"],
        ),
        (
            "missing result is not invented",
            vec![assistant.clone(), image_msg("A")],
            vec!["assistant", "tool", "user"],
            vec!["A"],
        ),
    ];
    for (name, messages, want_roles, want_origins) in cases {
        let before = messages.clone();
        let converted = convert_messages(&messages, &caps());
        let mut roles = vec![];
        let mut origins = vec![];
        let mut calls = vec![];
        for m in &converted {
            roles.push(m.role());
            let j = to_json(m);
            if let ChatMessage::Tool { tool_call_id, .. } = m {
                calls.push(tool_call_id.clone());
                assert!(
                    !j.to_string().contains("data:"),
                    "{name}: tool text has no data URI"
                );
            }
            if let ChatMessage::User {
                content: Content::Parts(p),
            } = m
            {
                assert_eq!(p.len(), 2, "{name}");
                let id = want_origins[origins.len()];
                assert!(j["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("tool_call_id={id}")));
                assert_eq!(j["content"][1]["image_url"]["url"], url);
                assert_eq!(j["content"][1]["image_url"]["detail"], "high");
                origins.push(id);
            }
        }
        assert_eq!(roles, want_roles, "{name}");
        assert_eq!(origins, want_origins, "{name}");
        let expected_calls: Vec<String> = messages
            .iter()
            .filter(|m| m.role == MessageRole::Tool)
            .map(|m| m.tool_call_id.clone())
            .collect();
        assert_eq!(calls, expected_calls, "{name}");
        assert_eq!(messages, before, "{name}: input not mutated");
    }
}

#[test]
fn test_convert_messages_reasoning_content_wire_format() {
    let a = |content: &str, reasoning: &str| Message {
        content: content.into(),
        reasoning_content: reasoning.into(),
        ..msg(MessageRole::Assistant)
    };
    let with_tools = Message {
        reasoning_content: "I should call the weather tool".into(),
        tool_calls: vec![ToolCall {
            id: "call_1".into(),
            function: FunctionCall {
                name: "weather".into(),
                arguments: r#"{"city":"Paris"}"#.into(),
            },
            ..Default::default()
        }],
        ..msg(MessageRole::Assistant)
    };
    let multi = Message {
        multi_content: vec![text("answer")],
        reasoning_content: "reasoning".into(),
        ..msg(MessageRole::Assistant)
    };
    let cases = vec![
        (
            "reasoning-only turn replays reasoning with empty content",
            a("", "the answer requires two steps"),
            json!({"role":"assistant","content":"","reasoning_content":"the answer requires two steps"}),
        ),
        (
            "reasoning alongside text",
            a("Paris.", "France's capital, from memory"),
            json!({"role":"assistant","content":"Paris.","reasoning_content":"France's capital, from memory"}),
        ),
        (
            "reasoning alongside tool calls",
            with_tools,
            json!({"role":"assistant","reasoning_content":"I should call the weather tool","tool_calls":[{"id":"call_1","type":"function","function":{"name":"weather","arguments":"{\"city\":\"Paris\"}"}}]}),
        ),
        (
            "no stored reasoning adds no extension",
            a("Hi there!", ""),
            json!({"role":"assistant","content":"Hi there!"}),
        ),
        (
            "whitespace-only reasoning is not replayed",
            a("Hi there!", "   "),
            json!({"role":"assistant","content":"Hi there!"}),
        ),
        (
            "reasoning is replayed on a multi-content turn",
            multi,
            json!({"role":"assistant","content":[{"type":"text","text":"answer"}],"reasoning_content":"reasoning"}),
        ),
    ];
    for (name, m, want) in cases {
        let result = convert_messages(&[m], &caps());
        assert_eq!(result.len(), 1, "{name}");
        assert_eq!(to_json(&result[0]), want, "{name}");
    }
}

#[test]
fn test_convert_messages_assistant_always_marshalable() {
    let messages = vec![
        Message {
            reasoning_content: "thinking".into(),
            ..msg(MessageRole::Assistant)
        },
        Message::assistant("text"),
        Message {
            multi_content: vec![image("http://example.com/i.png", None)],
            ..msg(MessageRole::Assistant)
        },
        tool_calls(&["call_1"]),
    ];
    let result = convert_messages(&messages, &caps());
    assert_eq!(result.len(), messages.len());
    for (i, m) in result.iter().enumerate() {
        let j = to_json(m);
        assert!(
            j.get("content").is_some() || j.get("tool_calls").is_some(),
            "message {i}: {j}"
        );
    }
}

#[test]
fn system_multi_content_keeps_only_text() {
    let m = Message {
        multi_content: vec![text("a"), image("http://x/i.png", None)],
        ..msg(MessageRole::System)
    };
    assert_eq!(
        to_json(&convert_messages(&[m], &caps())[0]),
        json!({"role":"system","content":[{"type":"text","text":"a"}]})
    );
}

#[test]
fn tool_multi_content_without_text_falls_back_to_content() {
    let m = Message {
        tool_call_id: "c".into(),
        content: "fallback".into(),
        multi_content: vec![image("http://x/i.png", Some(ImageUrlDetail::Low))],
        ..msg(MessageRole::Tool)
    };
    let out = convert_messages(&[m], &caps());
    assert_eq!(
        to_json(&out[0]),
        json!({"role":"tool","content":"fallback","tool_call_id":"c"})
    );
    assert_eq!(to_json(&out[1])["content"][1]["image_url"]["detail"], "low");
}

struct FakeDocs;
impl DocumentConverter for FakeDocs {
    fn convert(
        &self,
        doc: &ruagent_core::chat::Document,
        _mc: &ModelCapabilities,
    ) -> Vec<ContentPart> {
        vec![ContentPart::text(format!("doc:{}", doc.name))]
    }
}

#[test]
fn document_converter_seam_is_used_for_user_and_tool_parts() {
    let doc = MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(ruagent_core::chat::Document {
            name: "a.pdf".into(),
            ..Default::default()
        }),
    };
    let user = Message {
        multi_content: vec![text("see"), doc.clone()],
        ..msg(MessageRole::User)
    };
    let tool = Message {
        tool_call_id: "t".into(),
        multi_content: vec![text("r"), doc.clone()],
        ..msg(MessageRole::Tool)
    };
    let out = convert_messages_full(
        &[tool_calls(&["t"]), tool, user.clone()],
        &caps(),
        &FakeDocs,
        None,
    );
    assert_eq!(out.len(), 4);
    assert_eq!(to_json(&out[2])["content"][1]["text"], "doc:a.pdf");
    assert_eq!(to_json(&out[3])["content"][1]["text"], "doc:a.pdf");
    // Default drops documents.
    assert_eq!(
        to_json(&convert_messages(&[user], &caps())[0])["content"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn test_merge_consecutive_messages_part_metadata_is_a_barrier() {
    let mut part = ContentPart::text("first");
    part.mark_breakpoint();
    let with_metadata = ChatMessage::user(vec![part]);
    let plain = ChatMessage::user("second");
    let merged = merge_consecutive_messages(&[with_metadata.clone(), plain.clone()]);
    assert_eq!(merged, vec![with_metadata, plain]);
}
