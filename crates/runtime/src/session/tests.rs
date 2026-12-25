//! Ports of `pkg/session/{session,truncate,add_message_tool_result_cap,
//! get_messages_tool_truncation,last_message_content}_test.go`.

use super::*;
use crate::agent::Agent;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{MessageImageUrl, MessagePart};

fn cm(role: MessageRole, content: &str) -> ChatMessage {
    ChatMessage::new(role, content)
}

fn with_calls(ids: &[&str]) -> ChatMessage {
    ChatMessage {
        role: MessageRole::Assistant,
        tool_calls: ids
            .iter()
            .map(|i| ToolCall::function(*i, "shell", ""))
            .collect(),
        ..Default::default()
    }
}

fn add(s: &mut Session, m: ChatMessage) {
    s.add_message(Message::agent("", m));
}

fn bare_agent() -> std::sync::Arc<Agent> {
    Agent::new("", "")
}

#[test]
fn new_generates_v4_uuid() {
    let s = Session::new();
    let id = uuid::Uuid::parse_str(&s.id).unwrap();
    assert_eq!(id.get_version_num(), 4);
    assert_eq!(s.origin, "run");
    assert!(s.send_user_message);
}

#[test]
fn trim_messages_with_tool_calls_never_orphans() {
    let msgs = vec![
        cm(MessageRole::User, "first message"),
        with_calls(&["tool1"]),
        ChatMessage::tool_result("tool1", "tool result", false),
        cm(MessageRole::User, "second message"),
        with_calls(&["tool2"]),
        ChatMessage::tool_result("tool2", "tool result 2", false),
    ];
    let out = trim_messages(msgs, 3);
    let mut calls = HashSet::new();
    for m in &out {
        calls.extend(m.tool_calls.iter().map(|t| t.id.clone()));
        if m.role == MessageRole::Tool {
            assert!(calls.contains(&m.tool_call_id));
        }
    }
    assert_eq!(
        out.iter().filter(|m| m.role == MessageRole::User).count(),
        2,
        "user messages are protected"
    );
}

#[test]
fn get_messages_with_tool_calls_balanced() {
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::User, "test message"));
    add(&mut s, with_calls(&["test-tool"]));
    add(
        &mut s,
        ChatMessage::tool_result("test-tool", "tool result", false),
    );
    let msgs = s.get_messages(&bare_agent());
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[2].tool_call_id, "test-tool");
}

#[test]
fn get_messages_with_summary() {
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::User, "first message"));
    add(&mut s, cm(MessageRole::Assistant, "first response"));
    s.messages.push(Item::summary(
        "This is a summary of the conversation so far",
        0,
    ));
    add(&mut s, cm(MessageRole::User, "message after summary"));
    add(&mut s, cm(MessageRole::Assistant, "response after summary"));
    let msgs = s.get_messages(&bare_agent());
    let ua: Vec<_> = msgs
        .iter()
        .filter(|m| m.role != MessageRole::System)
        .collect();
    assert_eq!(ua.len(), 3);
    assert_eq!(
        ua[0].content,
        "Session Summary: This is a summary of the conversation so far"
    );
}

#[test]
fn last_summary_most_recent_wins() {
    let mut s = Session::new();
    assert_eq!(s.last_summary(), "");
    add(&mut s, cm(MessageRole::User, "hi"));
    s.messages.push(Item::summary("first summary", 0));
    add(&mut s, cm(MessageRole::User, "more"));
    s.messages.push(Item::summary("second summary", 0));
    assert_eq!(s.last_summary(), "second summary");
    let (msgs, summary) = s.get_messages_and_last_summary(&bare_agent(), &[]);
    assert_eq!(summary, "second summary");
    assert!(msgs
        .iter()
        .any(|m| m.role == MessageRole::User && m.content == summary_message_content(&summary)));
}

#[test]
fn get_messages_and_last_summary_empty() {
    let (msgs, summary) = Session::new().get_messages_and_last_summary(&bare_agent(), &[]);
    assert!(msgs.is_empty());
    assert!(summary.is_empty());
}

