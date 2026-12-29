//! Port of `conversation_updates_test.go`. The Go harness drives
//! `applyConversationUpdates` on typed SDK params; here it drives
//! [`apply_conversation_updates`] on the JSON body the client builds.

use pretty_assertions::assert_eq;
use ruagent_core::chat::{CompactionResult, Message, MessageRole, ProviderState};
use ruagent_core::tools::{Tool, ToolCall};
use serde_json::{json, Map, Value};

use super::*;
use crate::config::{ModelConfig, ModelConfigExt};
use crate::provider::anthropic::convert::convert_tools;
use crate::provider::anthropic::replay::replay_content;
use crate::provider::anthropic::thinking::BETA_INTERLEAVED_THINKING;
use crate::provider::provider_state::attach_provider_state;

/// Go `cuHarness`.
struct Harness {
    model: String,
    hist: Vec<Message>,
}

/// Go `cuTurn`.
#[derive(Clone, Debug)]
pub(crate) struct Turn {
    body: Map<String, Value>,
    betas: Vec<String>,
    result: ConversationUpdateResult,
}

impl Turn {
    fn wire(&self) -> Value {
        Value::Object(self.body.clone())
    }
}

/// Go `cuTool`.
pub(crate) fn cu_tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        description: format!("Tool {name}"),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        ..Default::default()
    }
}

fn cu_tools(names: &[&str]) -> Vec<Tool> {
    names.iter().map(|n| cu_tool(n)).collect()
}

fn tool_call(id: &str, name: &str) -> ToolCall {
    ToolCall::function(id, name, r#"{"path":"a"}"#)
}

impl Harness {
    fn new(model: &str) -> Self {
        Self {
            model: model.into(),
            hist: Vec::new(),
        }
    }

    /// Go `buildParams`.
    fn build(
        &self,
        system: &[&str],
        tools: &[Tool],
        effort: &str,
    ) -> (Map<String, Value>, Vec<String>) {
        let converted = Client::bare(ModelConfig::new("anthropic", ""), Default::default())
            .convert_messages(&self.hist, &[], true)
            .unwrap();
        let sys: Vec<Value> = system
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut b = json!({"type": "text", "text": t});
                if i + 1 == system.len() {
                    b["cache_control"] = json!({"type": "ephemeral"});
                }
                b
            })
            .collect();
        let mut body = Map::new();
        body.insert("model".into(), json!(self.model));
        body.insert("max_tokens".into(), json!(1024));
        if !sys.is_empty() {
            body.insert("system".into(), Value::Array(sys));
        }
        body.insert("messages".into(), Value::Array(converted));
        body.insert("tools".into(), Value::Array(convert_tools(tools).unwrap()));
        if !effort.is_empty() {
            body.insert("output_config".into(), json!({"effort": effort}));
        }
        (body, vec![BETA_INTERLEAVED_THINKING.to_owned()])
    }

    /// Go `apply`.
    fn apply(&self, params: (Map<String, Value>, Vec<String>), transient: &[&str]) -> Result<Turn> {
        let (mut body, mut betas) = params;
        let result = apply_conversation_updates(
            &self.model,
            &mut body,
            &mut betas,
            &self.hist,
            transient.iter().map(|t| t.to_string()).collect(),
        )?;
        Ok(Turn {
            body,
            betas,
            result,
        })
    }

    /// Go `turn`.
    fn turn(&self, system: &[&str], tools: &[Tool], effort: &str, transient: &[&str]) -> Turn {
        self.apply(self.build(system, tools, effort), transient)
            .unwrap()
    }

    fn user(&mut self, text: &str) {
        self.hist.push(Message::user(text));
    }

    /// Go `reply`: records the raw response so the converter replays it.
    fn reply(&mut self, turn: &Turn, text: &str, calls: &[ToolCall]) {
        let reasoning = format!("thinking about {text}");
        let mut blocks =
            vec![json!({"type": "thinking", "thinking": reasoning, "signature": "sig"})];
        if !text.is_empty() {
            blocks.push(json!({"type": "text", "text": text}));
        }
        for c in calls {
            let input: Value = serde_json::from_str(&c.function.arguments).unwrap();
            blocks.push(
                json!({"type": "tool_use", "id": c.id, "name": c.function.name, "input": input}),
            );
        }
        let mut msg = Message {
            role: MessageRole::Assistant,
            content: text.into(),
            reasoning_content: reasoning,
            tool_calls: calls.to_vec(),
            ..Default::default()
        };
        let state = ProviderState {
            provider: PROVIDER_STATE_NAME.into(),
            message_id: "msg".into(),
            content: Value::Array(blocks),
            ..Default::default()
        };
        attach_provider_state(
            &mut msg,
            with_request_context(Some(state), turn.result.request_context.as_ref()),
        );
        self.hist.push(msg);
    }

    fn tool_result(&mut self, id: &str, text: &str) {
        self.hist.push(Message::tool_result(id, text, false));
    }
}

fn arr(body: &Value, key: &str) -> Vec<Value> {
    body.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Go `systemTexts`.
pub(crate) fn system_texts(body: &Value) -> Vec<String> {
    arr(body, "system")
        .iter()
        .map(|b| b["text"].as_str().unwrap().to_owned())
        .collect()
}

/// Go `toolNames`.
pub(crate) fn tool_names(body: &Value) -> Vec<String> {
    arr(body, "tools")
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Go `systemMessages`.
fn system_messages(body: &Value) -> Vec<Value> {
    arr(body, "messages")
        .into_iter()
        .filter(|m| m["role"] == "system")
        .collect()
}

/// Go `roles`.
pub(crate) fn roles(body: &Value) -> Vec<String> {
    arr(body, "messages")
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_owned())
        .collect()
}

/// Go `blockSummary`.
pub(crate) fn block_summary(msg: &Value) -> Vec<String> {
    arr(msg, "content")
        .iter()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => Some(format!("text:{}", b["text"].as_str().unwrap())),
            Some("tool_addition") => Some(format!("add:{}", b["tool"]["name"].as_str().unwrap())),
            Some("tool_removal") => Some(format!("remove:{}", b["tool"]["name"].as_str().unwrap())),
            _ => None,
        })
        .collect()
}

