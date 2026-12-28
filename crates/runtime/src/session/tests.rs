//! Ports of `pkg/session/{session,truncate,add_message_tool_result_cap,
//! get_messages_tool_result_cap,get_messages_tool_truncation,
//! last_message_content,handoff}_test.go` plus the option tests of
//! `session_options_test.go`.

use super::*;
use crate::agent::Agent;
use pretty_assertions::assert_eq;
use ruagent_core::chat::{Document, DocumentSource, MessageImageUrl, MessagePart};
use ruagent_core::tools::FunctionCall;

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
    // Go TestSummaryMessageContentMatchesGetMessages: the output must contain
    // the exact SummaryMessageContent string.
    assert!(
        msgs.iter().any(|m| m.role == MessageRole::User
            && m.content
                == summary_message_content("This is a summary of the conversation so far")),
        "GetMessages output must contain the exact SummaryMessageContent string"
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

// Go TestGetMessages_ExtrasAreTurnScoped (session_test.go): only the extras
// are turn-scoped, agent instructions stay stable, and the caller's messages
// are not mutated.
#[test]
fn get_messages_extras_are_turn_scoped() {
    let a = Agent::new("root", "instructions");
    let mut s = Session::new();
    add(&mut s, cm(MessageRole::User, "hi"));
    let extras = vec![ChatMessage::system("env"), ChatMessage::system("date")];
    let messages = s.get_messages_with_extras(&a, &extras);
    let scoped: Vec<&str> = messages
        .iter()
        .filter(|m| m.turn_scoped)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(
        scoped,
        vec!["env", "date"],
        "only the extras are turn-scoped"
    );
    assert!(!messages[0].turn_scoped, "agent instructions stay stable");
    for extra in &extras {
        assert!(!extra.turn_scoped, "the caller's messages are not mutated");
    }
}

// Go addMessageLocked clears TurnScoped/Unstored alongside CacheControl.
#[test]
fn add_message_strips_request_assembly_marks() {
    let mut s = Session::new();
    s.add_message(Message {
        message: ChatMessage {
            turn_scoped: true,
            unstored: true,
            ..cm(MessageRole::User, "hello")
        },
        ..Default::default()
    });
    let m = s.messages[0].message.as_ref().unwrap();
    assert!(!m.message.turn_scoped, "transcripts never carry turn marks");
    assert!(!m.message.unstored);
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

// Ports of `pkg/session/get_messages_tool_truncation_test.go` (2 `func Test`s).
// The Go file's `toolResultContent` helper is the module-wide
// `tool_result_message` below; its `addToolExchange` ports as
// `add_tool_exchange`.

// Go `addToolExchange` (get_messages_tool_truncation_test.go:45): a user
// turn, the matching assistant tool_use, and the tool result — built through
// AddMessage so sanitize_tool_calls retains the exchange (result id matches).
fn add_tool_exchange(s: &mut Session, tool_call_id: &str, result: &str) {
    s.add_message(Message::user(format!("run {tool_call_id}")));
    s.add_message(Message::agent(
        "test-agent",
        ChatMessage {
            role: MessageRole::Assistant,
            tool_calls: vec![ToolCall::function(
                tool_call_id,
                "test_tool",
                format!("{{\"input\":\"{tool_call_id}\"}}"),
            )],
            ..Default::default()
        },
    ));
    s.add_message(Message::agent(
        "test-agent",
        ChatMessage {
            role: MessageRole::Tool,
            tool_call_id: tool_call_id.into(),
            content: result.into(),
            ..Default::default()
        },
    ));
}

// Go `TestGetMessagesMaxOldToolCallTokensDefaultDoesNotTruncate`
// (get_messages_tool_truncation_test.go:15): without the option, both tool
// results reach the provider untouched regardless of age or size.
#[test]
fn get_messages_max_old_tool_call_tokens_default_does_not_truncate() {
    let old_result = "old-result-".repeat(15000);
    let new_result = "new result";

    let mut s = Session::new();
    add_tool_exchange(&mut s, "old", &old_result);
    add_tool_exchange(&mut s, "new", new_result);

    let a = Agent::new("test-agent", "test instruction");
    let messages = s.get_messages(&a);

    assert_eq!(tool_result_message(&messages, "old").content, old_result);
    assert_eq!(tool_result_message(&messages, "new").content, new_result);
}

// Go `TestGetMessagesMaxOldToolCallTokensPositiveTruncatesOldContent`
// (get_messages_tool_truncation_test.go:30): the budget is spent newest-first,
// so the older result collapses to the exact placeholder while the recent one
// survives; the stored history is never rewritten.
#[test]
fn get_messages_max_old_tool_call_tokens_positive_truncates_old_content() {
    let old_result = "old-result-".repeat(15000);
    let new_result = "new result";

    let mut s = Session::new().with_max_old_tool_call_tokens(10);
    add_tool_exchange(&mut s, "old", &old_result);
    add_tool_exchange(&mut s, "new", new_result);

    let a = Agent::new("test-agent", "test instruction");
    let messages = s.get_messages(&a);

    assert_eq!(
        tool_result_message(&messages, "old").content,
        TOOL_CONTENT_PLACEHOLDER
    );
    assert_eq!(tool_result_message(&messages, "new").content, new_result);

    // Stored history untouched.
    assert_eq!(stored_tool_message(&s, "old").content, old_result);
    assert_eq!(stored_tool_message(&s, "new").content, new_result);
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

fn stored_tool_message(s: &Session, id: &str) -> ChatMessage {
    s.messages
        .iter()
        .filter_map(|i| i.message.as_ref())
        .find(|m| m.message.tool_call_id == id)
        .unwrap()
        .message
        .clone()
}

fn text_part(text: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn image_part() -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: "data:image/png;base64,aGk=".into(),
            detail: None,
        }),
        file: None,
        document: None,
    }
}

fn document_part(name: &str, mime: &str, inline_text: String, inline_data: Vec<u8>) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.into(),
            mime_type: mime.into(),
            size: inline_text.len() as i64,
            source: DocumentSource {
                inline_text,
                inline_data,
                ..Default::default()
            },
        }),
    }
}

/// Go `toolResultTextTokens` (add_message_tool_result_cap_test.go): the
/// aggregate token estimate the cap tests assert against.
fn tool_result_text_tokens(m: &ChatMessage) -> usize {
    let mut total = m.content.len();
    let mut dup_seen = false;
    for p in &m.multi_content {
        match p.kind {
            Some(MessagePartType::Text) => {
                if !dup_seen && p.text == m.content {
                    dup_seen = true;
                } else {
                    total += p.text.len();
                }
            }
            Some(MessagePartType::Document) => {
                if let Some(d) = &p.document {
                    total += d.source.inline_text.len();
                }
            }
            _ => {}
        }
    }
    total / 4
}