#[test]
fn get_messages_instructions_are_cache_controlled() {
    let msgs = Session::new().get_messages(&Agent::new("root", "instructions"));
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content, "instructions");
    assert!(msgs[0].cache_control);
}

#[test]
fn add_message_strips_cache_control() {
    let mut s = Session::new();
    s.add_message(Message {
        message: ChatMessage {
            cache_control: true,
            ..cm(MessageRole::User, "hello")
        },
        ..Default::default()
    });
    assert!(
        !s.messages[0]
            .message
            .as_ref()
            .unwrap()
            .message
            .cache_control
    );
    assert!(
        !s.messages[0]
            .message
            .as_ref()
            .unwrap()
            .message
            .message_id
            .is_empty(),
        "explicit prompt gets an id"
    );
}

#[test]
fn get_messages_cache_control_with_summary_and_extras() {
    let a = Agent::new("root", "instructions");
    let mut s = Session::new();
    s.messages.push(Item::summary("Test summary", 0));
    let extra = ChatMessage::system("Today's date: 2026-04-25");
    let msgs = s.get_messages_with_extras(&a, std::slice::from_ref(&extra));
    let checkpoints: Vec<_> = msgs
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == MessageRole::System && m.cache_control)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(checkpoints, vec![0, 1]);
    assert_eq!(msgs[1].content, extra.content);
    assert!(!extra.cache_control, "caller's message not mutated");
    assert!(!msgs[2].cache_control, "summary is not cache-controlled");
}

#[test]
fn get_last_user_messages() {
    let mut s = Session::new();
    assert!(s.get_last_user_messages(3).is_empty());
    for c in ["one", "  ", "two", "three"] {
        s.add_message(Message::user(c));
    }
    add(&mut s, cm(MessageRole::Assistant, "reply"));
    assert_eq!(s.get_last_user_messages(2), vec!["two", "three"]);
    assert_eq!(s.get_last_user_messages(10), vec!["one", "two", "three"]);
    assert!(s.get_last_user_messages(0).is_empty());
}