/// Go `decodeContext`.
pub(crate) fn decode_context(raw: &Option<Value>) -> ConversationContext {
    serde_json::from_value(raw.clone().expect("a recorded context")).unwrap()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn interleaved() -> Vec<String> {
    s(&[BETA_INTERLEAVED_THINKING])
}

#[test]
fn test_conversation_updates_first_turn_keeps_baseline() {
    let mut h = Harness::new("claude-opus-5");
    h.user("hi");
    let turn = h.turn(&["A", "B"], &cu_tools(&["read", "write"]), "high", &[]);
    let body = turn.wire();

    assert!(!turn.result.reset);
    assert_eq!(system_texts(&body), s(&["A", "B"]));
    assert_eq!(tool_names(&body), s(&["read", "write"]));
    assert_eq!(body["output_config"]["effort"], "high");
    assert_eq!(roles(&body), s(&["user"]));
    assert_eq!(
        turn.betas,
        interleaved(),
        "no conditional beta without updates"
    );

    let cc = decode_context(&turn.result.request_context);
    let b = cc.baseline.expect("baseline");
    assert_eq!(b.system.len(), 2);
    assert_eq!(b.tools.len(), 2);
    assert_eq!(b.effort, "high");
    assert!(cc.update.is_none());
    assert_eq!(turn.result.request_context, turn.result.compaction_context);

    // The system block keeps its cache breakpoint; tools never carry one.
    assert!(body["system"][1].get("cache_control").is_some());
    for t in arr(&body, "tools") {
        assert!(t.get("cache_control").is_none());
    }
}

#[test]
fn test_conversation_updates_repeat_request_deterministic() {
    let mut h = Harness::new("claude-opus-5");
    h.user("hi");
    let first = h.turn(&["A"], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&first, "ok", &[]);
    h.user("next");

    let one = h.turn(&["A", "B"], &cu_tools(&["read"]), "low", &["remind"]);
    let two = h.turn(&["A", "B"], &cu_tools(&["read"]), "low", &["remind"]);
    assert_eq!(one.wire().to_string(), two.wire().to_string());
    assert_eq!(one.result.request_context, two.result.request_context);
    assert_eq!(one.betas, two.betas);
    assert!(!one.result.reset);
}

#[test]
fn test_conversation_updates_appended_system() {
    let mut h = Harness::new("claude-opus-5");
    let read = cu_tools(&["read"]);
    h.user("u1");
    let t1 = h.turn(&["A", "B"], &read, "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");

    let t2 = h.turn(&["A", "B", "C"], &read, "", &[]);
    let b2 = t2.wire();
    assert!(!t2.result.reset);
    assert_eq!(
        system_texts(&b2),
        s(&["A", "B"]),
        "top-level system is the baseline, byte for byte"
    );
    assert_eq!(t1.body["system"], t2.body["system"]);
    assert_eq!(roles(&b2), s(&["user", "assistant", "user", "system"]));
    assert_eq!(block_summary(&system_messages(&b2)[0]), s(&["text:C"]));
    assert!(system_messages(&b2)[0].get("clear_at").is_none());
    assert_eq!(
        decode_context(&t2.result.request_context)
            .update
            .unwrap()
            .texts,
        s(&["C"])
    );
    assert_eq!(t2.betas, interleaved(), "plain text needs no beta");
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    let t3 = h.turn(&["A", "B", "C"], &read, "", &[]);
    assert!(!t3.result.reset);
    assert_eq!(
        roles(&t3.wire()),
        s(&["user", "assistant", "user", "system", "assistant", "user"]),
        "C replays before the assistant turn it preceded"
    );
    assert!(t3.result.request_context.is_none(), "nothing new to record");
    h.reply(&t3, "a3", &[]);
    h.user("u4");

    let t4 = h.turn(&["A", "B", "C", "D"], &read, "", &[]);
    let b4 = t4.wire();
    assert_eq!(
        roles(&b4),
        s(&[
            "user",
            "assistant",
            "user",
            "system",
            "assistant",
            "user",
            "assistant",
            "user",
            "system"
        ])
    );
    assert_eq!(block_summary(&system_messages(&b4)[1]), s(&["text:D"]));
    assert_eq!(system_texts(&b4), s(&["A", "B"]));
}

#[test]
fn test_conversation_updates_system_replacement_resets() {
    let mut h = Harness::new("claude-opus-5");
    let read = cu_tools(&["read"]);
    h.user("u1");
    let t1 = h.turn(&["A", "B"], &read, "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");
    let t2 = h.turn(&["A", "B", "C"], &read, "", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    for sys in [&["A", "X", "C"][..], &["A"], &["A", "B"]] {
        let t3 = h.apply(h.build(sys, &read, ""), &[]).unwrap();
        assert!(t3.result.reset, "{sys:?}");
        assert_eq!(
            system_texts(&t3.wire()),
            s(sys),
            "the current system is sent"
        );
        assert!(
            system_messages(&t3.wire()).is_empty(),
            "recorded updates are dropped with the old baseline"
        );
        let cc = decode_context(&t3.result.request_context);
        assert_eq!(cc.baseline.unwrap().system.len(), sys.len());
    }

    let t3 = h.turn(&["A", "X", "C"], &read, "", &[]);
    h.reply(&t3, "a3", &[]);
    h.user("u4");
    let t4 = h.turn(&["A", "X", "C"], &read, "", &[]);
    assert!(
        !t4.result.reset,
        "the reset baseline is stable from then on"
    );
    assert!(system_messages(&t4.wire()).is_empty());
}

#[test]
fn test_conversation_updates_tool_add_remove() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&[], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");

    let t2 = h.turn(&[], &cu_tools(&["read"]), "", &[]);
    assert!(!t2.result.reset);
    assert_eq!(
        t1.body["tools"], t2.body["tools"],
        "the tools array never changes for a removal"
    );
    assert_eq!(
        block_summary(&system_messages(&t2.wire())[0]),
        s(&["remove:write"])
    );
    assert!(t2
        .betas
        .contains(&BETA_MID_CONVERSATION_TOOL_CHANGES.to_owned()));
    assert_eq!(
        decode_context(&t2.result.request_context)
            .update
            .unwrap()
            .remove_tools,
        s(&["write"])
    );
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    let t3 = h.turn(&[], &cu_tools(&["read", "write"]), "", &[]);
    assert_eq!(t1.body["tools"], t3.body["tools"]);
    let msgs = system_messages(&t3.wire());
    assert_eq!(msgs.len(), 2);
    assert_eq!(block_summary(&msgs[0]), s(&["remove:write"]));
    assert_eq!(
        block_summary(&msgs[1]),
        s(&["add:write"]),
        "a re-added declared tool is re-offered"
    );
    h.reply(&t3, "a3", &[]);
    h.user("u4");

    let t4 = h.turn(&[], &cu_tools(&["read", "write", "search"]), "", &[]);
    let b4 = t4.wire();
    assert!(!t4.result.reset);
    assert_eq!(
        tool_names(&b4),
        s(&["read", "write", "search"]),
        "a new tool is declared at the end"
    );
    assert_eq!(
        arr(&t1.wire(), "tools")[..],
        arr(&b4, "tools")[..2],
        "the baseline tools are untouched"
    );
    assert_eq!(
        b4["tools"][2]["defer_loading"], true,
        "declared withheld until the addition"
    );
    assert_eq!(block_summary(&system_messages(&b4)[2]), s(&["add:search"]));
    let update = decode_context(&t4.result.request_context).update.unwrap();
    assert_eq!(update.declare_tools.len(), 1);
    assert_eq!(update.add_tools, s(&["search"]));
    h.reply(&t4, "a4", &[]);
    h.user("u5");

    let t5 = h.turn(&[], &cu_tools(&["read", "write", "search"]), "", &[]);
    assert_eq!(
        t4.body["tools"], t5.body["tools"],
        "the extended tools array is stable"
    );
    assert_eq!(system_messages(&t5.wire()).len(), 3);
    assert_eq!(roles(&t5.wire()).last().unwrap(), "user");
    assert!(t5.result.request_context.is_none());
    h.reply(&t5, "a5", &[]);
    h.user("u6");

    let t6 = h.turn(&[], &cu_tools(&["search"]), "", &[]);
    assert_eq!(
        block_summary(&system_messages(&t6.wire())[3]),
        s(&["remove:read", "remove:write"]),
        "removals follow declaration order"
    );
}

#[test]
fn test_conversation_updates_tool_definition_change_resets() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&[], &cu_tools(&["read"]), "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");

    let mut changed = cu_tool("read");
    changed.description = "Reads a file, now with a longer description".into();
    let t2 = h.turn(&[], &[changed.clone()], "", &[]);
    assert!(t2.result.reset);
    assert_eq!(t2.body["tools"][0]["description"], changed.description);
    assert!(system_messages(&t2.wire()).is_empty());
}