// Go TestAddMessageMaxToolResultTokensSyncsMultiContentText
// (add_message_tool_result_cap_test.go).
#[test]
fn add_message_max_tool_result_tokens_syncs_multi_content_text() {
    let big = "x".repeat(100_000);
    let mut s = Session::new().with_max_tool_result_tokens(100);
    let mut m = ChatMessage::tool_result("tc", big.clone(), false);
    m.multi_content = vec![text_part(&big), image_part()];
    add(&mut s, m);

    let got = stored_tool_message(&s, "tc");
    assert_eq!(got.multi_content.len(), 2);
    assert_eq!(got.multi_content[0].kind, Some(MessagePartType::Text));
    assert_eq!(
        got.multi_content[0].text, got.content,
        "text part must stay in sync with Content"
    );
    assert!(got.multi_content[0]
        .text
        .contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert_eq!(
        got.multi_content[1].kind,
        Some(MessagePartType::ImageUrl),
        "non-text parts must be untouched"
    );
}

// Go TestAddMessageMaxToolResultTokensSyncsOneDuplicateAndBoundsIdenticalExtraText
// (add_message_tool_result_cap_test.go).
#[test]
fn add_message_max_tool_result_tokens_syncs_one_duplicate_and_bounds_identical_extra_text() {
    let big = "x".repeat(100_000);
    let mut s = Session::new().with_max_tool_result_tokens(100);
    let mut m = ChatMessage::tool_result("tc", big.clone(), false);
    m.multi_content = vec![text_part(&big), text_part(&big)];
    add(&mut s, m);

    let got = stored_tool_message(&s, "tc");
    assert_eq!(got.multi_content.len(), 2);
    assert_eq!(
        got.multi_content[0].text, got.content,
        "first matching text part must stay in sync with Content"
    );
    assert!(
        got.multi_content[1].text.is_empty(),
        "distinct identical text must still consume the exhausted budget"
    );
    assert!(tool_result_text_tokens(&got) <= 100);
}

// Go TestAddMessageMaxToolResultTokensCapsInlineTextDocument
// (add_message_tool_result_cap_test.go).
#[test]
fn add_message_max_tool_result_tokens_caps_inline_text_document() {
    let content = "short tool output";
    let doc_text = "€".repeat(50_000);
    let mut s = Session::new().with_max_tool_result_tokens(100);
    let mut m = ChatMessage::tool_result("tc", content, false);
    m.multi_content = vec![
        text_part(content),
        document_part("big.md", "text/markdown", doc_text, Vec::new()),
        document_part(
            "blob.pdf",
            "application/pdf",
            String::new(),
            b"PDFDATA".to_vec(),
        ),
    ];
    add(&mut s, m);

    let got = stored_tool_message(&s, "tc");
    assert_eq!(
        got.content, content,
        "content within budget must stay intact"
    );
    assert_eq!(got.multi_content.len(), 3);

    let doc = got.multi_content[1].document.as_ref().unwrap();
    assert_eq!(doc.name, "big.md", "document metadata must be preserved");
    assert_eq!(
        doc.mime_type, "text/markdown",
        "document metadata must be preserved"
    );
    assert!(doc
        .source
        .inline_text
        .contains(TOOL_RESULT_TRUNCATION_MARKER));
    // String guarantees valid UTF-8 (Go: utf8.ValidString).
    assert_eq!(
        doc.size as usize,
        doc.source.inline_text.len(),
        "size must track the kept text"
    );

    let binary = got.multi_content[2].document.as_ref().unwrap();
    assert_eq!(
        binary.source.inline_data, b"PDFDATA",
        "binary documents must be untouched"
    );

    assert!(tool_result_text_tokens(&got) <= 100);
}

// Go TestAddMessageMaxToolResultTokensDoesNotMutateCallerDocument
// (add_message_tool_result_cap_test.go). Adapted: Rust messages are owned
// values, so Go's NotSame pointer check has no counterpart — the cap must
// still copy-on-write and track Size, and the caller's document value must
// come out untouched.
#[test]
fn add_message_max_tool_result_tokens_does_not_mutate_caller_document() {
    let doc_text = "d".repeat(100_000);
    let caller_doc = Document {
        name: "big.md".into(),
        mime_type: "text/markdown".into(),
        size: doc_text.len() as i64,
        source: DocumentSource {
            inline_text: doc_text.clone(),
            ..Default::default()
        },
    };
    let mut s = Session::new().with_max_tool_result_tokens(100);
    let mut m = ChatMessage::tool_result("tc", "short tool output", false);
    m.multi_content = vec![
        text_part("short tool output"),
        MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(caller_doc.clone()),
        },
    ];
    add(&mut s, m);

    let got = stored_tool_message(&s, "tc");
    assert_eq!(got.multi_content.len(), 2);
    let stored = got.multi_content[1].document.as_ref().unwrap();
    assert!(stored
        .source
        .inline_text
        .contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(stored.source.inline_text.len() < doc_text.len());
    assert_eq!(
        stored.size as usize,
        stored.source.inline_text.len(),
        "stored size must track the kept text"
    );
    assert_eq!(
        caller_doc.source.inline_text, doc_text,
        "caller's document text must stay untouched"
    );
}

// Go TestAddMessageMaxToolResultTokensBoundsAggregateAcrossDocuments
// (add_message_tool_result_cap_test.go).
#[test]
fn add_message_max_tool_result_tokens_bounds_aggregate_across_documents() {
    let big = "x".repeat(100_000);
    let content = "c".repeat(100);
    let mut parts = vec![text_part(&content)];
    for i in 0..6 {
        parts.push(document_part(
            &format!("doc-{i}.txt"),
            "text/plain",
            big.clone(),
            Vec::new(),
        ));
    }
    parts.push(image_part());
    let mut s = Session::new().with_max_tool_result_tokens(100);
    let mut m = ChatMessage::tool_result("tc", content.clone(), false);
    m.multi_content = parts;
    add(&mut s, m);

    let got = stored_tool_message(&s, "tc");
    assert!(
        tool_result_text_tokens(&got) <= 100,
        "aggregate must never exceed the per-result cap"
    );
    assert_eq!(
        got.content, content,
        "content within budget must stay intact"
    );

    assert_eq!(got.multi_content.len(), 8, "text + 6 documents + image");
    assert_eq!(
        got.multi_content[0].text, got.content,
        "duplicate text part must stay in sync"
    );
    for i in 1..=6 {
        let doc = got.multi_content[i].document.as_ref().unwrap();
        assert_eq!(
            doc.name,
            format!("doc-{}.txt", i - 1),
            "document metadata must be preserved"
        );
        assert_eq!(
            doc.mime_type, "text/plain",
            "document metadata must be preserved"
        );
        assert!(doc.source.inline_text.len() < big.len());
    }
    assert!(
        got.multi_content[1]
            .document
            .as_ref()
            .unwrap()
            .source
            .inline_text
            .contains(TOOL_RESULT_TRUNCATION_MARKER),
        "first document gets the budget left over from content"
    );
    assert!(
        got.multi_content[6]
            .document
            .as_ref()
            .unwrap()
            .source
            .inline_text
            .is_empty(),
        "documents past an exhausted budget keep metadata but no text"
    );
    assert_eq!(
        got.multi_content[7].kind,
        Some(MessagePartType::ImageUrl),
        "non-text parts must be untouched"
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

// Ports of `pkg/session/get_messages_tool_result_cap_test.go` (2 `func Test`s).

// Go `reloadedToolExchangeItems` (get_messages_tool_result_cap_test.go:21):
// builds a history that never passed through AddMessage — like a session
// reconstructed from persistence (the generic API/SQLite path stores
// messages directly) — ending in a tool result with the given payloads. The
// assistant tool_use matches the result so sanitize_tool_calls retains it.
fn reloaded_tool_exchange_items(
    tool_call_id: &str,
    content: &str,
    multi_content: Vec<MessagePart>,
) -> Vec<Item> {
    vec![
        Item::message(Message::user(format!("run {tool_call_id}"))),
        Item::message(Message::agent(
            "test-agent",
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: vec![ToolCall::function(
                    tool_call_id,
                    "test_tool",
                    format!("{{\"input\":\"{tool_call_id}\"}}"),
                )],
                ..Default::default()
            },
        )),
        Item::message(Message::agent(
            "test-agent",
            ChatMessage {
                role: MessageRole::Tool,
                tool_call_id: tool_call_id.into(),
                content: content.into(),
                multi_content,
                ..Default::default()
            },
        )),
    ]
}

// Go `toolResultMessage` (get_messages_tool_result_cap_test.go:45).
fn tool_result_message(messages: &[ChatMessage], tool_call_id: &str) -> ChatMessage {
    messages
        .iter()
        .find(|m| m.role == MessageRole::Tool && m.tool_call_id == tool_call_id)
        .cloned()
        .unwrap_or_else(|| panic!("tool result not found: tool_call_id={tool_call_id}"))
}

// Go TestGetMessagesMaxToolResultTokensCapsReloadedResult
// (get_messages_tool_result_cap_test.go:63): pins the read-time backstop — a
// tool result that entered the history without add_message (e.g. persisted by
// the API/SQLite path and reloaded) must still reach the provider bounded —
// Content, its duplicate text part, and inline-text documents alike — while
// the stored history stays untouched.
#[test]
fn get_messages_max_tool_result_tokens_caps_reloaded_result() {
    let oversized = "x".repeat(100_000);
    let doc_text = "€".repeat(50_000);
    let multi_content = vec![
        text_part(&oversized),
        document_part("big.md", "text/markdown", doc_text.clone(), Vec::new()),
    ];

    let s = Session::new()
        .with_messages(reloaded_tool_exchange_items(
            "tc",
            &oversized,
            multi_content,
        ))
        .with_max_tool_result_tokens(100);

    let a = Agent::new("test-agent", "test instruction");
    let messages = s.get_messages(&a);

    let got = tool_result_message(&messages, "tc");
    assert!(got.content.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(
        tool_result_text_tokens(&got) <= 100,
        "aggregate must never exceed the per-result cap"
    );
    assert_eq!(got.multi_content.len(), 2);
    assert_eq!(
        got.multi_content[0].text, got.content,
        "duplicate text part must stay in sync with Content"
    );
    let doc = got.multi_content[1].document.as_ref().unwrap();
    assert_eq!(doc.name, "big.md", "document metadata must be preserved");
    assert!(doc.source.inline_text.len() < doc_text.len());
    // String guarantees valid UTF-8 (Go: utf8.ValidString).
    assert_eq!(
        doc.size as usize,
        doc.source.inline_text.len(),
        "size must track the kept text"
    );

    // Reading must not rewrite history: the stored message keeps the
    // unbounded payloads.
    let stored = stored_tool_message(&s, "tc");
    assert_eq!(stored.content, oversized);
    assert_eq!(stored.multi_content.len(), 2);
    assert_eq!(stored.multi_content[0].text, oversized);
    assert_eq!(
        stored.multi_content[1]
            .document
            .as_ref()
            .unwrap()
            .source
            .inline_text,
        doc_text
    );
}

// Go TestGetMessagesMaxToolResultTokensDefaultPreservesReloadedResult
// (get_messages_tool_result_cap_test.go:100).
#[test]
fn get_messages_max_tool_result_tokens_default_preserves_reloaded_result() {
    let oversized = "x".repeat(100_000);

    let s =
        Session::new().with_messages(reloaded_tool_exchange_items("tc", &oversized, Vec::new()));

    let a = Agent::new("test-agent", "test instruction");
    let messages = s.get_messages(&a);

    assert_eq!(tool_result_message(&messages, "tc").content, oversized);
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

// Ports of `pkg/session/last_message_content_test.go` (11 `func Test`s). The
// Go file's BenchmarkGetLastAssistantMessageContent is a benchmark, not a
// test — not ported.
//
// Go `TestGetLastMessageContent_Empty` (last_message_content_test.go:18).
// Go's zero-value `&Session{}` ≈ Rust `Session::new()` for a message-less
// walk.
#[test]
fn get_last_message_content_empty() {
    let s = Session::new();
    assert_eq!(s.get_last_assistant_message_content(), "");
    assert_eq!(s.get_last_user_message_content(), "");
}

// Go `TestGetLastMessageContent_Simple` (last_message_content_test.go:25).
#[test]
fn get_last_message_content_simple() {
    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "u1"),
        item(MessageRole::Assistant, "a1"),
        item(MessageRole::User, "  u2  "),
    ]);
    assert_eq!(s.get_last_user_message_content(), "u2");
    assert_eq!(s.get_last_assistant_message_content(), "a1");
}

// Go `TestGetLastMessageContent_SystemFiltered` (last_message_content_test.go:36):
// system messages never match, not even when asked for their own role.
#[test]
fn get_last_message_content_system_filtered() {
    let s = Session::new().with_messages(vec![Item::message(Message::system("sys"))]);
    assert_eq!(
        s.last_content_by_role(MessageRole::System)
            .unwrap_or_default(),
        ""
    );
}

// Go `TestGetLastMessageContent_BlankStopsSearch` (last_message_content_test.go:44):
// a blank match terminates the search — it must NOT fall back to an earlier
// non-blank message of the same role.
#[test]
fn get_last_message_content_blank_stops_search() {
    let s = Session::new().with_messages(vec![
        item(MessageRole::Assistant, "earlier"),
        item(MessageRole::User, "q"),
        item(MessageRole::Assistant, "  \n"),
    ]);
    assert_eq!(s.get_last_assistant_message_content(), "");
}

// Go `TestGetLastMessageContent_BlankStopsSearchInSubSession`
// (last_message_content_test.go:56): the same blank-stops contract when the
// blank match is inside a child sub-session.
#[test]
fn get_last_message_content_blank_stops_search_in_sub_session() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, " ")]);
    let parent = Session::new().with_messages(vec![
        item(MessageRole::Assistant, "parent"),
        Item::sub_session(child),
    ]);
    assert_eq!(parent.get_last_assistant_message_content(), "");
}