#[test]
fn message_unmarshal_agent_name_compat() {
    let cases = [
        (
            r#"{"agent_name":"new","message":{"role":"user","content":"x"}}"#,
            "new",
        ),
        (
            r#"{"agentName":"legacy","message":{"role":"user","content":"x"}}"#,
            "legacy",
        ),
        (
            r#"{"agent_name":"","agentName":"legacy","message":{"role":"user","content":"x"}}"#,
            "legacy",
        ),
        (
            r#"{"agent_name":"new","agentName":"legacy","message":{"role":"user","content":"x"}}"#,
            "new",
        ),
        (r#"{"message":{"role":"user","content":"x"}}"#, ""),
    ];
    for (raw, want) in cases {
        let m: Message = serde_json::from_str(raw).unwrap();
        assert_eq!(m.agent_name, want, "{raw}");
    }
    let v = serde_json::to_value(Message::agent("a", cm(MessageRole::User, "x"))).unwrap();
    assert_eq!(v["agent_name"], "a");
    assert!(v.get("agentName").is_none());
}

#[test]
fn sanitize_tool_calls_cases() {
    // no-op when all tool calls have results
    let msgs = vec![
        cm(MessageRole::User, "hi"),
        with_calls(&["tc1"]),
        ChatMessage::tool_result("tc1", "ok", false),
        cm(MessageRole::Assistant, "done"),
    ];
    assert_eq!(sanitize_tool_calls(msgs.clone()), msgs);

    // injects synthetic result
    let out = sanitize_tool_calls(vec![cm(MessageRole::User, "hi"), with_calls(&["tc1"])]);
    assert_eq!(out.len(), 3);
    assert_eq!(
        (
            out[2].role,
            out[2].tool_call_id.as_str(),
            out[2].is_error,
            out[2].content.as_str()
        ),
        (MessageRole::Tool, "tc1", true, "No result provided")
    );

    // partial results
    let out = sanitize_tool_calls(vec![
        cm(MessageRole::User, "hi"),
        with_calls(&["tc1", "tc2", "tc3"]),
        ChatMessage::tool_result("tc1", "file", false),
    ]);
    assert_eq!(out.len(), 5);
    assert!(!out[2].is_error);
    assert_eq!(
        (out[3].tool_call_id.as_str(), out[3].is_error),
        ("tc2", true)
    );
    assert_eq!(
        (out[4].tool_call_id.as_str(), out[4].is_error),
        ("tc3", true)
    );

    // no tool calls
    let plain = vec![
        cm(MessageRole::User, "hello"),
        cm(MessageRole::Assistant, "hi there"),
    ];
    assert_eq!(sanitize_tool_calls(plain.clone()), plain);

    // multiple assistant messages
    let out = sanitize_tool_calls(vec![
        cm(MessageRole::User, "hi"),
        with_calls(&["tc1"]),
        ChatMessage::tool_result("tc1", "ok", false),
        with_calls(&["tc2"]),
    ]);
    assert_eq!(out.len(), 5);
    assert_eq!(
        (out[4].tool_call_id.as_str(), out[4].is_error),
        ("tc2", true)
    );

    // flushes before next user
    let out = sanitize_tool_calls(vec![
        cm(MessageRole::User, "hi"),
        with_calls(&["tc1"]),
        cm(MessageRole::User, "never mind"),
        cm(MessageRole::Assistant, "ok"),
    ]);
    assert_eq!(out.len(), 5);
    assert_eq!(
        (out[2].tool_call_id.as_str(), out[2].is_error),
        ("tc1", true)
    );
    assert_eq!(out[3].role, MessageRole::User);

    // flushes before next assistant with tool calls
    let out = sanitize_tool_calls(vec![
        cm(MessageRole::User, "hi"),
        with_calls(&["tc1"]),
        with_calls(&["tc2"]),
        ChatMessage::tool_result("tc2", "ok", false),
    ]);
    assert_eq!(out.len(), 5);
    assert_eq!(
        (out[2].tool_call_id.as_str(), out[2].is_error),
        ("tc1", true)
    );
    assert_eq!(out[3].tool_calls[0].id, "tc2");
    assert!(!out[4].is_error);

    // empty
    assert!(sanitize_tool_calls(vec![]).is_empty());
}

#[test]
fn sanitize_drops_orphan_and_duplicate_results() {
    let out = sanitize_tool_calls(vec![
        ChatMessage::tool_result("ghost", "orphan at head", false),
        cm(MessageRole::User, "hi"),
        with_calls(&["a"]),
        ChatMessage::tool_result("a", "1", false),
        ChatMessage::tool_result("a", "dup", false),
        ChatMessage::tool_result("", "no id", false),
    ]);
    let tools: Vec<_> = out
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tools, vec!["1"]);
}

#[test]
fn get_messages_sanitizes_orphaned_tool_calls() {
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::User, "do something"));
    add(&mut s, with_calls(&["orphan1", "orphan2"]));
    let msgs = s.get_messages(&bare_agent());
    let results: HashSet<_> = msgs
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.tool_call_id.clone())
        .collect();
    assert!(results.contains("orphan1") && results.contains("orphan2"));
}

#[test]
fn transfer_task_prompt_excludes_parents() {
    let librarian = Agent::builder("librarian", "")
        .with_description("Library agent")
        .build();
    let root = Agent::builder("root", "You are the root agent")
        .with_description("Root agent")
        .with_sub_agents([librarian])
        .build();
    let _planner = Agent::builder("planner", "")
        .with_description("Planner agent")
        .with_sub_agents([root.clone()])
        .build();
    assert_eq!(root.parents()[0].name(), "planner");
    let msgs = Session::new().get_messages(&root);
    let sub = msgs
        .iter()
        .find(|m| m.role == MessageRole::System && m.content.contains("transfer_task"))
        .expect("sub-agent prompt");
    assert!(sub.content.contains("librarian"));
    assert!(!sub.content.contains("planner"));
}