fn deferred_write() -> Vec<Tool> {
    let mut tools = cu_tools(&["read", "write"]);
    tools[1].deferred = true;
    tools[1].deferred_at_tool_call_id = "c1".into();
    tools
}

#[test]
fn test_conversation_updates_deferral_and_cache_control_do_not_reset() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&[], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&t1, "a1", &[tool_call("c1", "read")]);
    h.tool_result("c1", "contents");

    // The runtime later defers write, which moves the tool-list cache
    // breakpoint onto read and adds defer_loading.
    let params = h.build(&[], &deferred_write(), "");
    assert!(Value::Object(params.0.clone())
        .to_string()
        .contains(r#""cache_control""#));
    let t2 = h.apply(params, &[]).unwrap();
    assert!(!t2.result.reset);
    assert!(system_messages(&t2.wire()).is_empty());
    assert_eq!(
        t1.body["tools"], t2.body["tools"],
        "baseline bytes are resent"
    );
}

/// A baseline fixed while the runtime had a tool deferred must not carry
/// the deferral: the tool_reference that loads it can be dropped later.
#[test]
fn test_conversation_updates_baseline_tools_are_always_loaded() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&["A"], &cu_tools(&["read"]), "", &[]);
    h.reply(&t1, "a1", &[tool_call("c1", "read")]);
    h.tool_result("c1", "x");

    let params = h.build(&["B"], &deferred_write(), "");
    assert!(Value::Object(params.0.clone())
        .to_string()
        .contains(r#""defer_loading":true"#));
    let t2 = h.apply(params, &[]).unwrap();
    assert!(t2.result.reset, "the system rewrite restarts the baseline");
    for t in arr(&t2.wire(), "tools") {
        assert!(t.get("defer_loading").is_none());
    }
    for raw in decode_context(&t2.result.request_context)
        .baseline
        .unwrap()
        .tools
    {
        assert!(!raw.to_string().contains("defer_loading"));
    }
    h.reply(&t2, "a2", &[]);

    // After a restart nothing is deferred and the load point is gone.
    h.hist.drain(1..3);
    h.user("u2");
    let t3 = h.turn(&["B"], &cu_tools(&["read", "write"]), "", &[]);
    assert!(!t3.result.reset);
    assert_eq!(t2.body["tools"], t3.body["tools"], "write stays loaded");
    assert!(system_messages(&t3.wire()).is_empty());

    // A tool declared after the baseline is deferred until its addition.
    h.reply(&t3, "a3", &[]);
    h.user("u3");
    let t4 = h.turn(&["B"], &cu_tools(&["read", "write", "search"]), "", &[]);
    assert!(!t4.result.reset);
    assert_eq!(t4.body["tools"][2]["defer_loading"], true);
    assert_eq!(
        block_summary(&system_messages(&t4.wire())[0]),
        s(&["add:search"])
    );
}

#[test]
fn test_conversation_updates_effort_change() {
    let read = cu_tools(&["read"]);
    // per-message effort on Opus 5
    {
        let mut h = Harness::new("claude-opus-5");
        h.user("u1");
        let t1 = h.turn(&[], &read, "high", &[]);
        h.reply(&t1, "a1", &[]);
        h.user("u2");

        let t2 = h.turn(&[], &read, "low", &[]);
        let b2 = t2.wire();
        assert!(!t2.result.reset);
        assert_eq!(
            b2["output_config"]["effort"], "high",
            "top-level effort stays at the baseline"
        );
        let msgs = system_messages(&b2);
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0]["content"],
            json!([]),
            "effort-only messages carry empty content"
        );
        assert_eq!(msgs[0]["output_config"], json!({"effort": "low"}));
        assert!(t2
            .betas
            .contains(&BETA_MID_CONVERSATION_OUTPUT_CONFIG.to_owned()));
        assert!(!t2
            .betas
            .contains(&BETA_MID_CONVERSATION_TOOL_CHANGES.to_owned()));
        h.reply(&t2, "a2", &[]);
        h.user("u3");

        let t3 = h.turn(&[], &read, "low", &[]);
        assert_eq!(
            system_messages(&t3.wire()).len(),
            1,
            "the recorded change replays, nothing new is added"
        );
        assert!(t3.result.request_context.is_none());
        h.reply(&t3, "a3", &[]);
        h.user("u4");

        let t4 = h.turn(&[], &read, "", &[]);
        assert!(
            t4.result.reset,
            "the model default cannot be named in a system message"
        );
        assert!(t4.body.get("output_config").is_none());
        assert!(system_messages(&t4.wire()).is_empty());
    }
    // top-level reset on Opus 4.8
    {
        let mut h = Harness::new("claude-opus-4-8");
        h.user("u1");
        let t1 = h.turn(&[], &read, "high", &[]);
        h.reply(&t1, "a1", &[]);
        h.user("u2");
        let t2 = h.turn(&[], &read, "low", &[]);
        assert!(t2.result.reset);
        assert_eq!(t2.body["output_config"]["effort"], "low");
        assert!(system_messages(&t2.wire()).is_empty());
    }
    // recorded per-message effort does not survive a model switch
    {
        let mut h = Harness::new("claude-opus-5");
        h.user("u1");
        let t1 = h.turn(&[], &read, "high", &[]);
        h.reply(&t1, "a1", &[]);
        h.user("u2");
        let t2 = h.turn(&[], &read, "low", &[]);
        assert_eq!(
            decode_context(&t2.result.request_context)
                .update
                .unwrap()
                .effort,
            "low"
        );
        h.reply(&t2, "a2", &[]);
        h.user("u3");

        h.model = "claude-opus-4-8".into();
        let t3 = h.turn(&[], &read, "low", &[]);
        assert!(t3.result.reset);
        assert!(
            system_messages(&t3.wire()).is_empty(),
            "the effort message is not replayed"
        );
        assert_eq!(t3.body["output_config"]["effort"], "low");
    }
    // unset is the model default, not a level
    {
        let mut h = Harness::new("claude-fable-5-1");
        h.user("u1");
        let t1 = h.turn(&[], &read, "", &[]);
        assert!(t1.body.get("output_config").is_none());
        h.reply(&t1, "a1", &[]);
        h.user("u2");

        let t2 = h.turn(&[], &read, "high", &[]);
        assert!(!t2.result.reset);
        assert!(
            t2.body.get("output_config").is_none(),
            "the baseline keeps the default"
        );
        assert_eq!(
            system_messages(&t2.wire())[0]["output_config"],
            json!({"effort": "high"}),
            "an explicit level is sent explicitly"
        );
        h.reply(&t2, "a2", &[]);
        h.user("u3");

        let t3 = h.turn(&[], &read, "", &[]);
        assert!(
            t3.result.reset,
            "back to the default is a reset, not an assumed level"
        );
        assert!(t3.body.get("output_config").is_none());
        assert!(system_messages(&t3.wire()).is_empty());
    }
}