// Go `TestGetLastMessageContent_NestedSubSession` (last_message_content_test.go:68).
#[test]
fn get_last_message_content_nested_sub_session() {
    let grandchild =
        Session::new().with_messages(vec![item(MessageRole::Assistant, "from-grandchild")]);
    let child = Session::new().with_messages(vec![Item::sub_session(grandchild)]);
    let parent =
        Session::new().with_messages(vec![item(MessageRole::User, "u"), Item::sub_session(child)]);
    assert_eq!(
        parent.get_last_assistant_message_content(),
        "from-grandchild"
    );
}

// Go `TestGetLastMessageContent_MalformedSystemPlusSub`
// (last_message_content_test.go:86): mirrors GetAllMessages' else-if
// ordering — a system-message item with a SubSession set causes recursion
// into the sub-session (the message branch requires a non-system role).
#[test]
fn get_last_message_content_malformed_system_plus_sub() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, "from-child")]);
    let mut sys_plus_sub = Item::message(Message::system("sys"));
    sys_plus_sub.sub_session = Some(Box::new(child));
    let s =
        Session::new().with_messages(vec![item(MessageRole::Assistant, "parent"), sys_plus_sub]);
    assert_eq!(s.get_last_assistant_message_content(), "from-child");
}

// Go `TestGetLastMessageContent_MalformedNonSystemPlusSub`
// (last_message_content_test.go:102): the mirror case — a non-system message
// item with a SubSession set does NOT recurse.
#[test]
fn get_last_message_content_malformed_non_system_plus_sub() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, "from-child")]);
    let mut user_plus_sub = Item::message(Message::user("u"));
    user_plus_sub.sub_session = Some(Box::new(child));
    let s =
        Session::new().with_messages(vec![item(MessageRole::Assistant, "parent"), user_plus_sub]);
    assert_eq!(s.get_last_assistant_message_content(), "parent");
}