#[test]
fn handoff_prompt_lists_handoffs() {
    let other = Agent::builder("other", "")
        .with_description("Other")
        .build();
    let root = Agent::builder("root", "").with_handoffs([other]).build();
    let msgs = Session::new().get_messages(&root);
    assert!(msgs[0].content.contains("The valid agent IDs are: other."));
}

#[test]
fn normalize_message_content_table() {
    let img = MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: "data:image/png;base64,AAAA".into(),
            detail: None,
        }),
        file: None,
        document: None,
    };
    let text = |t: &str| MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    };
    let multi = |parts: Vec<MessagePart>| ChatMessage {
        role: MessageRole::User,
        multi_content: parts,
        ..Default::default()
    };
    let tool_call_assistant = ChatMessage {
        role: MessageRole::Assistant,
        tool_calls: vec![ToolCall::function("tc1", "", "")],
        ..Default::default()
    };
    let cases: Vec<(&str, Vec<ChatMessage>, Vec<ChatMessage>)> = vec![
        ("empty input", vec![], vec![]),
        (
            "whitespace-only user dropped",
            vec![cm(MessageRole::User, "   \n\t  ")],
            vec![],
        ),
        (
            "whitespace-only system dropped",
            vec![cm(MessageRole::System, "  ")],
            vec![],
        ),
        (
            "whitespace-only assistant dropped",
            vec![cm(MessageRole::Assistant, "\t\n")],
            vec![],
        ),
        (
            "assistant with tool calls kept",
            vec![tool_call_assistant.clone()],
            vec![tool_call_assistant],
        ),
        (
            "tool result always forwarded",
            vec![ChatMessage::tool_result("t1", "   ", false)],
            vec![ChatMessage::tool_result("t1", "   ", false)],
        ),
        (
            "non-empty preserved verbatim",
            vec![cm(MessageRole::User, "  hello  ")],
            vec![cm(MessageRole::User, "  hello  ")],
        ),
        (
            "whitespace text part stripped",
            vec![multi(vec![text("   "), img.clone()])],
            vec![multi(vec![img.clone()])],
        ),
        (
            "all-whitespace parts dropped",
            vec![multi(vec![text("   "), text("\t")])],
            vec![],
        ),
        (
            "image-only preserved",
            vec![multi(vec![img.clone()])],
            vec![multi(vec![img.clone()])],
        ),
        (
            "mix",
            vec![
                cm(MessageRole::System, "be helpful"),
                cm(MessageRole::User, "  "),
                cm(MessageRole::User, "hello"),
                ChatMessage::tool_result("t1", "", false),
            ],
            vec![
                cm(MessageRole::System, "be helpful"),
                cm(MessageRole::User, "hello"),
                ChatMessage::tool_result("t1", "", false),
            ],
        ),
    ];
    for (name, input, want) in cases {
        assert_eq!(normalize_message_content(input), want, "{name}");
    }
}

fn item(role: MessageRole, content: &str) -> Item {
    Item::message(Message {
        message: cm(role, content),
        ..Default::default()
    })
}

