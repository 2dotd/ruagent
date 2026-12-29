//! Port of `handle.go` `parseDecision` / `parseElicitationAnswer` over the
//! JSON form of the JS reply (`undefined` → `null`).

use serde_json::{Map, Value};

fn string_field(v: &Value, name: &str) -> String {
    v.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// A tool-confirmation decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub decision: String,
    pub tool_name: String,
    pub reason: String,
}

/// Go `parseDecision`: a string, a boolean (true approves) or a
/// `{decision, toolName?, reason?}` object; anything else rejects.
pub fn parse_decision(v: &Value) -> Decision {
    let d = |decision: &str| Decision {
        decision: decision.into(),
        tool_name: String::new(),
        reason: String::new(),
    };
    match v {
        Value::String(s) => d(s),
        Value::Bool(true) => d("approve"),
        Value::Object(_) => Decision {
            decision: string_field(v, "decision"),
            tool_name: string_field(v, "toolName"),
            reason: string_field(v, "reason"),
        },
        _ => d("reject"),
    }
}

/// An elicitation answer.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationAnswer {
    pub id: String,
    pub action: String,
    pub content: Option<Map<String, Value>>,
}

/// Go `parseElicitationAnswer`: an `{id?, action, content?}` object, an
/// action string or a boolean (true accepts); anything else declines.
pub fn parse_elicitation_answer(v: &Value) -> ElicitationAnswer {
    let a = |action: &str| ElicitationAnswer {
        id: String::new(),
        action: action.into(),
        content: None,
    };
    match v {
        Value::String(s) => a(s),
        Value::Bool(true) => a("accept"),
        Value::Object(m) => ElicitationAnswer {
            id: string_field(v, "id"),
            action: string_field(v, "action"),
            content: m.get("content").and_then(Value::as_object).cloned(),
        },
        _ => a("decline"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    // ---- Port of TestParseDecisionAndElicitationAnswer (bridge_test.go) ----
    #[test]
    fn parse_decision_and_elicitation_answer() {
        assert_eq!(parse_decision(&json!(true)).decision, "approve");
        assert_eq!(parse_decision(&json!(false)).decision, "reject");
        let d =
            parse_decision(&json!({"decision": "approve_tool", "toolName": "echo", "reason": "r"}));
        assert_eq!(
            (d.decision.as_str(), d.tool_name.as_str(), d.reason.as_str()),
            ("approve_tool", "echo", "r")
        );
        assert_eq!(parse_decision(&Value::Null).decision, "reject");
        assert_eq!(parse_decision(&json!(42)).decision, "reject");

        let e = parse_elicitation_answer(
            &json!({"id": "e1", "action": "accept", "content": {"token": "t", "n": 1}}),
        );
        assert_eq!(e.id, "e1");
        assert_eq!(e.action, "accept");
        assert_eq!(
            Value::Object(e.content.unwrap()),
            json!({"token": "t", "n": 1})
        );
        let e = parse_elicitation_answer(&json!(true));
        assert_eq!((e.action.as_str(), e.content), ("accept", None));
        assert_eq!(parse_elicitation_answer(&json!("cancel")).action, "cancel");
        assert_eq!(parse_elicitation_answer(&Value::Null).action, "decline");
        assert_eq!(parse_elicitation_answer(&json!(false)).action, "decline");
    }
}