// Go `TestGetLastMessageContent_Concurrent` (last_message_content_test.go:118):
// no data races or deadlocks under concurrent reads and writes on a
// parent->child->grandchild tree. Adaptation (same as
// `all_message_count_concurrent`): Go's Session guards Messages with an
// internal RWMutex; Rust's Session borrows `&mut` and leaves synchronization
// to the caller, so the port wraps each Session in a Mutex and keeps Go's
// writer/reader shape. Go's AddSubSession aliases the live child; Rust
// Sessions are values, so the port embeds placeholder sub-sessions.
#[test]
fn get_last_message_content_concurrent() {
    use std::sync::{Arc, Mutex};

    const ITERATIONS: usize = 500;
    let grandchild = Arc::new(Mutex::new(Session::new().with_id("gc")));
    let child = Arc::new(Mutex::new(Session::new().with_id("child")));
    let parent = Arc::new(Mutex::new(Session::new().with_id("parent")));
    {
        child
            .lock()
            .unwrap()
            .add_sub_session(Session::new().with_id("embedded-gc"));
        parent
            .lock()
            .unwrap()
            .add_sub_session(Session::new().with_id("embedded-child"));
    }

    let mut handles = Vec::new();
    for s in [grandchild.clone(), child.clone(), parent.clone()] {
        for role in [MessageRole::User, MessageRole::Assistant] {
            let w = s.clone();
            handles.push(std::thread::spawn(move || {
                let mut sess = w.lock().unwrap();
                for i in 0..ITERATIONS {
                    let role_name = if role == MessageRole::User {
                        "user"
                    } else {
                        "assistant"
                    };
                    sess.add_message(Message {
                        message: ChatMessage {
                            role,
                            content: format!("{role_name}-{i}"),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    if i % 17 == 0 {
                        sess.apply_compaction(1, 1, Item::summary("compact", 0));
                    }
                }
            }));
        }
        let r = s.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..ITERATIONS {
                let sess = r.lock().unwrap();
                let _ = sess.get_last_assistant_message_content();
                let _ = sess.get_last_user_message_content();
            }
        }));
        // Go also runs a parent-only reader alongside every session's pair.
        let rp = parent.clone();
        handles.push(std::thread::spawn(move || {
            for _ in 0..ITERATIONS {
                let sess = rp.lock().unwrap();
                let _ = sess.get_last_assistant_message_content();
                let _ = sess.get_last_user_message_content();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

// Go `lmcRng` (last_message_content_test.go:197-207): the same LCG the Go
// file uses; `CountRng` above is a different generator.
struct LmcRng(i64);

impl LmcRng {
    // Go `newLmcRng` (last_message_content_test.go:199).
    fn new(seed: i64) -> Self {
        Self(
            seed.wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407),
        )
    }

    fn next(&mut self) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    // Go `intn`: int(uint64(next())>>1) % n.
    fn intn(&mut self, n: usize) -> usize {
        ((self.next() as u64) >> 1) as usize % n
    }
}

// Go `lmcRoles` (last_message_content_test.go:210).
const LMC_ROLES: [MessageRole; 4] = [
    MessageRole::User,
    MessageRole::Assistant,
    MessageRole::System,
    MessageRole::Tool,
];

// Go `lmcMsg` (last_message_content_test.go:214): random role/content from
// the fixed vocabulary; a quarter of messages carry a bare tool call.
fn lmc_msg(rng: &mut LmcRng, role: MessageRole) -> Message {
    let contents = ["", " ", "\n\t ", "hello", "  padded  ", "multi\nline", "x"];
    let mut m = Message {
        agent_name: "a".into(),
        message: ChatMessage {
            role,
            content: contents[rng.intn(contents.len())].into(),
            ..Default::default()
        },
        ..Default::default()
    };
    if rng.intn(4) == 0 {
        m.message.tool_calls = vec![ToolCall {
            id: "tc".into(),
            ..Default::default()
        }];
    }
    m
}

// Go `lmcBuildTree` (last_message_content_test.go:228), including the two
// malformed shapes (k == 10 system + sub-session, k == 11 non-system +
// sub-session) and the message+Error shape (k == 12).
fn lmc_build_tree(rng: &mut LmcRng, depth: i32, max_items: usize) -> Session {
    let mut s = Session::new();
    let n = rng.intn(max_items + 1);
    for _ in 0..n {
        let k = rng.intn(13);
        let it = if k <= 3 {
            let role = LMC_ROLES[rng.intn(LMC_ROLES.len())];
            Item::message(lmc_msg(rng, role))
        } else if k == 4 {
            Item::default()
        } else if k == 5 || k == 6 {
            if depth > 0 {
                Item::sub_session(lmc_build_tree(rng, depth - 1, max_items))
            } else {
                Item::message(lmc_msg(rng, MessageRole::Assistant))
            }
        } else if k == 7 {
            Item::error(Error {
                message: "boom".into(),
                ..Default::default()
            })
        } else if k == 8 {
            Item::summary("summary", 1)
        } else if k == 9 {
            Item::termination(Termination {
                reason: TERMINATION_REASON_BUDGET_EXCEEDED.into(),
                ..Default::default()
            })
        } else if k == 10 {
            let mut m = Item::message(lmc_msg(rng, MessageRole::System));
            if depth > 0 {
                m.sub_session = Some(Box::new(lmc_build_tree(rng, depth - 1, max_items)));
            }
            m
        } else if k == 11 {
            let role = LMC_ROLES[rng.intn(2)];
            let mut m = Item::message(lmc_msg(rng, role));
            if depth > 0 {
                m.sub_session = Some(Box::new(lmc_build_tree(rng, depth - 1, max_items)));
            }
            m
        } else {
            let mut m = Item::message(lmc_msg(rng, MessageRole::User));
            m.error = Some(Error {
                message: "e".into(),
                ..Default::default()
            });
            m
        };
        s.messages.push(it);
    }
    s
}

// Go `lmcBaseline` (last_message_content_test.go:183): the GetAllMessages-
// based reference walk.
fn lmc_baseline(messages: &[Message], role: MessageRole) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.message.role == role)
        .map(|m| m.message.content.trim().to_string())
        .unwrap_or_default()
}

// Go `TestGetLastMessageContent_Equivalence` (last_message_content_test.go:166):
// the reverse walk must agree with the GetAllMessages baseline on 3000 random
// session trees. Deviation: Go's role list includes a "bogus" string role;
// Rust's MessageRole is a closed enum, so an unmatched role is
// unrepresentable and the case is dropped.
#[test]
fn get_last_message_content_equivalence() {
    let roles = [
        MessageRole::User,
        MessageRole::Assistant,
        MessageRole::System,
        MessageRole::Tool,
    ];
    for seed in 0..3000i64 {
        let mut rng = LmcRng::new(seed);
        let s = lmc_build_tree(&mut rng, 3, 12);
        let messages = s.get_all_messages();
        for &role in &roles {
            assert_eq!(
                lmc_baseline(&messages, role),
                s.last_content_by_role(role).unwrap_or_default(),
                "seed={seed} role={role:?}"
            );
        }
    }
}

// Go `TestGetLastMessageContent_UsageOnly` (last_message_content_test.go:326):
// usage-only assistant records (empty content + Usage, no parts/calls) never
// mask an earlier real message — but a record that carries a tool call,
// function call, or media part is NOT usage-only and matches on its own (blank
// content included). Each case is also verified through a parent sub-session.
#[test]
fn get_last_message_content_usage_only() {
    let doc_part = MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: None,
    };
    let cases: Vec<(&str, ChatMessage, &str)> = vec![
        (
            "empty",
            ChatMessage {
                role: MessageRole::Assistant,
                usage: Some(Usage::default()),
                ..Default::default()
            },
            "earlier",
        ),
        (
            "reasoning",
            ChatMessage {
                role: MessageRole::Assistant,
                content: " \n".into(),
                reasoning_content: "thinking".into(),
                usage: Some(Usage::default()),
                ..Default::default()
            },
            "earlier",
        ),
        (
            "tool call",
            ChatMessage {
                role: MessageRole::Assistant,
                usage: Some(Usage::default()),
                tool_calls: vec![ToolCall {
                    id: "call".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            "",
        ),
        (
            "function call",
            ChatMessage {
                role: MessageRole::Assistant,
                usage: Some(Usage::default()),
                function_call: Some(FunctionCall {
                    name: "tool".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            "",
        ),
        (
            "media",
            ChatMessage {
                role: MessageRole::Assistant,
                usage: Some(Usage::default()),
                multi_content: vec![doc_part],
                ..Default::default()
            },
            "",
        ),
    ];
    for (name, msg, want) in cases {
        let s = Session::new().with_messages(vec![
            item(MessageRole::Assistant, "earlier"),
            Item::message(Message {
                message: msg,
                ..Default::default()
            }),
        ]);
        assert_eq!(s.get_last_assistant_message_content(), want, "{name}");
        let parent = Session::new().with_messages(vec![Item::sub_session(s)]);
        assert_eq!(
            parent.get_last_assistant_message_content(),
            want,
            "{name} (via sub-session)"
        );
    }
}

#[test]
fn session_json_roundtrip_uses_go_keys() {
    let mut s = Session::new().with_user_message("hi").with_title("t");
    s.title_version = 3;
    s.title_auto_attempts = 2;
    s.messages.push(Item::summary("sum", 1));
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["SendUserMessage"], true);
    assert_eq!(v["messages"][1]["summary"], "sum");
    assert_eq!(v["messages"][1]["first_kept_entry"], 1);
    assert!(v.get("agent_name").is_none());
    assert!(v.get("title_version").is_none());
    assert!(v.get("title_auto_attempts").is_none());
    let back: Session = serde_json::from_value(v).unwrap();
    assert_eq!(back.messages, s.messages);
    assert_eq!(back.title, "t");
}

// --- attached files: ports of `pkg/session/session_options_test.go`
// (`TestAddAttachedFile`, `TestRemoveAttachedFile`, `TestWithAttachedFiles`).
//
// Go builds its absolute paths with `filepath.Join(t.TempDir(), ...)`;
// `temp_abs` mirrors that with a real temp dir (the paths are never touched
// on disk — the session logic only inspects the strings). Subsumes the former
// `attached_files_absolute_and_deduped` edge test.

fn temp_abs(rel: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(rel);
    (dir, path.to_str().unwrap().to_string())
}

#[test]
fn add_attached_file_deduplicates_and_preserves_order() {
    // Go `TestAddAttachedFile` subtest "deduplicates and preserves order".
    let (_keep_foo, foo) = temp_abs("abs/foo.go");
    let (_keep_bar, bar) = temp_abs("abs/bar.go");
    let mut s = Session::new();
    s.add_attached_file(&foo);
    s.add_attached_file(&bar);
    s.add_attached_file(&foo); // duplicate
    assert_eq!(s.attached_files_snapshot(), vec![foo, bar]);
}

#[test]
fn add_attached_file_ignores_empty_paths() {
    // Go `TestAddAttachedFile` subtest "ignores empty paths".
    let mut s = Session::new();
    s.add_attached_file("");
    assert!(s.attached_files_snapshot().is_empty());
}

#[test]
fn add_attached_file_ignores_non_absolute_paths() {
    // Go `TestAddAttachedFile` subtest "ignores non-absolute paths" — these
    // stay non-absolute on every OS (Go `filepath.IsAbs`).
    let mut s = Session::new();
    s.add_attached_file("foo.go");
    s.add_attached_file("./bar.go");
    s.add_attached_file("../baz.go");
    assert!(s.attached_files_snapshot().is_empty());
}

#[test]
fn add_attached_file_snapshot_is_independent() {
    // Go `TestAddAttachedFile` subtest "snapshot is independent of session
    // storage".
    let (_keep, foo) = temp_abs("abs/foo.go");
    let mut s = Session::new();
    s.add_attached_file(&foo);
    let mut snap = s.attached_files_snapshot();
    assert_eq!(snap.len(), 1);
    snap[0] = "mutated".to_string();
    assert_eq!(s.attached_files_snapshot(), vec![foo]);
}

#[test]
fn remove_attached_file_reports_presence() {
    // Go `TestRemoveAttachedFile` subtest "removes and reports presence".
    let (_keep_foo, foo) = temp_abs("foo.go");
    let (_keep_bar, bar) = temp_abs("bar.go");
    let (_keep_baz, baz) = temp_abs("baz.go");
    let mut s = Session::new();
    s.add_attached_file(&foo);
    s.add_attached_file(&bar);
    s.add_attached_file(&baz);
    assert!(s.remove_attached_file(&bar));
    assert_eq!(s.attached_files_snapshot(), vec![foo, baz]);
}

#[test]
fn remove_attached_file_reports_absent_paths() {
    // Go `TestRemoveAttachedFile` subtest "reports absent paths".
    let (_keep_foo, foo) = temp_abs("foo.go");
    let (_keep_other, other) = temp_abs("other.go");
    let mut s = Session::new();
    s.add_attached_file(&foo);
    assert!(!s.remove_attached_file(&other));
    assert!(!s.remove_attached_file(""));
    assert_eq!(s.attached_files_snapshot(), vec![foo]);
}

#[test]
fn remove_attached_file_no_op_on_empty_list() {
    // Go `TestRemoveAttachedFile` subtest "no-op on empty list".
    let (_keep, foo) = temp_abs("foo.go");
    let mut s = Session::new();
    assert!(!s.remove_attached_file(&foo));
    assert!(s.attached_files_snapshot().is_empty());
}

#[test]
fn remove_attached_file_can_be_re_attached() {
    // Go `TestRemoveAttachedFile` subtest "file can be re-attached after
    // removal".
    let (_keep, foo) = temp_abs("foo.go");
    let mut s = Session::new();
    s.add_attached_file(&foo);
    assert!(s.remove_attached_file(&foo));
    s.add_attached_file(&foo);
    assert_eq!(s.attached_files_snapshot(), vec![foo]);
}

#[test]
fn with_attached_files_seeds_and_drops_invalid() {
    // Go `TestWithAttachedFiles`: `New(WithAttachedFiles([]string{foo, "",
    // "relative/path.go", bar, foo}))` → `[foo, bar]`.
    let (_keep_foo, foo) = temp_abs("abs/foo.go");
    let (_keep_bar, bar) = temp_abs("abs/bar.go");
    let s = Session::new().with_attached_files([
        foo.as_str(),
        "",
        "relative/path.go",
        bar.as_str(),
        foo.as_str(),
    ]);
    assert_eq!(s.attached_files_snapshot(), vec![foo, bar]);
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

// Go `TestWithWorkingDir_SetsAllowedDirectories` (session_options_test.go:11).
#[test]
fn with_working_dir_sets_allowed_directories() {
    let s = Session::new().with_working_dir("/projects/myapp");
    assert_eq!(s.working_dir, "/projects/myapp");
    assert_eq!(s.allowed_directories(), vec!["/projects/myapp"]);
}

// Go `TestWithWorkingDir_EmptyReturnsNilAllowedDirs` (:19). Deviation: Go
// asserts a nil slice; Rust has no nil `Vec`, so the empty case asserts
// `is_empty` (same deviation as `SessionModelsResponse.models`).
#[test]
fn with_working_dir_empty_returns_empty_allowed_dirs() {
    let s = Session::new();
    assert!(s.working_dir.is_empty());
    assert!(s.allowed_directories().is_empty());
}

// Go `TestWithStructuredOutputDisabled` (:27).
#[test]
fn with_structured_output_disabled() {
    assert!(!Session::new().disable_structured_output);
    let off = Session::new().with_structured_output_disabled(false);
    assert!(!off.disable_structured_output);
    let on = Session::new().with_structured_output_disabled(true);
    assert!(on.disable_structured_output);
}

// Go `TestNewSession_AllOptionsApplied` (:34).
#[test]
fn new_session_all_options_applied() {
    let s = Session::new()
        .with_max_iterations(10)
        .with_tools_approved(true)
        .with_hide_tool_results(true)
        .with_working_dir("/work");
    assert_eq!(s.max_iterations, 10);
    assert!(s.tools_approved);
    assert!(s.hide_tool_results);
    assert_eq!(s.working_dir, "/work");
    assert_eq!(s.allowed_directories(), vec!["/work"]);
}

// Ports of `pkg/session/session_attributes_test.go` (5 funcs).

// Go `TestWithAttributesClonesInput` (session_attributes_test.go:11).
// Adaptation: Go's `WithAttributes` clones the caller's map when the Opt is
// built, so the Go test keeps a mutable `input` afterwards; the Rust builder
// takes the map by value (the move severs the alias), so the test clones at
// the call site to keep its handle.
#[test]
fn with_attributes_clones_input() {
    let mut input = BTreeMap::new();
    input.insert("daw.workspace_path".into(), "/workspace".into());
    input.insert("".into(), "ignored".into());

    let sess = Session::new().with_attributes(input.clone());
    input.insert("daw.workspace_path".into(), "/mutated".into());
    input.insert("daw.worktree_id".into(), "new".into());

    let mut expected = BTreeMap::new();
    expected.insert("daw.workspace_path".into(), "/workspace".into());
    assert_eq!(sess.attributes_snapshot(), expected);
}

// Go `TestAttributesSnapshotClonesOutput` (session_attributes_test.go:25).
#[test]
fn attributes_snapshot_clones_output() {
    let mut attrs = BTreeMap::new();
    attrs.insert("daw.worktree_id".into(), "one".into());
    let sess = Session::new().with_attributes(attrs);

    let mut snapshot = sess.attributes_snapshot();
    snapshot.insert("daw.worktree_id".into(), "two".into());
    snapshot.insert("daw.worktree_path".into(), "/other".into());

    let mut expected = BTreeMap::new();
    expected.insert("daw.worktree_id".into(), "one".into());
    assert_eq!(sess.attributes_snapshot(), expected);
}

// Go `TestSetAndDeleteAttribute` (session_attributes_test.go:36): empty keys
// are ignored by `set_attribute` and a no-op for `delete_attribute`. Empty
// values are kept (Go pins no empty-value case here; session.go:1648-1660).
#[test]
fn set_and_delete_attribute() {
    let mut sess = Session::new();

    sess.set_attribute("daw.execution_type", "worktree");
    sess.set_attribute("daw.worktree_id", "one");
    sess.set_attribute("", "ignored");
    let mut expected = BTreeMap::new();
    expected.insert("daw.execution_type".into(), "worktree".into());
    expected.insert("daw.worktree_id".into(), "one".into());
    assert_eq!(sess.attributes_snapshot(), expected);

    sess.set_attribute("daw.worktree_id", "two");
    sess.delete_attribute("daw.execution_type");
    sess.delete_attribute("");
    let mut expected = BTreeMap::new();
    expected.insert("daw.worktree_id".into(), "two".into());
    assert_eq!(sess.attributes_snapshot(), expected);
}

// Go `TestSessionAttributesJSONRoundTrip` (session_attributes_test.go:54).
#[test]
fn session_attributes_json_round_trip() {
    let mut attrs = BTreeMap::new();
    attrs.insert("daw.workspace_path".into(), "/workspace".into());
    attrs.insert("daw.worktree_id".into(), "wt-1".into());
    let original = Session::new().with_attributes(attrs);

    let data = serde_json::to_string(&original).unwrap();
    assert!(data.contains("\"attributes\""), "{data}");

    let mut decoded: Session = serde_json::from_str(&data).unwrap();
    assert_eq!(
        original.attributes_snapshot(),
        decoded.attributes_snapshot()
    );

    decoded.set_attribute("daw.worktree_id", "wt-2");
    assert_eq!(original.attributes_snapshot()["daw.worktree_id"], "wt-1");
}

// Go `TestCloneAndBranchCopyAttributesIndependently`
// (session_attributes_test.go:73).
#[test]
fn clone_and_branch_copy_attributes_independently() {
    let mut attrs = BTreeMap::new();
    attrs.insert("daw.worktree_id".into(), "wt-1".into());
    let mut parent = Session::new().with_attributes(attrs);
    parent.add_message(Message::user("hello"));

    let mut clone = parent.clone();
    let mut branched = branch_session(&parent, 1).unwrap();

    assert_eq!(parent.attributes_snapshot(), clone.attributes_snapshot());
    assert_eq!(parent.attributes_snapshot(), branched.attributes_snapshot());

    clone.set_attribute("daw.worktree_id", "clone");
    branched.set_attribute("daw.worktree_id", "branch");
    assert_eq!(parent.attributes_snapshot()["daw.worktree_id"], "wt-1");
    assert_eq!(clone.attributes_snapshot()["daw.worktree_id"], "clone");
    assert_eq!(branched.attributes_snapshot()["daw.worktree_id"], "branch");
}

// Ports of `pkg/session/own_message_count_test.go` (9 `func Test`s). The Go
// file's BenchmarkOwnMessageCount is a benchmark, not a test — not ported.

// Go `TestOwnMessageCount_Nil` (own_message_count_test.go:23). Adaptation:
// Go's zero-value `&Session{}` exercises a nil-ish receiver; Rust has no nil
// sessions, so `Session::new()` is the empty-session equivalent.
#[test]
fn own_message_count_nil() {
    let s = Session::new();
    assert_eq!(s.own_message_count(), 0);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_EmptyItems` (own_message_count_test.go:30).
#[test]
fn own_message_count_empty_items() {
    let s = Session::new().with_messages(vec![Item::default(); 3]);
    assert_eq!(s.own_message_count(), 0);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_AllRoles` (own_message_count_test.go:37). The Go
// `ownCountMsg(role)` helper is the existing `item(role, content)` above.
#[test]
fn own_message_count_all_roles() {
    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "x"),
        item(MessageRole::Assistant, "x"),
        item(MessageRole::Tool, "x"),
        item(MessageRole::System, "x"), // excluded
    ]);
    assert_eq!(
        s.own_message_count(),
        3,
        "system messages must not be counted"
    );
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_SystemExcluded` (own_message_count_test.go:49).
#[test]
fn own_message_count_system_excluded() {
    let s = Session::new().with_messages(vec![
        item(MessageRole::System, "x"),
        item(MessageRole::System, "x"),
    ]);
    assert_eq!(s.own_message_count(), 0);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_ErrorsAndSummaries` (own_message_count_test.go:59).
#[test]
fn own_message_count_errors_and_summaries() {
    let s = Session::new().with_messages(vec![
        Item::error(Error {
            message: "boom".into(),
            ..Default::default()
        }),
        Item::summary("compacted", 1),
        Item::termination(Termination {
            reason: TERMINATION_REASON_BUDGET_EXCEEDED.into(),
            ..Default::default()
        }),
        item(MessageRole::User, "x"),
        item(MessageRole::Assistant, "x"),
    ]);
    assert_eq!(s.own_message_count(), 2);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_SubSessionExcluded` (own_message_count_test.go:72).
#[test]
fn own_message_count_sub_session_excluded() {
    let child = Session::new().with_messages(vec![
        item(MessageRole::Assistant, "x"),
        item(MessageRole::Assistant, "x"),
    ]);
    let s =
        Session::new().with_messages(vec![item(MessageRole::User, "x"), Item::sub_session(child)]);
    // Sub-session messages do NOT count — only direct messages in s.
    assert_eq!(s.own_message_count(), 1);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_Mixed` (own_message_count_test.go:87).
#[test]
fn own_message_count_mixed() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, "x")]);
    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "x"),
        item(MessageRole::Assistant, "x"),
        item(MessageRole::System, "x"), // excluded
        Item::error(Error {
            message: "e".into(),
            ..Default::default()
        }),
        Item::sub_session(child), // sub-session not counted
        Item::summary("sum", 2),
        item(MessageRole::Tool, "x"),
    ]);
    assert_eq!(s.own_message_count(), 3);
    assert_eq!(s.own_messages().len(), s.own_message_count());
}

// Go `TestOwnMessageCount_NotEquivalentToMessageCount`
// (own_message_count_test.go:105).
#[test]
fn own_message_count_not_equivalent_to_message_count() {
    let s = Session::new().with_messages(vec![
        item(MessageRole::User, "x"),
        item(MessageRole::System, "x"),
        item(MessageRole::Assistant, "x"),
    ]);
    assert_eq!(s.message_count(), 3, "MessageCount includes system");
    assert_eq!(s.own_message_count(), 2, "OwnMessageCount excludes system");
}

// Go's equivalence tests draw shapes from `rand.NewPCG(seed, 11)` across 3000
// seeds. The runtime crate has no rand dependency, so the port uses a seeded
// SplitMix64: same shape (reproducible, varied trees), different stream.
struct CountRng(u64);

impl CountRng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

const OWN_COUNT_ROLES: [MessageRole; 4] = [
    MessageRole::User,
    MessageRole::Assistant,
    MessageRole::Tool,
    MessageRole::System,
];

// Go `ownCountRandomSession` (own_message_count_test.go:123-144); the Go
// version stamps a random ID, which no count below reads.
fn own_count_random_session(rng: &mut CountRng, depth: i32, max_items: usize) -> Session {
    let mut s = Session::new();
    let n = rng.next_below(max_items as u64 + 1) as usize;
    for _ in 0..n {
        let k = rng.next_below(8);
        if k <= 3 {
            let role = OWN_COUNT_ROLES[rng.next_below(4) as usize];
            s.messages.push(item(role, "x"));
        } else if k == 4 {
            s.messages.push(Item::default());
        } else if k == 5 {
            if depth > 0 {
                let sub = own_count_random_session(rng, depth - 1, max_items);
                s.messages.push(Item::sub_session(sub));
            }
        } else if k == 6 {
            s.messages.push(Item::error(Error {
                message: "e".into(),
                ..Default::default()
            }));
        } else {
            s.messages.push(Item::summary("s", 1));
        }
    }
    s
}

// Go `TestOwnMessageCount_Equivalence` (own_message_count_test.go:146).
#[test]
fn own_message_count_equivalence() {
    let mut saw_system_divergence = false;
    for seed in 0..3000u64 {
        let mut rng = CountRng(seed.wrapping_add(11));
        let s = own_count_random_session(&mut rng, 2, 16);
        assert_eq!(s.own_messages().len(), s.own_message_count(), "seed={seed}");
        if s.message_count() != s.own_message_count() {
            saw_system_divergence = true;
        }
    }
    // Confirms MessageCount() is not a valid substitute (it includes system messages).
    assert!(saw_system_divergence);
}

// Ports of `pkg/session/all_message_count_test.go` (8 `func Test`s). The Go
// file's BenchmarkAllMessageCount is a benchmark, not a test — not ported.

// Go `TestAllMessageCount_Empty` (all_message_count_test.go:15).
#[test]
fn all_message_count_empty() {
    assert_eq!(Session::new().all_message_count(), 0);
}

// Go `TestAllMessageCount_SystemMessagesExcluded` (all_message_count_test.go:20).
#[test]
fn all_message_count_system_messages_excluded() {
    let s = Session::new().with_messages(vec![
        Item::message(Message::system("sys")),
        Item::message(Message::user("u")),
    ]);
    assert_eq!(s.all_message_count(), 1);
    assert_eq!(s.get_all_messages().len(), s.all_message_count());
}

// Go `TestAllMessageCount_NonMessageItemsIgnored` (all_message_count_test.go:30).
#[test]
fn all_message_count_non_message_items_ignored() {
    let s = Session::new().with_messages(vec![
        Item::error(Error {
            message: "boom".into(),
            ..Default::default()
        }),
        Item::summary("summary", 1),
        Item::termination(Termination {
            reason: TERMINATION_REASON_BUDGET_EXCEEDED.into(),
            ..Default::default()
        }),
        Item::message(Message::user("u")),
    ]);
    assert_eq!(s.all_message_count(), 1);
    assert_eq!(s.get_all_messages().len(), s.all_message_count());
}

// Go `TestAllMessageCount_NestedSessions` (all_message_count_test.go:42).
#[test]
fn all_message_count_nested_sessions() {
    let grandchild = Session::new().with_messages(vec![
        Item::message(Message::user("gc1")),
        item(MessageRole::Assistant, "gc2"),
    ]);
    let child = Session::new().with_messages(vec![
        Item::message(Message::user("c1")),
        Item::sub_session(grandchild),
    ]);
    let parent = Session::new().with_messages(vec![
        Item::message(Message::user("p1")),
        Item::sub_session(child),
        Item::message(Message::system("sys")),
    ]);
    assert_eq!(parent.get_all_messages().len(), parent.all_message_count());
    assert_eq!(parent.all_message_count(), 4);
}

// Go `TestAllMessageCount_MalformedSystemPlusSubSession`
// (all_message_count_test.go:61). Go asserts the GetAllMessages equivalence
// only; the explicit count guards against both sides skipping the malformed
// sub-session (a vacuous 0 == 0 pass). Go recurses here because the message
// branch requires a non-system role.
#[test]
fn all_message_count_malformed_system_plus_sub_session() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, "child")]);
    let mut it = Item::message(Message::system("sys"));
    it.sub_session = Some(Box::new(child));
    let s = Session::new().with_messages(vec![it]);
    assert_eq!(s.get_all_messages().len(), s.all_message_count());
    assert_eq!(s.all_message_count(), 1);
}