#[test]
fn compaction_input_cases() {
    let (m, i, n) = Session::new().compaction_input();
    assert!(m.is_empty() && i.is_empty() && n == 0);

    let s = Session::new().with_messages(vec![
        item(MessageRole::System, "sys"),
        item(MessageRole::User, "u1"),
        item(MessageRole::Assistant, "a1"),
        item(MessageRole::System, "sys2"),
        item(MessageRole::User, "u2"),
    ]);
    let (m, i, n) = s.compaction_input();
    assert_eq!(i, vec![1, 2, 4]);
    assert_eq!(
        m.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
        vec!["u1", "a1", "u2"]
    );
    assert_eq!(n, 5);

    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "u0"),
        item(MessageRole::Assistant, "a0"),
        item(MessageRole::User, "u1-kept"),
        item(MessageRole::Assistant, "a1-kept"),
        Item::summary("prior summary", 2),
        item(MessageRole::User, "u2"),
        item(MessageRole::Assistant, "a2"),
    ]);
    let (m, i, n) = s.compaction_input();
    assert_eq!(m.len(), 5);
    assert!(m[0].content.contains("Session Summary: prior summary"));
    assert_eq!(i, vec![4, 2, 3, 5, 6]);
    assert_eq!(n, 7);

    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "old"),
        item(MessageRole::Assistant, "old-reply"),
        Item::summary("prior summary", 0),
        item(MessageRole::User, "new"),
        item(MessageRole::Assistant, "new-reply"),
    ]);
    let (_, i, n) = s.compaction_input();
    assert_eq!(i, vec![2, 3, 4]);
    assert_eq!(n, 5);

    let s = Session::new().with_messages(vec![Item::message(Message {
        message: ChatMessage {
            cost: 1.5,
            cache_control: true,
            ..cm(MessageRole::User, "hello")
        },
        ..Default::default()
    })]);
    let (mut m, _, _) = s.compaction_input();
    assert_eq!(
        (m[0].cost, m[0].cache_control),
        (0.0, false),
        "per-request bookkeeping cleared on the copy"
    );
    m[0].content = "mutated".into();
    let stored = &s.messages[0].message.as_ref().unwrap().message;
    assert_eq!(
        (stored.cost, stored.cache_control, stored.content.as_str()),
        (1.5, true, "hello")
    );
}

fn cost_item(c: f64) -> Item {
    Item::message(Message {
        message: ChatMessage {
            role: MessageRole::Assistant,
            cost: c,
            ..Default::default()
        },
        ..Default::default()
    })
}

#[test]
fn embedded_sub_session_cost() {
    let mut s = Session::new();
    s.messages.push(cost_item(0.10));
    let mut embedded = Session::new().with_parent_id(s.id.clone());
    embedded.messages.push(cost_item(0.05));
    let mut nested = Session::new().with_parent_id(embedded.id.clone());
    nested.messages.push(cost_item(0.01));
    embedded.messages.push(Item::sub_session(nested));
    s.messages.push(Item::sub_session(embedded));
    let mut live = Session::new().with_parent_id(s.id.clone());
    live.messages.push(cost_item(0.02));
    s.add_live_sub_session(live);
    assert!((s.embedded_sub_session_cost() - 0.06).abs() < 1e-9);
    assert!((s.own_cost() - 0.10).abs() < 1e-9);
    assert!((s.total_cost() - 0.18).abs() < 1e-9);
}

#[test]
fn get_all_errors_in_item_order() {
    let mut s = Session::new().with_user_message("hi");
    s.add_error(Error {
        message: "first failure".into(),
        code: "model_error".into(),
        agent_name: "root".into(),
        ..Default::default()
    });
    let mut sub = Session::new().with_parent_id(s.id.clone());
    sub.add_error(Error {
        message: "sub failure".into(),
        code: "tool_failed".into(),
        ..Default::default()
    });
    s.add_sub_session(sub);
    s.add_error(Error {
        message: "second failure".into(),
        code: "context_exceeded".into(),
        ..Default::default()
    });
    let errs = s.get_all_errors();
    assert_eq!(
        errs.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
        vec!["first failure", "sub failure", "second failure"]
    );
    assert_eq!(errs[2].code, "context_exceeded");
    assert!(s
        .get_all_messages()
        .iter()
        .all(|m| !m.message.content.contains("failure")));
}

#[test]
fn usage_only_does_not_consume_history_limit() {
    let s = Session::new().with_messages(vec![
        Item::message(Message::user("question")),
        item(MessageRole::Assistant, "answer"),
        Item::message(Message {
            message: ChatMessage {
                role: MessageRole::Assistant,
                usage: Some(Usage {
                    input_tokens: 10,
                    ..Default::default()
                }),
                cost: 0.01,
                ..Default::default()
            },
            ..Default::default()
        }),
    ]);
    let a = Agent::builder("root", "").with_num_history_items(2).build();
    let conv: Vec<_> = s
        .get_messages(&a)
        .into_iter()
        .filter(|m| m.role != MessageRole::System)
        .collect();
    assert_eq!(
        conv.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
        vec!["question", "answer"]
    );
    assert!((s.total_cost() - 0.01).abs() < 1e-9);
}

