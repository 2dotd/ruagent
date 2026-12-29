//! Port of `events.go` `eventProjector`, over runtime events in their JSON
//! wire form (`{"type": "...", ...}`, the same shape the API server
//! streams). It remembers the active agent so an in-place handoff, which
//! the runtime only reveals through the next `agent_info`, is still
//! reported as a handoff.

use serde_json::{json, Value};

/// Go `embeddedchat.Event` as far as the projector reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Go `ev.Err`.
    Error(String),
    /// Go `ev.Done`.
    Done,
    /// Go `ev.RuntimeEvent` (an `elicitation_request` doubles as Go's
    /// `ev.Elicitation`).
    Runtime(Value),
}

#[derive(Debug, Default)]
pub struct Projector {
    agent: String,
}

fn s<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_str().unwrap_or_default()
}

fn i(v: &Value, path: &[&str]) -> i64 {
    let mut cur = v;
    for p in path {
        cur = &cur[*p];
    }
    cur.as_i64().unwrap_or_default()
}

fn tool_call_event(kind: &str, e: &Value) -> Value {
    json!({"type": kind, "id": s(e, &["tool_call", "id"]), "name": s(e, &["tool_call", "function", "name"]), "args": s(e, &["tool_call", "function", "arguments"])})
}

impl Projector {
    /// Go `project`: most events map to one JS event, many to none.
    pub fn project(&mut self, ev: &Input) -> Vec<Value> {
        let e = match ev {
            Input::Error(m) => return vec![json!({"type": "error", "message": m})],
            Input::Done => return vec![json!({"type": "finish", "reason": "stop"})],
            Input::Runtime(e) => e,
        };
        let out = match s(e, &["type"]) {
            "elicitation_request" => json!({
                "type": "elicitation",
                "id": s(e, &["elicitation_id"]),
                "server_elicitation_id": s(e, &["server_elicitation_id"]),
                "message": s(e, &["message"]),
                "mode": s(e, &["mode"]),
                "url": s(e, &["url"]),
                "schema": e.get("schema").cloned().unwrap_or(Value::Null),
                "meta": e.get("meta").cloned().unwrap_or(Value::Null),
            }),
            "agent_choice" | "agent_choice_reasoning" => {
                let content = s(e, &["content"]);
                if content.is_empty() {
                    return Vec::new();
                }
                let key = if s(e, &["type"]) == "agent_choice" {
                    "content"
                } else {
                    "reasoning"
                };
                json!({"type": "delta", key: content, "message_id": s(e, &["message_id"])})
            }
            "agent_choice_reasoning_reset" => {
                json!({"type": "reasoning_reset", "message_id": s(e, &["message_id"])})
            }
            "partial_tool_call" => json!({
                "type": "tool_call_delta",
                "id": s(e, &["tool_call", "id"]),
                "name": s(e, &["tool_call", "function", "name"]),
                "arguments": s(e, &["tool_call", "function", "arguments"]),
            }),
            "tool_calls_retracted" => {
                json!({"type": "tool_calls_retracted", "ids": e.get("tool_call_ids").cloned().unwrap_or(json!([]))})
            }
            "tool_call" => tool_call_event("tool_call", e),
            "tool_call_confirmation" => tool_call_event("tool_confirmation", e),
            "tool_call_output" => {
                if s(e, &["output"]).is_empty() {
                    return Vec::new();
                }
                json!({"type": "tool_output", "id": s(e, &["tool_call_id"]), "name": s(e, &["tool_definition", "name"]), "output": s(e, &["output"])})
            }
            "tool_call_response" => json!({
                "type": "tool_result",
                "id": s(e, &["tool_call_id"]),
                "name": s(e, &["tool_definition", "name"]),
                "output": s(e, &["response"]),
                "is_error": e["result"]["isError"].as_bool().unwrap_or(false),
            }),
            "hook_blocked" => {
                json!({"type": "tool_blocked", "id": s(e, &["tool_call", "id"]), "name": s(e, &["tool_call", "function", "name"]), "reason": s(e, &["message"])})
            }
            "agent_switching" => {
                self.agent = s(e, &["to_agent"]).to_string();
                json!({"type": "handoff", "from": s(e, &["from_agent"]), "to": s(e, &["to_agent"])})
            }
            "agent_info" => {
                let name = s(e, &["agent_name"]).to_string();
                let from = std::mem::replace(&mut self.agent, name.clone());
                if from.is_empty() || from == name {
                    return Vec::new();
                }
                json!({"type": "handoff", "from": from, "to": name})
            }
            "model_fallback" => json!({
                "type": "fallback",
                "from": s(e, &["failed_model"]),
                "to": s(e, &["fallback_model"]),
                "attempt": i(e, &["attempt"]),
                "reason": s(e, &["reason"]),
            }),
            // Per model call, like the original API; the session totals ride along.
            "token_usage" => {
                let u = &e["usage"];
                if !u["last_message"].is_object() {
                    return Vec::new();
                }
                json!({
                    "type": "usage",
                    "input_tokens": i(u, &["last_message", "input_tokens"]),
                    "output_tokens": i(u, &["last_message", "output_tokens"]),
                    "context_length": i(u, &["context_length"]),
                    "context_limit": i(u, &["context_limit"]),
                    "cost": u["cost"].as_f64().unwrap_or_default(),
                })
            }
            "warning" => json!({"type": "warning", "message": s(e, &["message"])}),
            _ => return Vec::new(),
        };
        vec![out]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
    use ruagent_runtime::runtime::event::{MessageUsage, Usage};
    use ruagent_runtime::runtime::Event;

    fn raw(e: Event) -> Input {
        Input::Runtime(serde_json::to_value(e).unwrap())
    }

    fn one(v: Value) -> Vec<Value> {
        vec![v]
    }

    // ---- Port of TestProjectContentAndControlEvents ----
    #[test]
    fn project_content_and_control_events() {
        let mut p = Projector::default();
        assert_eq!(
            p.project(&raw(Event::agent_choice("root", "s", "hi", ""))),
            one(json!({"type": "delta", "content": "hi", "message_id": ""}))
        );
        assert!(p
            .project(&raw(Event::agent_choice("root", "s", "", "")))
            .is_empty());
        assert_eq!(
            p.project(&raw(Event::agent_choice_reasoning("root", "s", "hmm", ""))),
            one(json!({"type": "delta", "reasoning": "hmm", "message_id": ""}))
        );
        assert_eq!(
            p.project(&Input::Error("boom".into())),
            one(json!({"type": "error", "message": "boom"}))
        );
        assert_eq!(
            p.project(&Input::Done),
            one(json!({"type": "finish", "reason": "stop"}))
        );
        assert_eq!(
            p.project(&raw(Event::warning("careful", "root"))),
            one(json!({"type": "warning", "message": "careful"}))
        );
        assert!(
            p.project(&raw(Event::stream_started("s", "root")))
                .is_empty(),
            "lifecycle events are not forwarded"
        );
    }

    // ---- Port of TestProjectToolEvents ----
    #[test]
    fn project_tool_events() {
        let mut p = Projector::default();
        let call = ToolCall {
            id: "c1".into(),
            function: FunctionCall {
                name: "echo".into(),
                arguments: r#"{"text":"x"}"#.into(),
            },
            ..Default::default()
        };
        let def = Tool {
            name: "echo".into(),
            ..Default::default()
        };
        assert_eq!(
            p.project(&raw(Event::partial_tool_call(
                call.clone(),
                def.clone(),
                "root"
            ))),
            one(
                json!({"type": "tool_call_delta", "id": "c1", "name": "echo", "arguments": r#"{"text":"x"}"#})
            )
        );
        assert_eq!(
            p.project(&raw(Event::tool_calls_retracted(vec!["c1".into()], "root"))),
            one(json!({"type": "tool_calls_retracted", "ids": ["c1"]}))
        );
        assert_eq!(
            p.project(&raw(Event::tool_call(call.clone(), def.clone(), "root"))),
            one(
                json!({"type": "tool_call", "id": "c1", "name": "echo", "args": r#"{"text":"x"}"#})
            )
        );
        assert_eq!(
            p.project(&raw(Event::tool_call_confirmation(
                call.clone(),
                def.clone(),
                "root"
            ))),
            one(
                json!({"type": "tool_confirmation", "id": "c1", "name": "echo", "args": r#"{"text":"x"}"#})
            )
        );
        let output =
            serde_json::to_value(Event::tool_call(call.clone(), def.clone(), "root")).unwrap();
        let mut output = output;
        output["type"] = json!("tool_call_output");
        output["tool_call_id"] = json!("c1");
        output["output"] = json!("line");
        assert_eq!(
            p.project(&Input::Runtime(output)),
            one(json!({"type": "tool_output", "id": "c1", "name": "echo", "output": "line"}))
        );
        let result = ToolCallResult {
            output: "bad".into(),
            is_error: true,
            ..Default::default()
        };
        assert_eq!(
            p.project(&raw(Event::tool_call_response(
                "c1",
                def.clone(),
                Some(result),
                "bad",
                "root"
            ))),
            one(
                json!({"type": "tool_result", "id": "c1", "name": "echo", "output": "bad", "is_error": true})
            )
        );
        assert_eq!(
            p.project(&raw(Event::hook_blocked(call, def, "denied", "root"))),
            one(json!({"type": "tool_blocked", "id": "c1", "name": "echo", "reason": "denied"}))
        );
    }

    // ---- Port of TestProjectHandoffsFromAgentInfo ----
    #[test]
    fn project_handoffs_from_agent_info() {
        let mut p = Projector::default();
        let info = |n: &str| raw(Event::agent_info(n, &format!("mock/{n}"), "", "", 0));
        assert!(
            p.project(&info("root")).is_empty(),
            "the first agent is not a handoff"
        );
        assert!(
            p.project(&info("root")).is_empty(),
            "same agent again is not a handoff"
        );
        assert_eq!(
            p.project(&info("helper")),
            one(json!({"type": "handoff", "from": "root", "to": "helper"}))
        );
        assert_eq!(
            p.project(&raw(Event::agent_switching(true, "helper", "worker"))),
            one(json!({"type": "handoff", "from": "helper", "to": "worker"}))
        );
        assert!(
            p.project(&info("worker")).is_empty(),
            "the AgentInfo following a switch is not a second handoff"
        );
        assert_eq!(
            p.project(&raw(Event::agent_switching(false, "worker", "helper"))),
            one(json!({"type": "handoff", "from": "worker", "to": "helper"}))
        );
    }

    // ---- Port of TestProjectFallbackUsageAndElicitation ----
    #[test]
    fn project_fallback_usage_and_elicitation() {
        let mut p = Projector::default();
        assert_eq!(
            p.project(&raw(Event::model_fallback("root", "a", "b", "down", 2, 3))),
            one(
                json!({"type": "fallback", "from": "a", "to": "b", "attempt": 2, "reason": "down"})
            )
        );
        let mut last = MessageUsage::default();
        last.usage.input_tokens = 10;
        last.usage.output_tokens = 5;
        let usage = Usage {
            input_tokens: 100,
            output_tokens: 50,
            context_length: 150,
            context_limit: 1000,
            cost: 0.5,
            last_message: Some(last),
            ..Default::default()
        };
        assert_eq!(
            p.project(&raw(Event::token_usage("s", "root", usage))),
            one(
                json!({"type": "usage", "input_tokens": 10, "output_tokens": 5, "context_length": 150, "context_limit": 1000, "cost": 0.5})
            )
        );
        let snapshot = Usage {
            input_tokens: 100,
            ..Default::default()
        };
        assert!(
            p.project(&raw(Event::token_usage("s", "root", snapshot)))
                .is_empty(),
            "session-only snapshots carry no per-call usage"
        );

        let schema = json!({"type": "object", "properties": {"token": {"type": "string"}}});
        let ev = json!({
            "type": "elicitation_request", "message": "Sign in", "mode": "url", "schema": schema,
            "url": "https://auth.example.com", "elicitation_id": "el-1", "server_elicitation_id": "srv-1",
            "meta": {"authorize_url": "https://auth.example.com"}
        });
        let got = p.project(&Input::Runtime(ev));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["type"], "elicitation");
        assert_eq!(got[0]["id"], "el-1");
        assert_eq!(got[0]["server_elicitation_id"], "srv-1");
        assert_eq!(got[0]["mode"], "url");
        assert_eq!(got[0]["url"], "https://auth.example.com");
        assert_eq!(got[0]["schema"], schema);
        assert_eq!(
            got[0]["meta"],
            json!({"authorize_url": "https://auth.example.com"})
        );
    }

    // ---- Port of TestReasoningResetAndDeltaMessageIdentity ----
    #[test]
    fn reasoning_reset_and_delta_message_identity() {
        let mut p = Projector::default();
        let reset = json!({"type": "agent_choice_reasoning_reset", "agent_name": "root", "session_id": "s", "message_id": "answer"});
        for (ev, want) in [
            (
                raw(Event::agent_choice("root", "s", "kept", "answer")),
                json!({"type": "delta", "message_id": "answer", "content": "kept"}),
            ),
            (
                raw(Event::agent_choice_reasoning(
                    "root", "s", "declined", "answer",
                )),
                json!({"type": "delta", "message_id": "answer", "reasoning": "declined"}),
            ),
            (
                Input::Runtime(reset),
                json!({"type": "reasoning_reset", "message_id": "answer"}),
            ),
        ] {
            assert_eq!(p.project(&ev), one(want));
        }
    }
}