// Go `TestAllMessageCount_MalformedNonSystemPlusSubSession`
// (all_message_count_test.go:72).
#[test]
fn all_message_count_malformed_non_system_plus_sub_session() {
    let child = Session::new().with_messages(vec![item(MessageRole::Assistant, "child")]);
    let mut it = Item::message(Message::user("parent"));
    it.sub_session = Some(Box::new(child));
    let s = Session::new().with_messages(vec![it]);
    assert_eq!(s.get_all_messages().len(), s.all_message_count());
    assert_eq!(s.all_message_count(), 1); // sub-session not recursed
}

const ALL_COUNT_ROLES: [MessageRole; 4] = [
    MessageRole::User,
    MessageRole::Assistant,
    MessageRole::System,
    MessageRole::Tool,
];

// Go `buildTree` (all_message_count_test.go:89-129), including the two
// malformed shapes (k == 9 system + sub-session, k == 10 non-system +
// sub-session).
fn all_count_build_tree(rng: &mut CountRng, depth: i32, max_items: usize) -> Session {
    let mut s = Session::new();
    let n = rng.next_below(max_items as u64 + 1) as usize;
    for _ in 0..n {
        let k = rng.next_below(11);
        let it = if k <= 3 {
            item(ALL_COUNT_ROLES[rng.next_below(4) as usize], "x")
        } else if k == 4 {
            Item::default()
        } else if k == 5 || k == 6 {
            if depth > 0 {
                Item::sub_session(all_count_build_tree(rng, depth - 1, max_items))
            } else {
                Item::message(Message::user("leaf"))
            }
        } else if k == 7 {
            Item::error(Error {
                message: "e".into(),
                ..Default::default()
            })
        } else if k == 8 {
            Item::summary("s", 1)
        } else if k == 9 {
            // malformed: system + sub-session
            let mut m = Item::message(Message::system("sys"));
            if depth > 0 {
                m.sub_session = Some(Box::new(all_count_build_tree(rng, depth - 1, max_items)));
            }
            m
        } else {
            // malformed: non-system + sub-session
            let mut m = Item::message(Message::user("u"));
            if depth > 0 {
                m.sub_session = Some(Box::new(all_count_build_tree(rng, depth - 1, max_items)));
            }
            m
        };
        s.messages.push(it);
    }
    s
}