#[test]
fn approximate_tokens_table() {
    for (s, want) in [
        ("", 0),
        ("abc", 0),
        ("abcd", 1),
        ("abcdefgh", 2),
        ("abcdefg", 1),
    ] {
        assert_eq!(approximate_tokens(s), want, "{s:?}");
    }
    assert_eq!(approximate_tokens(&"x".repeat(4000)), 1000);
}

#[test]
fn truncate_old_tool_content_cases() {
    let msgs = vec![
        cm(MessageRole::User, "hello"),
        with_calls(&["1"]),
        ChatMessage::tool_result("1", "result", false),
    ];
    assert_eq!(truncate_old_tool_content(msgs, 1000)[2].content, "result");

    let msgs = vec![
        cm(MessageRole::User, "first"),
        with_calls(&["old"]),
        ChatMessage::tool_result("old", "b".repeat(400), false),
        cm(MessageRole::User, "second"),
        with_calls(&["new"]),
        ChatMessage::tool_result("new", "d".repeat(200), false),
    ];
    let out = truncate_old_tool_content(msgs, 60);
    assert_eq!(out[2].content, TOOL_CONTENT_PLACEHOLDER);
    assert_eq!(out[5].content, "d".repeat(200));
}

#[test]
fn get_messages_max_old_tool_call_tokens() {
    let build = |max: i32| {
        let mut s = Session::new().with_max_old_tool_call_tokens(max);
        add(&mut s, cm(MessageRole::User, "q"));
        add(&mut s, with_calls(&["a"]));
        add(
            &mut s,
            ChatMessage::tool_result("a", "x".repeat(4000), false),
        );
        add(&mut s, with_calls(&["b"]));
        add(&mut s, ChatMessage::tool_result("b", "y".repeat(40), false));
        s.get_messages(&bare_agent())
    };
    assert_eq!(build(0)[2].content.len(), 4000, "default does not truncate");
    assert_eq!(build(-1)[2].content.len(), 4000, "-1 disables");
    let out = build(100);
    assert_eq!(out[2].content, TOOL_CONTENT_PLACEHOLDER);
    assert_eq!(out[4].content, "y".repeat(40));
}

fn stored_tool(s: &Session, id: &str) -> String {
    s.messages
        .iter()
        .filter_map(|i| i.message.as_ref())
        .find(|m| m.message.tool_call_id == id)
        .unwrap()
        .message
        .content
        .clone()
}

