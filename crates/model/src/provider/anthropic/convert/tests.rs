//! Ports of the converter rows of `client_test.go`, `cache_control_test.go`,
//! `tool_deferrals_test.go`, `schema_order_test.go` (root `$defs`) and
//! `tool_result_attachments_test.go` (image rows; document rows wait for
//! `pkg/attachment`).

use super::*;
use crate::config::{ModelConfig, ModelConfigExt};
use pretty_assertions::assert_eq;
use ruagent_core::chat::MessageImageUrl;
use ruagent_core::tools::ToolCall;

pub(crate) fn test_client() -> Client {
    Client::bare(
        ModelConfig::new("anthropic", "claude-sonnet-4-5"),
        Default::default(),
    )
}

fn convert(msgs: &[Message], tools: &[Tool], beta: bool) -> Vec<Value> {
    test_client().convert_messages(msgs, tools, beta).unwrap()
}

fn sys(content: &str, cache: bool) -> Message {
    Message {
        cache_control: cache,
        ..Message::system(content)
    }
}

fn text_part(t: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: t.into(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn image_part(url: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::ImageUrl),
        text: String::new(),
        image_url: Some(MessageImageUrl {
            url: url.into(),
            detail: None,
        }),
        file: None,
        document: None,
    }
}

fn assistant_calls(content: &str, calls: Vec<ToolCall>) -> Message {
    Message {
        tool_calls: calls,
        ..Message::assistant(content)
    }
}

fn tool(name: &str, deferred: bool, at: &str) -> Tool {
    Tool {
        name: name.into(),
        parameters: json!({"type": "object"}),
        deferred,
        deferred_at_tool_call_id: at.into(),
        ..Default::default()
    }
}

fn count_breakpoints(parts: &[&Value]) -> usize {
    parts
        .iter()
        .map(|p| p.to_string().matches("\"cache_control\"").count())
        .sum()
}

#[test]
fn whitespace_messages_are_forwarded_and_system_is_extracted() {
    for beta in [false, true] {
        assert!(convert(&[Message::system("   \n\t  ")], &[], beta).is_empty());
        assert_eq!(convert(&[Message::user("   \n\t  ")], &[], beta).len(), 1);
        assert_eq!(
            convert(&[Message::assistant("  \t\n  ")], &[], beta).len(),
            1
        );
    }
}

#[test]
fn test_convert_messages_user_multi_content_keeps_image() {
    let msg = Message {
        multi_content: vec![text_part("   "), image_part("data:image/png;base64,AAAA")],
        ..Message::user("")
    };
    let out = convert(&[msg], &[], false);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["role"], "user");
    assert_eq!(
        out[0]["content"][1],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}, "cache_control": {"type": "ephemeral"}})
    );
}

#[test]
fn url_images_and_unknown_schemes() {
    let msg = Message {
        multi_content: vec![image_part("https://x/y.png"), image_part("ftp://nope")],
        ..Message::user("")
    };
    let out = convert(&[msg], &[], true);
    let content = out[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1);
    assert_eq!(
        content[0]["source"],
        json!({"type": "url", "url": "https://x/y.png"})
    );
}