#[test]
fn test_conversation_updates_invalid_placement() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&[], &cu_tools(&["read", "write"]), "high", &[]);
    h.reply(&t1, "a1", &[]);
    // No trailing user turn: the history ends with the assistant.

    let t2 = h.turn(&[], &cu_tools(&["read"]), "high", &[]);
    assert!(
        t2.result.reset,
        "a content update cannot follow an assistant turn"
    );
    assert_eq!(tool_names(&t2.wire()), s(&["read"]));
    assert!(system_messages(&t2.wire()).is_empty());

    let t3 = h.turn(&[], &cu_tools(&["read", "write"]), "low", &[]);
    assert!(
        !t3.result.reset,
        "an effort-only update is accepted anywhere"
    );
    assert_eq!(roles(&t3.wire()), s(&["user", "assistant", "system"]));

    let err = h
        .apply(
            h.build(&[], &cu_tools(&["read", "write"]), "high"),
            &["remind"],
        )
        .unwrap_err();
    assert!(err.to_string().contains("end with a user turn"), "{err}");
}

#[test]
fn test_conversation_updates_transient_messages() {
    let mut h = Harness::new("claude-fable-5-1");
    h.user("u1");

    let t1 = h.turn(&[], &cu_tools(&["read"]), "", &["batch your reads"]);
    let b1 = t1.wire();
    assert!(!t1.result.reset);
    assert_eq!(roles(&b1), s(&["user", "system"]));
    let msg = &system_messages(&b1)[0];
    assert_eq!(msg["clear_at"], "next_user_message");
    assert_eq!(block_summary(msg), s(&["text:batch your reads"]));
    assert!(msg.get("output_config").is_none());
    assert!(t1
        .betas
        .contains(&BETA_MID_CONVERSATION_SYSTEM_CLEAR_AT.to_owned()));
    let cc = decode_context(&t1.result.request_context);
    assert!(cc.baseline.is_some());
    assert_eq!(cc.update.unwrap().transient, s(&["batch your reads"]));
    h.reply(&t1, "a1", &[tool_call("c1", "read")]);
    h.tool_result("c1", "data");

    let t2 = h.turn(&[], &cu_tools(&["read"]), "", &["batch your reads"]);
    let b2 = t2.wire();
    assert_eq!(
        roles(&b2),
        s(&["user", "system", "assistant", "user", "system"])
    );
    let msgs = system_messages(&b2);
    assert_eq!(
        msgs[0],
        system_messages(&b1)[0],
        "a cleared reminder is resent verbatim"
    );
    assert_eq!(msgs[1]["clear_at"], "next_user_message");
    h.reply(&t2, "a2", &[]);
    h.user("u2");

    let t3 = h.turn(&[], &cu_tools(&["write"]), "", &["stay terse"]);
    let msgs = system_messages(&t3.wire());
    assert_eq!(msgs.len(), 4);
    assert_eq!(
        block_summary(&msgs[2]),
        s(&["add:write", "remove:read"]),
        "persistent update precedes the transient one"
    );
    assert!(msgs[2].get("clear_at").is_none());
    assert_eq!(block_summary(&msgs[3]), s(&["text:stay terse"]));
    assert_eq!(msgs[3]["clear_at"], "next_user_message");
    assert!(msgs[3]["content"][0].get("cache_control").is_none());
}