#[test]
fn add_message_tool_result_cap_cases() {
    let big = "x".repeat(100_000);
    let mut s = Session::new();
    add(&mut s, ChatMessage::tool_result("tc", big.clone(), false));
    assert_eq!(stored_tool(&s, "tc"), big, "default preserves");

    let mut s = Session::new().with_max_tool_result_tokens(-1);
    add(&mut s, ChatMessage::tool_result("tc", big.clone(), false));
    assert_eq!(stored_tool(&s, "tc"), big, "negative disables");

    let mut s = Session::new().with_max_tool_result_tokens(100);
    add(&mut s, ChatMessage::tool_result("tc", big.clone(), false));
    let got = stored_tool(&s, "tc");
    assert!(got.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(approximate_tokens(&got) <= 100);

    let content = format!(
        "HEAD-MARKER {}{}{} TAIL-MARKER",
        "h".repeat(500),
        "m".repeat(4000),
        "t".repeat(500)
    );
    let mut s = Session::new().with_max_tool_result_tokens(256);
    add(&mut s, ChatMessage::tool_result("tc", content, false));
    let got = stored_tool(&s, "tc");
    assert!(got.starts_with("HEAD-MARKER ") && got.ends_with(" TAIL-MARKER"));
    assert!(!got.contains("mmm"));
    assert!(approximate_tokens(&got) <= 256);

    let mut s = Session::new().with_max_tool_result_tokens(25);
    add(
        &mut s,
        ChatMessage::tool_result("exact", "e".repeat(100), false),
    );
    add(
        &mut s,
        ChatMessage::tool_result("below", "b".repeat(99), false),
    );
    assert_eq!(stored_tool(&s, "exact"), "e".repeat(100));
    assert_eq!(stored_tool(&s, "below"), "b".repeat(99));

    let mut s = Session::new().with_max_tool_result_tokens(64);
    add(
        &mut s,
        ChatMessage::tool_result("tc", "€".repeat(4000), false),
    );
    let got = stored_tool(&s, "tc");
    assert!(
        got.contains(TOOL_RESULT_TRUNCATION_MARKER) && got.starts_with('€') && got.ends_with('€')
    );

    let mut s = Session::new().with_max_tool_result_tokens(10);
    s.add_message(Message::user(big.clone()));
    add(&mut s, cm(MessageRole::Assistant, &big));
    assert!(
        s.messages
            .iter()
            .all(|i| i.message.as_ref().unwrap().message.content == big),
        "non-tool untouched"
    );
}

#[test]
fn cap_syncs_multi_content_duplicate() {
    let big = "x".repeat(100_000);
    let part = MessagePart {
        kind: Some(MessagePartType::Text),
        text: big.clone(),
        image_url: None,
        file: None,
        document: None,
    };
    let mut m = ChatMessage {
        multi_content: vec![part],
        ..ChatMessage::tool_result("tc", big, false)
    };
    cap_tool_result_content(&mut m, 100);
    assert_eq!(
        m.multi_content[0].text, m.content,
        "duplicate rewritten in lockstep"
    );
}

#[test]
fn truncate_middle_out_tiny_caps() {
    for content in [
        "abcdefgh".repeat(50),
        "€".repeat(150),
        "🌍".repeat(100),
        "a€🌍".repeat(50),
    ] {
        for max in 1..=16 {
            let got = truncate_middle_out(&content, max);
            assert!(approximate_tokens(&got) <= max, "max={max}");
            assert!(got.len() < content.len());
        }
    }
}

#[test]
fn truncate_middle_out_never_grows_short_input() {
    for content in ["abcdefghi".to_string(), "🌍🌍".to_string(), "€".repeat(4)] {
        for max in 1..=12 {
            let got = truncate_middle_out(&content, max);
            assert!(got.len() <= content.len(), "{content:?} {max}");
            assert!(approximate_tokens(&got) <= max);
        }
    }
}

#[test]
fn truncate_middle_out_full_marker_when_budget_allows() {
    let content = format!("HEAD{}TAIL", "m".repeat(1000));
    let got = truncate_middle_out(&content, 13);
    assert!(
        got.contains(TOOL_RESULT_TRUNCATION_MARKER)
            && got.starts_with("HEA")
            && got.ends_with("IL")
    );
    let got = truncate_middle_out(&content, 64);
    assert!(got.starts_with("HEAD") && got.ends_with("TAIL") && approximate_tokens(&got) <= 64);
}

#[test]
fn truncate_middle_out_compact_fallback() {
    let content = "abcdefgh".repeat(50);
    let got = truncate_middle_out(&content, 12);
    assert!(!got.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(got.contains("...") && got.starts_with("abcdefgh") && got.ends_with("abcdefgh"));
}

#[test]
fn last_message_content_cases() {
    let s = Session::new();
    assert_eq!(s.get_last_assistant_message_content(), "");

    let mut s = Session::new();
    add(&mut s, cm(MessageRole::User, "  q  "));
    add(&mut s, cm(MessageRole::Assistant, " a "));
    add(&mut s, cm(MessageRole::System, "sys"));
    assert_eq!(s.get_last_assistant_message_content(), "a");
    assert_eq!(s.get_last_user_message_content(), "q");

    // blank match stops the search
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::Assistant, "old"));
    add(&mut s, cm(MessageRole::Assistant, "   "));
    assert_eq!(s.get_last_assistant_message_content(), "");

    // nested sub-session
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::Assistant, "outer"));
    let mut sub = Session::new();
    add(&mut sub, cm(MessageRole::Assistant, "inner"));
    s.add_sub_session(sub);
    assert_eq!(s.get_last_assistant_message_content(), "inner");

    // usage-only assistant records are skipped
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::Assistant, "real"));
    add(
        &mut s,
        ChatMessage {
            role: MessageRole::Assistant,
            usage: Some(Usage::default()),
            ..Default::default()
        },
    );
    assert_eq!(s.get_last_assistant_message_content(), "real");
}