#[test]
fn test_convert_messages_assistant_tool_calls_no_text_includes_tool_use() {
    let out = convert(
        &[assistant_calls(
            "   ",
            vec![ToolCall::function("tool-1", "do_thing", r#"{"x":1}"#)],
        )],
        &[],
        false,
    );
    assert_eq!(out[0]["role"], "assistant");
    let content = out[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], "tool_use");
    assert_eq!(content[1]["input"], json!({"x": 1}));
}

#[test]
fn test_system_messages_are_extracted_and_ordered() {
    let msgs = [
        Message::system(" S1 "),
        Message::user("U1"),
        Message::assistant("A1"),
        Message::system("S2"),
        Message::user(" U2 "),
    ];
    let blocks = extract_system_blocks(&msgs);
    assert_eq!(blocks, vec![text_block("S1"), text_block("S2")]);
    let out = convert(&msgs, &[], false);
    let roles: Vec<&str> = out.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
}

#[test]
fn test_extract_system_blocks_rows() {
    assert_eq!(
        extract_system_blocks(&[Message::system("You are a helpful assistant")]),
        vec![text_block("You are a helpful assistant")]
    );
    assert_eq!(
        extract_system_blocks(&[
            Message::system("   \n\t  "),
            Message::system("Valid system prompt")
        ]),
        vec![text_block("Valid system prompt")]
    );
    let multi = Message {
        multi_content: vec![text_part("Part 1"), text_part("Part 2")],
        ..Message::system("")
    };
    assert_eq!(
        extract_system_blocks(&[multi]),
        vec![text_block("Part 1"), text_block("Part 2")]
    );
    assert!(extract_system_blocks(&[sys("", true)]).is_empty());
}

#[test]
fn test_extract_system_blocks_cache_control() {
    let blocks = extract_system_blocks(&[
        sys("instructions", false),
        sys("tools", true),
        sys("date", false),
        sys("last", true),
    ]);
    let marked: Vec<bool> = blocks
        .iter()
        .map(|b| b.get("cache_control").is_some())
        .collect();
    assert_eq!(marked, [false, true, false, true]);
    assert_eq!(
        blocks[1]["cache_control"],
        json!({"type": "ephemeral"}),
        "no TTL"
    );
}

#[test]
fn test_extract_system_blocks_caps_cache_breakpoints() {
    let blocks = extract_system_blocks(&[
        sys("invariant", true),
        sys("instruction context", true),
        sys("extras", true),
    ]);
    let marked: Vec<bool> = blocks
        .iter()
        .map(|b| b.get("cache_control").is_some())
        .collect();
    assert_eq!(marked, [true, true, false]);
}

#[test]
fn test_convert_messages_group_tool_results_after_assistant_tool_use() {
    let msgs = [
        Message::user("start"),
        assistant_calls(
            "",
            vec![
                ToolCall::function("tool-1", "t1", "{}"),
                ToolCall::function("tool-2", "t2", "{}"),
            ],
        ),
        Message::tool_result("tool-1", "r1", false),
        Message::tool_result("tool-2", "r2", false),
        Message::user("ok"),
    ];
    for beta in [false, true] {
        let out = convert(&msgs, &[], beta);
        assert_eq!(out.len(), 4);
        let ids: Vec<&str> = out[2]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["tool_use_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["tool-1", "tool-2"]);
    }
}

#[test]
fn orphan_tool_results_are_dropped_on_the_standard_path_only() {
    let msgs = [
        Message::user("q"),
        Message::assistant("no tools"),
        Message::tool_result("x", "r", false),
    ];
    assert_eq!(convert(&msgs, &[], false).len(), 2);
    assert_eq!(convert(&msgs, &[], true).len(), 3);
}

#[test]
fn tool_result_wire_shape() {
    let out = convert(
        &[
            assistant_calls("", vec![ToolCall::function("c", "t", "{}")]),
            Message::tool_result("c", "  ", true),
        ],
        &[],
        false,
    );
    assert_eq!(
        out[1]["content"][0],
        json!({"type": "tool_result", "tool_use_id": "c", "content": [{"type": "text", "text": "(no output)"}], "is_error": true, "cache_control": {"type": "ephemeral"}})
    );
}

#[test]
fn test_parallel_tool_attachments_stay_in_native_results() {
    let mut r1 = Message::tool_result("c1", "shot", false);
    r1.multi_content = vec![
        text_part("see image"),
        image_part("data:image/png;base64,QUJD"),
    ];
    let mut r2 = Message::tool_result("c2", "fallback text", false);
    r2.multi_content = vec![text_part("   "), image_part("https://not-inline")];
    let msgs = [
        assistant_calls(
            "",
            vec![
                ToolCall::function("c1", "a", "{}"),
                ToolCall::function("c2", "b", "{}"),
            ],
        ),
        r1,
        r2,
    ];
    for beta in [false, true] {
        let out = convert(&msgs, &[], beta);
        assert_eq!(out.len(), 2, "one grouped user message");
        let results = out[1]["content"].as_array().unwrap();
        assert_eq!(
            results[0]["content"],
            json!([{"type": "text", "text": "see image"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "QUJD"}}])
        );
        // Never empty content: the plain text stands in.
        assert_eq!(
            results[1]["content"],
            json!([{"type": "text", "text": "fallback text"}])
        );
    }
}

#[test]
fn test_convert_tool_use_input_keeps_large_integers() {
    for (args, want) in [
        (
            r#"{"id":9007199254740993,"nested":{"ids":[1234567890123456789]}}"#,
            r#"{"id":9007199254740993,"nested":{"ids":[1234567890123456789]}}"#,
        ),
        ("[1]", "{}"),
        (r#"{"a":1} x"#, "{}"),
        ("null", "{}"),
        ("", "{}"),
    ] {
        let msgs = [
            Message::user("go"),
            assistant_calls("", vec![ToolCall::function("call_1", "get", args)]),
            Message::tool_result("call_1", "ok", false),
        ];
        for beta in [false, true] {
            let out = convert(&msgs, &[], beta);
            assert_eq!(out.len(), 3);
            assert_eq!(out[1]["content"][0]["input"].to_string(), want, "{args}");
        }
    }
}

#[test]
fn test_cache_control_accessor_coverage() {
    for (name, block, cacheable) in [
        ("text", text_block("x"), true),
        (
            "tool_use",
            json!({"type": "tool_use", "id": "1", "name": "t"}),
            true,
        ),
        (
            "tool_result",
            json!({"type": "tool_result", "tool_use_id": "1"}),
            true,
        ),
        ("image", base64_image("d", "image/png"), true),
        ("document", json!({"type": "document"}), true),
        (
            "thinking",
            json!({"type": "thinking", "signature": "sig", "thinking": "why"}),
            false,
        ),
        (
            "redacted_thinking",
            json!({"type": "redacted_thinking", "data": "sig"}),
            false,
        ),
    ] {
        assert_eq!(accepts_cache_control(&block), cacheable, "{name}");
    }
    let mut msgs = vec![
        json!({"role": "assistant", "content": [{"type": "thinking", "signature": "s", "thinking": "t"}]}),
    ];
    apply_message_cache_control(&mut msgs, 2);
    assert!(msgs[0]["content"][0].get("cache_control").is_none());
}

#[test]
fn test_supports_deferred_tools_compatibility() {
    let c = |provider: &str, model: &str, o: Value| {
        let mut cfg = ModelConfig::new(provider, model);
        cfg.provider_opts = crate::provider::anthropic::thinking::tests::opts(o);
        Client::bare(cfg, Default::default()).supports_deferred_tools()
    };
    assert!(c("anthropic", "claude-sonnet-5-5", Value::Null));
    assert!(!c("anthropic", "claude-haiku-4-5", Value::Null));
    assert!(c(
        "anthropic-proxy",
        "claude-opus-4-6",
        json!({"supports_deferred_tools": true})
    ));
}

#[test]
fn test_convert_tools_marks_only_deferred_tools() {
    let tools = convert_tools(&[tool("read", false, ""), tool("search", true, "")]).unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools[0].get("defer_loading").is_none());
    assert_eq!(tools[0]["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(tools[1]["defer_loading"], true);
    assert!(tools[1].get("cache_control").is_none());
}

#[test]
fn immediate_tools_come_first_and_all_deferred_means_none() {
    let tools = convert_tools(&[tool("late", true, ""), tool("now", false, "")]).unwrap();
    assert_eq!(tools[0]["name"], "now");
    assert_eq!(tools[1]["name"], "late");
    let tools = convert_tools(&[tool("a", true, ""), tool("b", true, "")]).unwrap();
    assert!(tools.iter().all(|t| t.get("defer_loading").is_none()));
    // hasDeferredTools is read before the reorder, so the last tool still carries the breakpoint.
    assert!(tools[0].get("cache_control").is_none());
    assert_eq!(tools[1]["cache_control"], json!({"type": "ephemeral"}));
}

#[test]
fn test_deferred_tools_are_referenced_at_their_load_point() {
    let msgs = [
        assistant_calls("", vec![ToolCall::function("call-1", "add_tool", "{}")]),
        Message::tool_result("call-1", "activated", false),
    ];
    for beta in [false, true] {
        let out = convert(&msgs, &[tool("search", true, "call-1")], beta);
        assert_eq!(
            out[1]["content"][0]["content"],
            json!([{"type": "tool_reference", "tool_name": "search"}])
        );
    }
}

#[test]
fn test_deferred_tools_anchored_at_error_result_load_upfront() {
    let msgs = [
        Message::user("plan it"),
        assistant_calls(
            "",
            vec![
                ToolCall::function("handoff-1", "handoff", "{}"),
                ToolCall::function("todos-1", "update_todos", "{}"),
            ],
        ),
        Message::tool_result("handoff-1", "handed off to planner", false),
        Message::tool_result("todos-1", "todo not found", true),
    ];
    for (beta_opt, beta) in [
        (Value::Null, false),
        (json!({"interleaved_thinking": true}), true),
    ] {
        for (at, want_deferred) in [("todos-1", false), ("handoff-1", true)] {
            let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-5");
            cfg.provider_opts = crate::provider::anthropic::thinking::tests::opts(beta_opt.clone());
            let c = Client::bare(cfg, Default::default());
            let req = c
                .build_request(&msgs, &[tool("read", false, ""), tool("plan", true, at)])
                .unwrap();
            assert_eq!(req.beta, beta);
            let body = Value::Object(req.body).to_string();
            assert!(body.contains(r#""name":"plan""#));
            assert!(body.contains("todo not found"));
            assert_eq!(
                body.contains(r#""defer_loading":true"#),
                want_deferred,
                "{at}"
            );
            assert_eq!(
                body.contains(r#""tool_name":"plan""#),
                want_deferred,
                "{at}"
            );
        }
    }
}

#[test]
fn test_deferred_tools_keep_single_message_cache_breakpoint() {
    let msgs = [
        Message::user("first"),
        Message::assistant("second"),
        Message::user("third"),
    ];
    for beta in [false, true] {
        let with = Value::Array(convert(&msgs, &[tool("search", true, "")], beta));
        assert_eq!(count_breakpoints(&[&with]), 1);
        let without = Value::Array(convert(&msgs, &[], beta));
        assert_eq!(count_breakpoints(&[&without]), 2);
    }
}

#[test]
fn test_request_stays_within_cache_breakpoint_limit() {
    let msgs = [
        sys("invariant instructions", true),
        sys("instruction context", true),
        sys("dynamic context", true),
        Message::user("first"),
        Message::assistant("second"),
        Message::user("third"),
    ];
    for tools in [
        vec![],
        vec![tool("read", false, ""), tool("search", true, "")],
    ] {
        let system = Value::Array(extract_system_blocks(&msgs));
        let converted_tools = Value::Array(convert_tools(&tools).unwrap());
        for beta in [false, true] {
            let converted = Value::Array(convert(&msgs, &tools, beta));
            assert!(count_breakpoints(&[&system, &converted_tools, &converted]) <= 4);
        }
    }
}

#[test]
fn test_convert_parameters_to_schema() {
    let params = json!({
        "type": "object",
        "description": "kept: the SDK param type's ExtraFields re-emit it",
        "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
        "required": ["path"],
        "$defs": {"X": {"type": "string"}},
        "additionalProperties": false
    });
    let got = convert_parameters_to_schema(&params).unwrap();
    assert_eq!(
        got,
        json!({
            "type": "object",
            "description": "kept: the SDK param type's ExtraFields re-emit it",
            "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
            "required": ["path"],
            "$defs": {"X": {"type": "string"}},
            "additionalProperties": false
        })
    );
    let keys: Vec<&String> = got["properties"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["path", "content"], "declaration order kept");
    assert_eq!(
        convert_parameters_to_schema(&Value::Null).unwrap(),
        json!({"type": "object", "properties": {}})
    );
}

#[test]
fn parse_image_data_url_rows() {
    assert_eq!(
        parse_image_data_url("data:image/gif;base64,R0"),
        Some(("R0", "image/gif"))
    );
    assert_eq!(
        parse_image_data_url("data:application/x;base64,AA"),
        Some(("AA", "image/jpeg"))
    );
    assert_eq!(parse_image_data_url("data:nocomma"), None);
    assert_eq!(parse_image_data_url("https://x"), None);
}

#[test]
fn flattened_thinking_is_sent_only_with_a_signature() {
    let mut m = Message::assistant("answer");
    m.reasoning_content = "why".into();
    let out = convert(&[Message::user("q"), m.clone()], &[], false);
    assert_eq!(out[1]["content"].as_array().unwrap().len(), 1);
    m.thinking_signature = "sig".into();
    let out = convert(&[Message::user("q"), m], &[], false);
    assert_eq!(
        out[1]["content"][0],
        json!({"type": "thinking", "signature": "sig", "thinking": "why"})
    );
}

#[test]
fn edited_turn_in_active_tool_loop_cannot_drop_thinking() {
    // Go TestRecoveredContentTextEdits "ambiguous text edit": refused inside
    // the active tool loop of a thinking request, flattened after a new user turn.
    let mut turn = assistant_calls("edited", vec![ToolCall::function("t1", "read", "{}")]);
    turn.reasoning_content = "plan".into();
    turn.provider_state = Some(ruagent_core::chat::ProviderState {
        provider: "anthropic".into(),
        version: 1,
        content: json!([{"type":"text","text":"before"},{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"after"},{"type":"tool_use","id":"t1","name":"read","input":{}}]),
        content_hash: "stale".into(),
        ..Default::default()
    });
    let mut cfg = ModelConfig::new("anthropic", "claude-fable-5-1");
    cfg.thinking_budget = None;
    let c = Client::bare(cfg, Default::default());
    let msgs = [
        Message::user("q"),
        turn.clone(),
        Message::tool_result("t1", "r", false),
    ];
    let err = c
        .convert_messages(&msgs, &[], true)
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot be replayed"), "{err}");
    let msgs = [
        Message::user("q"),
        turn,
        Message::tool_result("t1", "r", false),
        Message::user("next"),
    ];
    let out = c.convert_messages(&msgs, &[], true).unwrap();
    let mut content = out[1]["content"].clone();
    for b in content.as_array_mut().unwrap() {
        b.as_object_mut().unwrap().remove("cache_control");
    }
    assert_eq!(
        content,
        json!([{"type":"text","text":"edited"},{"type":"tool_use","id":"t1","name":"read","input":{}}])
    );
}