// Go `TestAllMessageCount_Equivalence` (all_message_count_test.go:84).
#[test]
fn all_message_count_equivalence() {
    for seed in 0..3000u64 {
        let mut rng = CountRng(seed.wrapping_add(13));
        let s = all_count_build_tree(&mut rng, 3, 12);
        assert_eq!(
            s.get_all_messages().len(),
            s.all_message_count(),
            "seed={seed}"
        );
    }
}

// Go `TestAllMessageCount_Concurrent` (all_message_count_test.go:138).
// Adaptation: Go's Session guards Messages with an internal RWMutex, so
// goroutines write while readers count. Rust's Session borrows `&mut` and
// leaves synchronization to the caller — the port wraps each Session in a
// Mutex and keeps Go's writer/reader shape. Go's AddSubSession aliases the
// live child; Rust Sessions are values, so the port embeds an empty
// sub-session and writes to the parent and a separate child instead. The
// final equivalence assertion (Go's, on the parent) is made on both.
#[test]
fn all_message_count_concurrent() {
    use std::sync::{Arc, Mutex};

    const ITERATIONS: usize = 500;
    let parent = Arc::new(Mutex::new(Session::new().with_id("parent")));
    let child = Arc::new(Mutex::new(Session::new().with_id("child")));
    {
        let mut p = parent.lock().unwrap();
        p.add_sub_session(Session::new().with_id("embedded-child"));
    }

    let mut handles = Vec::new();
    for s in [parent.clone(), child.clone()] {
        let h = std::thread::spawn(move || {
            let mut sess = s.lock().unwrap();
            for i in 0..ITERATIONS {
                sess.add_message(Message::user(format!("msg-{i}")));
            }
        });
        handles.push(h);
    }
    for s in [parent.clone(), child.clone()] {
        let h = std::thread::spawn(move || {
            for _ in 0..ITERATIONS {
                let _ = s.lock().unwrap().all_message_count();
            }
        });
        handles.push(h);
    }
    for h in handles {
        h.join().unwrap();
    }

    let p = parent.lock().unwrap();
    assert_eq!(p.get_all_messages().len(), p.all_message_count());
    let c = child.lock().unwrap();
    assert_eq!(c.get_all_messages().len(), c.all_message_count());
}

