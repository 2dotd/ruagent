//! Port of docker-agent `pkg/toolapproval/toolapproval.go`: the decision
//! vocabulary shared by servers that let a remote client approve or reject
//! a tool call (A2A, AG-UI).

use serde_json::{json, Map, Value};

use crate::runtime::ResumeRequest;

pub const APPROVE: &str = "approve";
pub const APPROVE_IN_CONTEXT: &str = "approve-in-context";
pub const REJECT: &str = "reject";

/// Go `AllowedDecisions`: approve-in-context needs a grant.
pub fn allowed_decisions(grant: &str) -> Vec<&'static str> {
    if grant.is_empty() {
        vec![APPROVE, REJECT]
    } else {
        vec![APPROVE, APPROVE_IN_CONTEXT, REJECT]
    }
}

/// Go `ResponseSchema`: JSON Schema of a decision.
pub fn response_schema(grant: &str, scope: &str) -> Value {
    let description = if grant.is_empty() {
        "approve: run this call only; reject: skip it".to_string()
    } else {
        format!("approve: run this call only; approve-in-context: run it and allow later calls matching {grant:?} in this {scope}; reject: skip it")
    };
    json!({
        "type": "object",
        "properties": {
            "decision": {
                "type": "string",
                "enum": allowed_decisions(grant),
                "description": description,
            },
            "reason": {
                "type": "string",
                "description": "Optional explanation passed to the model on reject",
            },
        },
        "required": ["decision"],
    })
}

/// Go `ResumeRequest`: anything unknown rejects; approve-in-context without
/// a grant rejects too (an empty grant would allow the whole tool).
pub fn resume_request(decision: &str, reason: &str, grant: &str) -> ResumeRequest {
    match decision {
        APPROVE => ResumeRequest::approve(),
        APPROVE_IN_CONTEXT if !grant.is_empty() => ResumeRequest::approve_tool(grant),
        _ => ResumeRequest::reject(reason),
    }
}

/// Go `DecodeArgs`: `(None, true)` for empty input, `ok=false` when the
/// arguments are not a JSON object.
pub fn decode_args(raw: &str) -> (Option<Map<String, Value>>, bool) {
    let raw = raw.trim();
    if raw.is_empty() {
        return (None, true);
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => (Some(m), true),
        _ => (None, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go TestResumeRequest
    #[test]
    fn resume_request_mapping() {
        assert_eq!(resume_request(APPROVE, "", "shell:cmd=ls*"), ResumeRequest::approve());
        assert_eq!(
            resume_request(APPROVE_IN_CONTEXT, "", "shell:cmd=ls*"),
            ResumeRequest::approve_tool("shell:cmd=ls*")
        );
        assert_eq!(resume_request(REJECT, "no", "shell:cmd=ls*"), ResumeRequest::reject("no"));
        assert_eq!(resume_request("unknown", "", "shell:cmd=ls*"), ResumeRequest::reject(""));
        assert_eq!(resume_request(APPROVE_IN_CONTEXT, "why", ""), ResumeRequest::reject("why"));
    }

    // Go TestResponseSchema
    #[test]
    fn response_schema_enum_and_description() {
        let s = response_schema("lookup", "thread (threadId)");
        let d = &s["properties"]["decision"];
        assert_eq!(d["enum"], json!([APPROVE, APPROVE_IN_CONTEXT, REJECT]));
        assert!(d["description"]
            .as_str()
            .unwrap()
            .contains(r#"matching "lookup" in this thread (threadId)"#));
        let s = response_schema("", "thread (threadId)");
        assert_eq!(s["properties"]["decision"]["enum"], json!([APPROVE, REJECT]));
        assert_eq!(s["required"], json!(["decision"]));
    }

    // Go TestDecodeArgs
    #[test]
    fn decode_args_cases() {
        let (a, ok) = decode_args(r#" {"cmd":"ls"} "#);
        assert!(ok);
        assert_eq!(a.unwrap()["cmd"], "ls");
        for raw in [r#"{"cmd":"#, "[]", "null", r#""ls""#] {
            assert!(!decode_args(raw).1, "{raw}");
        }
        assert_eq!(decode_args("  "), (None, true));
    }
}