#[test]
fn test_conversation_updates_session_reload() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&["A"], &cu_tools(&["read", "write"]), "high", &["r1"]);
    h.reply(&t1, "a1", &[tool_call("c1", "read")]);
    h.tool_result("c1", "x");
    let t2 = h.turn(&["A", "B"], &cu_tools(&["read"]), "low", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u2");
    let t3 = h.turn(&["A", "B"], &cu_tools(&["read", "search"]), "low", &[]);
    h.reply(&t3, "a3", &[]);
    h.user("u3");

    let live = h.turn(&["A", "B"], &cu_tools(&["read", "search"]), "low", &[]);

    let data = serde_json::to_string(&h.hist).unwrap();
    let mut reloaded = Harness::new(&h.model);
    reloaded.hist = serde_json::from_str(&data).unwrap();
    let after = reloaded.turn(&["A", "B"], &cu_tools(&["read", "search"]), "low", &[]);

    assert_eq!(live.wire().to_string(), after.wire().to_string());
    assert_eq!(live.betas, after.betas);
    assert!(!after.result.reset);
}

#[test]
fn test_conversation_updates_independent_histories_on_shared_client() {
    let mut a = Harness::new("claude-opus-5");
    let mut b = Harness::new("claude-opus-5");
    a.user("a1");
    b.user("b1");

    let ta = a.turn(&["SA"], &cu_tools(&["read"]), "", &[]);
    let tb = b.turn(&["SB"], &cu_tools(&["write", "search"]), "low", &[]);
    a.reply(&ta, "ra", &[]);
    b.reply(&tb, "rb", &[]);
    a.user("a2");
    b.user("b2");

    let ta2 = a.turn(&["SA", "SA2"], &cu_tools(&["read", "write"]), "", &[]);
    let tb2 = b.turn(&["SB"], &cu_tools(&["write"]), "low", &[]);
    assert!(!ta2.result.reset);
    assert!(!tb2.result.reset);
    assert_eq!(system_texts(&ta2.wire()), s(&["SA"]));
    assert_eq!(tool_names(&ta2.wire()), s(&["read", "write"]));
    assert_eq!(
        block_summary(&system_messages(&ta2.wire())[0]),
        s(&["text:SA2", "add:write"])
    );
    assert_eq!(system_texts(&tb2.wire()), s(&["SB"]));
    assert_eq!(tool_names(&tb2.wire()), s(&["write", "search"]));
    assert_eq!(
        block_summary(&system_messages(&tb2.wire())[0]),
        s(&["remove:search"])
    );
}