// Ports of `pkg/session/clone_test.go` (6 of 8 `func Test`s). N/A in Rust,
// documented in the ledger: TestClone_NilSession (Go's nil-receiver guard —
// Rust has no nil sessions) and TestClone_DeepCopiesEvalFields (Rust Session
// has no Evals/EvalResult fields; the evaluation variants are deferred).
// Go's Clone() (branch.go:72-163) is a field-by-field deep copy with clone
// helpers; Rust's derived Clone over Session/Item's owned fields is the same
// guarantee, so no `clone_session` wrapper is needed — `.clone()` is the port.

// Go `TestClone_CopiesScalarFields` (clone_test.go:19).
#[test]
fn clone_copies_scalar_fields() {
    let mut orig = Session {
        id: "sess-1".into(),
        origin: "run".into(),
        title: "title".into(),
        tools_approved: true,
        non_interactive: true,
        hide_tool_results: true,
        working_dir: "/work".into(),
        send_user_message: true,
        max_iterations: 7,
        max_consecutive_tool_calls: 3,
        max_old_tool_call_tokens: 99,
        max_tool_result_tokens: 44,
        starred: true,
        input_tokens: 11,
        output_tokens: 22,
        cost: 1.5,
        permissions: Some(PermissionsConfig {
            allow: vec!["a".into()],
            ask: vec!["k".into()],
            deny: vec!["d".into()],
        }),
        agent_model_overrides: BTreeMap::from([("root".into(), "openai/gpt-4o".into())]),
        custom_models_used: vec!["openai/gpt-4o".into()],
        attached_files: vec!["/abs/path.txt".into()],
        excluded_tools: vec!["run_skill".into()],
        disable_structured_output: true,
        agent_name: "root".into(),
        parent_id: "parent".into(),
        delegation_lineage: vec!["coordinator".into()],
        ..Session::new()
    };
    orig.add_message(Message::user("hello"));

    let mut clone = orig.clone();

    // Unlike BranchSession, Clone keeps the original identity and history.
    assert_eq!(clone.id, "sess-1");
    assert_eq!(clone.origin, "run");
    assert_eq!(clone.title, "title");
    assert!(clone.tools_approved);
    assert!(clone.non_interactive);
    assert!(clone.hide_tool_results);
    assert_eq!(clone.working_dir, "/work");
    assert_eq!(clone.max_iterations, 7);
    assert_eq!(clone.max_consecutive_tool_calls, 3);
    assert_eq!(clone.max_old_tool_call_tokens, 99);
    assert_eq!(clone.max_tool_result_tokens, 44);
    assert!(clone.starred);
    assert_eq!(clone.input_tokens, 11);
    assert_eq!(clone.output_tokens, 22);
    assert!((clone.cost - 1.5).abs() < 1e-9);
    assert!(clone.disable_structured_output);
    assert_eq!(clone.agent_name, "root");
    assert_eq!(clone.parent_id, "parent");
    assert_eq!(clone.delegation_lineage, vec!["coordinator"]);
    clone.delegation_lineage[0] = "mutated".into();
    assert_eq!(orig.delegation_lineage, vec!["coordinator"]);
    assert_eq!(clone.get_last_user_message_content(), "hello");
    let perms = clone.permissions.as_ref().unwrap();
    assert_eq!(perms.allow, vec!["a"]);
    assert_eq!(perms.ask, vec!["k"]);
    assert_eq!(perms.deny, vec!["d"]);
}