#[test]
fn session_json_roundtrip_uses_go_keys() {
    let mut s = Session::new().with_user_message("hi").with_title("t");
    s.messages.push(Item::summary("sum", 1));
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["SendUserMessage"], true);
    assert_eq!(v["messages"][1]["summary"], "sum");
    assert_eq!(v["messages"][1]["first_kept_entry"], 1);
    assert!(v.get("agent_name").is_none());
    let back: Session = serde_json::from_value(v).unwrap();
    assert_eq!(back.messages, s.messages);
    assert_eq!(back.title, "t");
}

#[test]
fn attached_files_absolute_and_deduped() {
    let mut s = Session::new();
    s.add_attached_file("relative.txt");
    s.add_attached_file("");
    // filepath.IsAbs semantics differ per OS, as in Go.
    let abs = if cfg!(windows) {
        r"C:\abs\a.txt"
    } else {
        "/abs/a.txt"
    };
    s.add_attached_file(abs);
    s.add_attached_file(abs);
    assert_eq!(s.attached_files, vec![abs]);
}

// Go covers SetAgentModelOverride / ModelStateSnapshot / ReplaceModelState
// through the App tests (pkg/app/model_state_test.go, out of this crate's
// scope); these pin the Session-level semantics they rely on.
#[test]
fn agent_model_override_tracks_custom_history() {
    let mut s = Session::new();
    s.set_agent_model_override("root", "openai/gpt-4o");
    assert_eq!(s.agent_model_override("root"), Some("openai/gpt-4o"));
    assert_eq!(s.custom_models_used, vec!["openai/gpt-4o".to_string()]);

    // Re-setting the same ref does not duplicate the history entry.
    s.set_agent_model_override("root", "openai/gpt-4o");
    assert_eq!(s.custom_models_used, vec!["openai/gpt-4o".to_string()]);

    // A ref without "/" is an override only.
    s.set_agent_model_override("other", "named-model");
    assert_eq!(s.agent_model_override("other"), Some("named-model"));
    assert_eq!(s.custom_models_used.len(), 1);

    // An empty ref deletes the override but keeps the history.
    s.set_agent_model_override("other", "");
    assert_eq!(s.agent_model_override("other"), None);
    assert_eq!(s.custom_models_used.len(), 1);
}

#[test]
fn model_state_snapshot_is_independent() {
    let mut s = Session::new();
    s.set_agent_model_override("root", "openai/gpt-4o");
    let (overrides, custom) = s.model_state_snapshot();
    assert_eq!(overrides["root"], "openai/gpt-4o");
    assert_eq!(custom, vec!["openai/gpt-4o".to_string()]);

    // Mutating the live session must not reach the snapshot copies.
    s.set_agent_model_override("root", "openai/gpt-5");
    assert_eq!(overrides["root"], "openai/gpt-4o");
    assert_eq!(custom, vec!["openai/gpt-4o".to_string()]);
}

#[test]
fn replace_model_state_restores_both_fields() {
    let mut s = Session::new();
    s.set_agent_model_override("root", "openai/gpt-4o");
    let (overrides, custom) = s.model_state_snapshot();

    s.set_agent_model_override("root", "");
    s.set_agent_model_override("extra", "anthropic/claude");
    assert!(s.agent_model_override("root").is_none());

    s.replace_model_state(overrides, custom);
    assert_eq!(s.agent_model_override("root"), Some("openai/gpt-4o"));
    assert_eq!(s.agent_model_override("extra"), None);
    assert_eq!(s.custom_models_used, vec!["openai/gpt-4o".to_string()]);
}