#[test]
fn test_conversation_updates_prefix_edit() {
    let mut h = Harness::new("claude-opus-5");
    let read = cu_tools(&["read"]);
    h.user("u1");
    let t1 = h.turn(&["A"], &read, "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");
    let t2 = h.turn(&["A", "C"], &read, "", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u3");
    let t3 = h.turn(&["A", "C", "D"], &read, "", &[]);
    h.reply(&t3, "a3", &[]);

    // The user edits u3: everything from there on is dropped and resent.
    h.hist.truncate(4);
    h.user("u3 edited");

    let edited = h.turn(&["A", "C"], &read, "", &[]);
    assert!(!edited.result.reset);
    assert_eq!(
        roles(&edited.wire()),
        s(&["user", "assistant", "user", "system", "assistant", "user"])
    );
    assert_eq!(
        block_summary(&system_messages(&edited.wire())[0]),
        s(&["text:C"])
    );
    assert!(edited.result.request_context.is_none());

    let grown = h.turn(&["A", "C", "D"], &read, "", &[]);
    assert_eq!(
        block_summary(&system_messages(&grown.wire())[1]),
        s(&["text:D"]),
        "D is a fresh update again, not a replay"
    );

    // Editing u1 leaves no assistant record: a fresh conversation.
    h.hist.clear();
    h.user("u1 edited");
    let fresh = h.turn(&["A", "C"], &read, "", &[]);
    assert!(!fresh.result.reset);
    assert_eq!(system_texts(&fresh.wire()), s(&["A", "C"]));
    assert!(decode_context(&fresh.result.request_context)
        .baseline
        .is_some());
}

fn summary_message(provider: &str, request_context: Option<Value>) -> Message {
    Message {
        role: MessageRole::User,
        content: "Session Summary: ...".into(),
        compaction: Some(CompactionResult {
            provider: provider.into(),
            summary: "...".into(),
            request_context,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn test_conversation_updates_compaction_baseline() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&["A"], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");
    let t2 = h.turn(&["A", "C"], &cu_tools(&["read"]), "low", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    // The compaction request is the conversation request itself.
    let compaction = h.turn(&["A", "C"], &cu_tools(&["read"]), "low", &[]);
    assert_eq!(system_texts(&compaction.wire()), s(&["A"]));
    assert_eq!(system_messages(&compaction.wire()).len(), 1);
    let cc = decode_context(&compaction.result.compaction_context);
    let b = cc.baseline.unwrap();
    assert_eq!(
        b.system.len(),
        2,
        "the compaction baseline is the current prefix"
    );
    assert_eq!(b.tools.len(), 1);
    assert_eq!(b.effort, "low");

    // Continue from the summary: the summary message carries the baseline.
    h.hist = vec![summary_message(
        PROVIDER_STATE_NAME,
        compaction.result.compaction_context.clone(),
    )];
    h.user("u4");
    let cont = h.turn(&["A", "C"], &cu_tools(&["read"]), "low", &[]);
    assert!(
        !cont.result.reset,
        "the compaction context is the baseline, no replayed events"
    );
    assert_eq!(system_texts(&cont.wire()), s(&["A", "C"]));
    assert_eq!(tool_names(&cont.wire()), s(&["read"]));
    assert_eq!(cont.body["output_config"]["effort"], "low");
    assert!(system_messages(&cont.wire()).is_empty());
    assert!(cont.result.request_context.is_none());
    h.reply(&cont, "a4", &[]);
    h.user("u5");

    let next = h.turn(&["A", "C"], &cu_tools(&["read", "write"]), "low", &[]);
    assert!(!next.result.reset);
    assert_eq!(
        tool_names(&next.wire()),
        s(&["read", "write"]),
        "write is new to this baseline"
    );
    assert_eq!(
        block_summary(&system_messages(&next.wire())[0]),
        s(&["add:write"])
    );

    // A foreign compaction result is ignored: the orphaned record is
    // dropped and the turn starts fresh.
    h.hist[0].compaction.as_mut().unwrap().provider = "openai".into();
    let foreign = h.turn(&["A", "C"], &cu_tools(&["read", "write"]), "low", &[]);
    assert!(!foreign.result.reset);
    assert!(system_messages(&foreign.wire()).is_empty());
    assert_eq!(tool_names(&foreign.wire()), s(&["read", "write"]));
    assert!(decode_context(&foreign.result.request_context)
        .baseline
        .is_some());
}

/// The pairing holds against turns replayed from their raw response.
#[test]
fn test_conversation_updates_aligns_raw_replayed_turns() {
    let mut h = Harness::new("claude-opus-5");
    let rw = cu_tools(&["read", "write"]);
    h.user("u1");
    let t1 = h.turn(&["A"], &rw, "", &[]);
    h.reply(
        &t1,
        "",
        &[tool_call("c1", "read"), tool_call("c2", "write")],
    );
    h.tool_result("c1", "x");
    h.tool_result("c2", "y");
    let t2 = h.turn(&["A", "B"], &rw, "", &[]);
    assert!(!t2.result.reset);
    h.reply(&t2, "done", &[]);
    h.user("u2");

    let params = h.build(&["A", "B"], &rw, "");
    let first = &params.0["messages"][1];
    assert_eq!(first["role"], "assistant");
    let types: Vec<&str> = first["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["thinking", "tool_use", "tool_use"], "replayed raw");

    let t3 = h.apply(params, &[]).unwrap();
    assert!(!t3.result.reset);
    assert_eq!(
        roles(&t3.wire()),
        s(&["user", "assistant", "user", "system", "assistant", "user"])
    );
    assert_eq!(
        block_summary(&system_messages(&t3.wire())[0]),
        s(&["text:B"])
    );
}

/// Turns that exist on one side only (a native compaction block, a
/// thinking-only reply) don't shift the pairing.
#[test]
fn test_conversation_updates_ignores_invisible_assistant_turns() {
    let mut h = Harness::new("claude-opus-5");
    let read = cu_tools(&["read"]);
    h.user("u1");
    let t1 = h.turn(&["A"], &read, "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");
    let t2 = h.turn(&["A", "C"], &read, "", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    let (mut body, betas) = h.build(&["A", "C"], &read, "");
    let msgs = body["messages"].as_array().unwrap().clone();
    let compaction =
        json!({"role": "assistant", "content": [{"type": "compaction", "content": "..."}]});
    let thinking_only = json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "hmm", "signature": "sig"}]});
    let mut spliced = vec![compaction, msgs[0].clone(), thinking_only];
    spliced.extend(msgs[1..].iter().cloned());
    body.insert("messages".into(), Value::Array(spliced));

    let turn = h.apply((body, betas), &[]).unwrap();
    assert!(!turn.result.reset);
    assert_eq!(
        roles(&turn.wire()),
        s(&[
            "assistant",
            "user",
            "assistant",
            "assistant",
            "user",
            "system",
            "assistant",
            "user"
        ])
    );

    // A record on a turn with no visible content has no reliable position.
    let mut invisible = Message {
        role: MessageRole::Assistant,
        thinking_signature: "sig".into(),
        ..Default::default()
    };
    attach_provider_state(
        &mut invisible,
        with_request_context(None, t2.result.request_context.as_ref()),
    );
    h.hist.push(invisible);
    h.user("u4");
    let stale = h.turn(&["A", "C"], &read, "", &[]);
    assert!(stale.result.reset);
}

/// A record that does not fit the baseline it is applied to resets.
#[test]
fn test_conversation_updates_stale_record_resets() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let first = h.turn(&[], &cu_tools(&["read"]), "", &[]);
    let baseline = decode_context(&first.result.request_context)
        .baseline
        .unwrap();
    assert_eq!(baseline.tools.len(), 1);

    for (name, update) in [
        (
            "declared twice",
            UpdateRecord {
                declare_tools: baseline.tools.clone(),
                add_tools: s(&["read"]),
                ..Default::default()
            },
        ),
        (
            "added without declaration",
            UpdateRecord {
                add_tools: s(&["search"]),
                ..Default::default()
            },
        ),
        (
            "removed while not offered",
            UpdateRecord {
                remove_tools: s(&["write"]),
                ..Default::default()
            },
        ),
    ] {
        let ctx = |cc: ConversationContext| Some(serde_json::to_value(cc).unwrap());
        let baseline_ctx = ctx(ConversationContext {
            version: CONVERSATION_CONTEXT_VERSION,
            baseline: Some(baseline.clone()),
            update: None,
        });
        let update_ctx = ctx(ConversationContext {
            version: CONVERSATION_CONTEXT_VERSION,
            baseline: None,
            update: Some(update),
        });

        let mut k = Harness::new(&h.model);
        k.hist = vec![summary_message(PROVIDER_STATE_NAME, baseline_ctx)];
        k.user("u2");
        let recorded = Turn {
            body: Map::new(),
            betas: vec![],
            result: ConversationUpdateResult {
                request_context: update_ctx,
                ..Default::default()
            },
        };
        k.reply(&recorded, "a2", &[]);
        k.user("u3");

        let turn = k.turn(&[], &cu_tools(&["read"]), "", &[]);
        assert!(turn.result.reset, "{name}");
        assert!(system_messages(&turn.wire()).is_empty(), "{name}");
        assert_eq!(tool_names(&turn.wire()), s(&["read"]), "{name}");
    }
}

#[test]
fn test_conversation_updates_alignment_mismatch_resets() {
    let mut h = Harness::new("claude-opus-5");
    let read = cu_tools(&["read"]);
    h.user("u1");
    let t1 = h.turn(&["A"], &read, "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");
    let t2 = h.turn(&["A", "C"], &read, "", &[]);
    h.reply(&t2, "a2", &[]);
    h.user("u3");

    let (mut body, betas) = h.build(&["A", "C"], &read, "");
    if let Some(Value::Array(msgs)) = body.get_mut("messages") {
        msgs.remove(1); // drop the first assistant turn
    }
    let turn = h.apply((body, betas), &[]).unwrap();
    assert!(turn.result.reset);
    assert!(system_messages(&turn.wire()).is_empty());
    assert_eq!(system_texts(&turn.wire()), s(&["A", "C"]));
}

#[test]
fn test_conversation_updates_ignores_foreign_and_malformed_context() {
    let mut h = Harness::new("claude-opus-5");
    let assistant = |content: &str, provider: &str, rc: Value| Message {
        role: MessageRole::Assistant,
        content: content.into(),
        provider_state: Some(ProviderState {
            provider: provider.into(),
            request_context: Some(rc),
            ..Default::default()
        }),
        ..Default::default()
    };
    h.user("u1");
    h.hist.push(assistant(
        "a1",
        "openai",
        json!({"v": 1, "baseline": {"effort": "low"}}),
    ));
    h.user("u2");
    // Go: raw bytes `not json`; a JSON string is the closest a Value holds.
    h.hist
        .push(assistant("a2", PROVIDER_STATE_NAME, json!("not json")));
    h.user("u3");
    h.hist.push(assistant(
        "a3",
        PROVIDER_STATE_NAME,
        json!({"v": 99, "baseline": {"effort": "low"}}),
    ));
    h.user("u4");

    let turn = h.turn(&["A"], &cu_tools(&["read"]), "high", &[]);
    assert!(!turn.result.reset, "no usable baseline means a first turn");
    assert!(decode_context(&turn.result.request_context)
        .baseline
        .is_some());
    assert_eq!(turn.body["output_config"]["effort"], "high");
}

#[test]
fn test_conversation_updates_betas_not_duplicated() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&[], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");

    let (body, mut betas) = h.build(&[], &cu_tools(&["read"]), "");
    betas.push(BETA_MID_CONVERSATION_TOOL_CHANGES.into());
    let turn = h.apply((body, betas), &[]).unwrap();
    assert_eq!(
        turn.betas,
        s(&[
            BETA_INTERLEAVED_THINKING,
            BETA_MID_CONVERSATION_TOOL_CHANGES
        ])
    );
}

#[test]
fn test_conversation_updates_does_not_mutate_inputs() {
    let mut h = Harness::new("claude-opus-5");
    h.user("u1");
    let t1 = h.turn(&["A"], &cu_tools(&["read", "write"]), "", &[]);
    h.reply(&t1, "a1", &[]);
    h.user("u2");

    let params = h.build(&["A", "B"], &cu_tools(&["read"]), "low");
    let before = Value::Object(params.0.clone()).to_string();
    let hist_before = serde_json::to_string(&h.hist).unwrap();
    h.apply(params.clone(), &[]).unwrap();
    assert_eq!(Value::Object(params.0).to_string(), before);
    assert_eq!(serde_json::to_string(&h.hist).unwrap(), hist_before);
}

#[test]
fn test_supports_conversation_updates() {
    for (model, updates, effort) in [
        ("claude-opus-4-8", true, false),
        ("claude-opus-4-8-20260501", true, false),
        ("claude-opus-4.8", true, false),
        ("claude-opus-5", true, true),
        ("claude-opus-5-20260724", true, true),
        ("claude-opus-4-7", false, false),
        ("claude-opus-4-5-20251101", false, false),
        ("claude-fable-5", true, false),
        ("claude-fable-5-1", true, true),
        ("claude-mythos-5", true, false),
        ("claude-mythos-5-1", true, true),
        ("claude-sonnet-5", false, false),
        ("claude-sonnet-4-6", false, false),
        ("claude-haiku-4-5", false, false),
        ("claude-3-opus-20240229", false, false),
        ("us.anthropic.claude-opus-5-v1:0", true, true),
        ("global.anthropic.claude-fable-5-1", true, true),
        ("claude-opus-5@20260724", true, true),
        ("openrouter/anthropic/claude-opus-4-8", true, false),
        ("gpt-5", false, false),
        ("", false, false),
    ] {
        assert_eq!(
            supports_conversation_updates(model),
            updates,
            "{model}: updates"
        );
        assert_eq!(
            supports_per_message_effort(model),
            effort,
            "{model}: effort"
        );
    }
}

fn cfg(model: &str, opts: Value) -> ModelConfig {
    let mut c = ModelConfig::new("", model);
    c.provider_opts = opts
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    c
}

#[test]
fn test_validate_cache_preserving_updates() {
    let on = CACHE_PRESERVING_UPDATES_OPT;
    for (name, c, want) in [
        ("disabled", cfg("claude-sonnet-5", Value::Null), ""),
        (
            "explicitly off",
            cfg("claude-sonnet-5", json!({on: false})),
            "",
        ),
        ("supported", cfg("claude-opus-5", json!({on: true})), ""),
        (
            "sonnet 5",
            cfg("claude-sonnet-5", json!({on: true})),
            r#""claude-sonnet-5" does not support cache_preserving_updates"#,
        ),
        (
            "unsupported fallback",
            cfg(
                "claude-fable-5-1",
                json!({on: true, "fallbacks": ["claude-opus-4-8", "claude-sonnet-4-6"]}),
            ),
            r#""claude-sonnet-4-6" does not support"#,
        ),
        (
            "default fallbacks check the primary only",
            cfg(
                "claude-fable-5-1",
                json!({on: true, "fallbacks": "default"}),
            ),
            "",
        ),
    ] {
        let got = validate_cache_preserving_updates(&c);
        if want.is_empty() {
            assert!(got.is_ok(), "{name}: {got:?}");
        } else {
            let err = got.unwrap_err().to_string();
            assert!(err.contains(want), "{name}: {err}");
        }
    }
}

#[test]
fn test_with_request_context() {
    let ctx = json!({"v": 1});
    assert!(with_request_context(None, None).is_none());
    let state = ProviderState {
        provider: PROVIDER_STATE_NAME.into(),
        content: json!([{"type": "text", "text": "x"}]),
        ..Default::default()
    };
    assert_eq!(
        with_request_context(Some(state.clone()), None),
        Some(state.clone())
    );

    let sealed = with_request_context(Some(state.clone()), Some(&ctx)).unwrap();
    assert_eq!(sealed.request_context, Some(ctx.clone()));
    assert!(state.request_context.is_none(), "the input is not mutated");
    assert_eq!(sealed.content, state.content);

    let from_none = with_request_context(None, Some(&ctx)).unwrap();
    assert_eq!(from_none.provider, PROVIDER_STATE_NAME);
    assert_eq!(from_none.request_context, Some(ctx));
    let mut msg = Message::assistant("x");
    attach_provider_state(&mut msg, Some(from_none));
    assert!(
        replay_content(&msg, true).unwrap().is_none(),
        "a content-less state falls back to the flattened fields"
    );
}

#[test]
fn test_cache_updates_require_compatible_effort_fallback() {
    let err = validate_cache_preserving_updates(&cfg(
        "claude-opus-5",
        json!({CACHE_PRESERVING_UPDATES_OPT: true, "fallbacks": ["claude-opus-4-8"]}),
    ))
    .unwrap_err();
    assert!(err.to_string().contains("per-message effort"), "{err}");
}