// Go `TestClone_DeepCopiesMessagesAndConfig` (clone_test.go:122). Adaptation:
// Go's `map[string]any` tool parameters are `serde_json::Value` objects here;
// the derived Clone deep-copies them (Go buys the same with cloneMessage and
// friends). `assert.NotSame`-style pointer identity has no Rust counterpart.
#[test]
fn clone_deep_copies_messages_and_config() {
    use ruagent_core::tools::{Tool, ToolAnnotations};

    let mut orig = Session {
        id: "sess-1".into(),
        permissions: Some(PermissionsConfig {
            allow: vec!["a".into()],
            ask: vec!["k".into()],
            ..Default::default()
        }),
        agent_model_overrides: BTreeMap::from([("root".into(), "m1".into())]),
        custom_models_used: vec!["m1".into()],
        attached_files: vec!["/abs/a.txt".into()],
        ..Session::new()
    };
    orig.add_message(Message {
        message: ChatMessage {
            role: MessageRole::User,
            multi_content: vec![MessagePart {
                kind: Some(MessagePartType::ImageUrl),
                text: String::new(),
                image_url: Some(MessageImageUrl {
                    url: "http://orig".into(),
                    detail: None,
                }),
                file: None,
                document: None,
            }],
            tool_definitions: vec![Tool {
                name: "read_file".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                }),
                output_schema: serde_json::json!({ "type": "string" }),
                annotations: ToolAnnotations {
                    destructive_hint: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    });

    let mut clone = orig.clone();

    // Mutate the clone's deep-copied structures; the original must not change.
    clone.permissions.as_mut().unwrap().allow[0] = "mutated".into();
    clone.permissions.as_mut().unwrap().ask[0] = "mutated".into();
    *clone.agent_model_overrides.get_mut("root").unwrap() = "mutated".into();
    clone.custom_models_used[0] = "mutated".into();
    clone.attached_files[0] = "/abs/mutated.txt".into();
    let cloned = &mut clone.messages[0].message.as_mut().unwrap().message;
    cloned.multi_content[0].image_url.as_mut().unwrap().url = "http://mutated".into();
    let tool = &mut cloned.tool_definitions[0];
    tool.parameters["type"] = serde_json::json!("mutated");
    tool.parameters["properties"]["path"]["type"] = serde_json::json!("mutated");
    tool.output_schema["type"] = serde_json::json!("mutated");
    *tool.annotations.destructive_hint.as_mut().unwrap() = false;

    let orig_part = &orig.messages[0]
        .message
        .as_ref()
        .unwrap()
        .message
        .multi_content[0];
    let orig_tool = &orig.messages[0]
        .message
        .as_ref()
        .unwrap()
        .message
        .tool_definitions[0];

    assert_eq!(orig.permissions.as_ref().unwrap().allow, vec!["a"]);
    assert_eq!(orig.permissions.as_ref().unwrap().ask, vec!["k"]);
    assert_eq!(orig.agent_model_overrides["root"], "m1");
    assert_eq!(orig.custom_models_used, vec!["m1"]);
    assert_eq!(orig.attached_files, vec!["/abs/a.txt"]);
    assert_eq!(orig_part.image_url.as_ref().unwrap().url, "http://orig");
    assert_eq!(orig_tool.parameters["type"], serde_json::json!("object"));
    assert_eq!(
        orig_tool.parameters["properties"]["path"]["type"],
        serde_json::json!("string")
    );
    assert_eq!(orig_tool.output_schema["type"], serde_json::json!("string"));
    assert_eq!(orig_tool.annotations.destructive_hint, Some(true));
}

// Go `TestClone_AppendingDoesNotAffectOriginal` (clone_test.go:185).
#[test]
fn clone_appending_does_not_affect_original() {
    let mut orig = Session::new();
    orig.add_message(Message::user("first"));

    let mut clone = orig.clone();
    clone.add_message(Message::user("second"));

    assert_eq!(orig.message_count(), 1);
    assert_eq!(clone.message_count(), 2);
    assert_eq!(orig.get_last_user_message_content(), "first");
    assert_eq!(clone.get_last_user_message_content(), "second");
}

// Go `TestClone_PreservesSubSessionAndSummary` (clone_test.go:199). The Go
// `assert.NotSame` has no Rust counterpart (owned values are never shared);
// the mutation tests pin the same independence.
#[test]
fn clone_preserves_sub_session_and_summary() {
    let mut sub = Session::new();
    sub.add_message(Message::user("sub message"));
    let mut done = cm(MessageRole::Assistant, "done");
    done.cost = 0.05;
    sub.add_message(Message {
        message: done,
        ..Default::default()
    });
    let sub_id = sub.id.clone();

    let mut orig = Session::new();
    orig.add_message(Message::user("first"));
    orig.add_live_sub_session(sub);
    orig.messages.push(Item {
        summary: "a summary".into(),
        cost: 0.25,
        ..Default::default()
    });

    let clone = orig.clone();
    assert_eq!(clone.messages.len(), 3);

    assert_eq!(
        clone.messages[0].message.as_ref().unwrap().message.content,
        "first"
    );
    let child = clone.messages[1].sub_session.as_ref().unwrap();
    assert_eq!(child.get_last_user_message_content(), "sub message");
    assert_eq!(clone.messages[2].summary, "a summary");
    assert!((clone.messages[2].cost - 0.25).abs() < 1e-9);

    // Clone preserves identity, including the live-attached provenance of an
    // AddLiveSubSession child: the child reported its own cost through its own
    // TokenUsageEvents, so the clone must keep excluding it from the embedded
    // roll-up — same ID, same live identity, same accounting.
    assert_eq!(child.id, sub_id);
    assert!(
        clone.embedded_sub_session_cost().abs() < 1e-9,
        "a live-attached child must stay excluded from the clone's embedded cost"
    );
    assert!(
        (clone.total_cost() - 0.30).abs() < 1e-9,
        "the total still counts the live child"
    );
}

// Go `TestClone_PreservesItemValueFields` (clone_test.go:233): guards against
// a clone that rebuilds items field-by-field and silently drops the per-item
// Cost / FirstKeptEntry that can ride alongside a message.
#[test]
fn clone_preserves_item_value_fields() {
    let mut orig = Session::new();
    orig.messages.push(Item {
        message: Some(Message::user("hello")),
        cost: 0.5,
        first_kept_entry: 3,
        ..Default::default()
    });

    let clone = orig.clone();
    assert_eq!(clone.messages.len(), 1);
    assert_eq!(
        clone.messages[0].message.as_ref().unwrap().message.content,
        "hello"
    );
    assert!((clone.messages[0].cost - 0.5).abs() < 1e-9);
    assert_eq!(clone.messages[0].first_kept_entry, 3);
}

// Go `TestClone_DeepCopiesErrorItem` (clone_test.go:252): guards against the
// clone sharing the *Error pointer with the original. Rust's owned
// Option<Error> makes sharing impossible; the test still pins independence.
#[test]
fn clone_deep_copies_error_item() {
    let mut orig = Session::new();
    orig.add_error(Error {
        message: "boom".into(),
        code: "model_error".into(),
        agent_name: "root".into(),
        ..Default::default()
    });

    let mut clone = orig.clone();
    assert_eq!(clone.messages.len(), 1);
    assert!(clone.messages[0].error.is_some());
    assert_eq!(clone.messages[0].error.as_ref().unwrap().message, "boom");

    clone.messages[0].error.as_mut().unwrap().message = "mutated".into();
    assert_eq!(
        orig.messages[0].error.as_ref().unwrap().message,
        "boom",
        "Error must be deep-copied"
    );
}

// Ports of `pkg/session/handoff_test.go` (1 `func Test`).

// Go `TestAgentHandoffsOptInAndClone` (handoff_test.go:9). The derived
// Clone over Session's owned fields copies `allow_agent_handoffs` /
// `handoff_agent` like Go's field-by-field Clone (branch.go:120-121), and
// the clone's later handoff leaves the fork's selection untouched.
#[test]
fn agent_handoffs_opt_in_and_clone() {
    let mut pinned = Session::new().with_agent_name("root");
    assert!(!pinned.allows_agent_handoffs());
    assert!(!pinned.try_agent_handoff("other"));

    let mut fork = Session::new().with_agent_name("root").with_agent_handoffs();
    assert!(fork.allows_agent_handoffs());
    assert!(!fork.try_agent_handoff(""));
    assert!(fork.try_agent_handoff("other"));
    assert_eq!(fork.agent_name, "root");

    let mut clone = fork.clone();
    assert!(clone.allows_agent_handoffs());
    assert_eq!(clone.handoff_agent(), "other");
    assert!(clone.try_agent_handoff("third"));
    assert_eq!(fork.handoff_agent(), "other");
}
