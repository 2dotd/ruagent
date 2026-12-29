//! Port of docker-agent `pkg/agui/input.go`: strict `RunAgentInput`
//! decoding at the HTTP boundary.

use std::collections::HashSet;

use regex::Regex;
use ruagent_core::tools::Tool;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::agui::content::{decode_content, has_content, ContentPart};
use crate::agui::context::{decode_context, ContextEntry};
use crate::agui::elicitation::{decode_elicitation_answer, ElicitationAnswer};
use crate::agui::jsonpatch;
use crate::agui::version::check_protocol_version;

pub const MAX_ID_LENGTH: usize = 256;
pub const MAX_FRONTEND_TOOLS: usize = 128;
pub const MAX_TOOL_DESCRIPTION_SIZE: usize = 8 << 10;
pub const MAX_TOOLS_SIZE: usize = 256 << 10;

const STRUCTURED_OUTPUT_TOOL: &str = "__structured_output__";
const KNOWN_ROLES: [&str; 7] = [
    "developer",
    "system",
    "assistant",
    "user",
    "tool",
    "activity",
    "reasoning",
];
const RESUME_DECISIONS: [&str; 3] = ["approve", "approve-in-context", "reject"];

#[derive(Debug, Clone, Default)]
pub struct UserMessage {
    pub id: String,
    pub index: usize,
    pub parts: Vec<ContentPart>,
}

/// Go `resumeEntry`: a validated answer to an interrupt.
#[derive(Debug, Clone, Default)]
pub struct ResumeEntry {
    pub interrupt_id: String,
    pub cancelled: bool,
    pub decision: String,
    pub reason: String,
    pub grant: Option<String>,
    pub elicitation: Option<ElicitationAnswer>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolMessage {
    pub tool_call_id: String,
    pub index: usize,
    pub parts: Vec<ContentPart>,
    pub is_error: bool,
    pub error_text: String,
}

#[derive(Debug, Clone, Default)]
pub struct InputWarnings {
    pub list: Vec<String>,
    pub omitted: usize,
}

impl InputWarnings {
    fn add(&mut self, warning: String) {
        const MAX_WARNINGS: usize = 32;
        if self.list.len() >= MAX_WARNINGS {
            self.omitted += 1;
        } else {
            self.list.push(warning);
        }
    }
}

/// Go `runInput`: a validated request.
#[derive(Debug, Clone)]
pub struct RunInput {
    pub thread_id: String,
    pub run_id: String,
    pub new_messages: Vec<UserMessage>,
    pub tool_results: Vec<ToolMessage>,
    pub tools: Vec<Tool>,
    pub resume: Vec<ResumeEntry>,
    pub call_ids: Vec<String>,
    pub state: jsonpatch::Value,
    pub state_size: usize,
    pub state_unset: bool,
    pub context: Vec<ContextEntry>,
    pub warnings: InputWarnings,
}

#[derive(Debug, Clone)]
struct WireMessage {
    index: usize,
    fields: Map<String, Value>,
}

impl WireMessage {
    fn string(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Value::as_str)
    }
}

/// Go `decodeRunInput`.
pub fn decode_run_input(body: &[u8]) -> Result<RunInput, String> {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let raw =
        Value::deserialize(&mut deserializer).map_err(|e| format!("invalid JSON body: {e}"))?;
    if let Err(err) = deserializer.end() {
        return Err(format!(
            "invalid JSON body: unexpected data after the RunAgentInput object: {err}"
        ));
    }
    let object = raw
        .as_object()
        .ok_or_else(|| "request body must be a RunAgentInput object".to_string())?;

    let mut warnings = InputWarnings::default();
    if let Some(warning) = check_protocol_version(&raw)? {
        warnings.add(warning);
    }

    let thread_id = envelope_string(object, "threadId")?;
    validate_id("threadId", &thread_id)?;
    let thread_pattern = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]*$").expect("valid regex");
    if !thread_pattern.is_match(&thread_id) {
        return Err("threadId must start with a letter or digit and contain only letters, digits, '.', '_' and '-'".into());
    }
    let run_id = envelope_string(object, "runId")?;
    validate_id("runId", &run_id)?;

    let history = decode_messages(object, &mut warnings)?;
    let tools = decode_tools(object)?;
    let (state, state_size, state_unset) = decode_state(object)?;
    let resume = decode_resume(object)?;
    let context = decode_context(&raw)?;

    let mut tail = Vec::new();
    let mut results = Vec::new();
    let mut call_ids = Vec::new();
    for (position, message) in history.iter().enumerate() {
        let id = message.string("id").unwrap_or_default();
        if id.is_empty() {
            return Err(format!("messages[{}]: id is required", message.index));
        }
        if id.len() > MAX_ID_LENGTH {
            return Err(format!(
                "messages[{}]: id is longer than {MAX_ID_LENGTH} bytes",
                message.index
            ));
        }
        if let Some(Value::Array(calls)) = message.fields.get("toolCalls") {
            for call in calls {
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    call_ids.push(id.to_string());
                }
            }
        }
        if let Some(id) = message.string("toolCallId") {
            if !id.is_empty() {
                call_ids.push(id.to_string());
            }
        }
        match message.string("role").unwrap_or_default() {
            "user" => tail.push(position),
            "tool" => results.push(position),
            "assistant" => {
                if !tail.is_empty() {
                    results.clear();
                }
                tail.clear();
            }
            _ => tail.clear(),
        }
    }
    if tail.is_empty() && results.is_empty() && resume.is_empty() {
        return Err("messages: the history must end with a user message or tool results".into());
    }

    let mut new_messages = Vec::with_capacity(tail.len());
    let mut seen = HashSet::new();
    for position in tail {
        let message = &history[position];
        let id = message.string("id").unwrap_or_default().to_string();
        if !seen.insert(id.clone()) {
            return Err(format!("messages[{}]: duplicate id {id:?}", message.index));
        }
        let content = message.fields.get("content").unwrap_or(&Value::Null);
        let parts =
            decode_content(content).map_err(|e| format!("messages[{}]: {e}", message.index))?;
        if !has_content(&parts) {
            return Err(format!(
                "messages[{}]: user message content is empty",
                message.index
            ));
        }
        new_messages.push(UserMessage {
            id,
            index: message.index,
            parts,
        });
    }
    let tool_results = decode_tool_messages(&history, &results)?;

    Ok(RunInput {
        thread_id,
        run_id,
        new_messages,
        tool_results,
        tools,
        resume,
        call_ids,
        state,
        state_size,
        state_unset,
        context,
        warnings,
    })
}

fn envelope_string(object: &Map<String, Value>, field: &str) -> Result<String, String> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(format!("invalid RunAgentInput: {field} must be a string")),
    }
}

fn decode_messages(
    object: &Map<String, Value>,
    warnings: &mut InputWarnings,
) -> Result<Vec<WireMessage>, String> {
    let items = match object.get("messages") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err("messages must be an array".into()),
    };
    let mut messages = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(fields) = item.as_object() else {
            return Err(format!("messages[{index}]: must be an object"));
        };
        let Some(role) = fields.get("role").and_then(Value::as_str) else {
            return Err(format!("messages[{index}]: role must be a string"));
        };
        if !KNOWN_ROLES.contains(&role) {
            let role: String = role.chars().take(64).collect();
            warnings.add(format!(
                "messages[{index}]: message of unknown role {role:?} dropped"
            ));
            continue;
        }
        messages.push(WireMessage {
            index,
            fields: fields.clone(),
        });
    }
    Ok(messages)
}

fn decode_state(object: &Map<String, Value>) -> Result<(jsonpatch::Value, usize, bool), String> {
    let (encoded, unset) = match object.get("state") {
        None | Some(Value::Null) => (b"{}".to_vec(), true),
        Some(value) => (
            serde_json::to_vec(value).map_err(|e| format!("state: {e}"))?,
            false,
        ),
    };
    let state = jsonpatch::decode(&encoded).map_err(|e| format!("state: {e}"))?;
    let size = jsonpatch::encode(&state).len();
    Ok((state, size, unset))
}

fn decode_tool_messages(
    messages: &[WireMessage],
    positions: &[usize],
) -> Result<Vec<ToolMessage>, String> {
    let mut out = Vec::with_capacity(positions.len());
    let mut seen = HashSet::new();
    for &position in positions {
        let message = &messages[position];
        let call_id = message.string("toolCallId").unwrap_or_default();
        validate_id(&format!("messages[{}].toolCallId", message.index), call_id)?;
        if !seen.insert(call_id.to_string()) {
            return Err(format!(
                "messages[{}]: duplicate result for tool call {call_id:?}",
                message.index
            ));
        }
        let parts = decode_content(message.fields.get("content").unwrap_or(&Value::Null))
            .map_err(|e| format!("messages[{}]: {e}", message.index))?;
        let error_text = match message.fields.get("error") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(value)) => value.clone(),
            Some(_) => {
                return Err(format!(
                    "messages[{}]: json: cannot unmarshal non-string into Go struct field Message.error of type string",
                    message.index
                ))
            }
        };
        out.push(ToolMessage {
            tool_call_id: call_id.to_string(),
            index: message.index,
            parts,
            is_error: !error_text.is_empty(),
            error_text,
        });
    }
    Ok(out)
}

fn decode_tools(object: &Map<String, Value>) -> Result<Vec<Tool>, String> {
    let entries = match object.get("tools") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err("invalid RunAgentInput: tools must be an array".into()),
    };
    if entries.len() > MAX_FRONTEND_TOOLS {
        return Err(format!(
            "tools: at most {MAX_FRONTEND_TOOLS} tools are accepted"
        ));
    }
    let name_pattern = Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("valid regex");
    let mut size = 0;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let encoded = serde_json::to_vec(entry).expect("JSON value encodes");
        size += encoded.len();
        if size > MAX_TOOLS_SIZE {
            return Err(format!(
                "tools: the tools are larger than {MAX_TOOLS_SIZE} bytes"
            ));
        }
        let Some(fields) = entry.as_object() else {
            if entry.is_null() {
                return Err(format!("tools[{index}]: must be an object"));
            }
            return Err("invalid RunAgentInput: a tool must be an object".into());
        };
        let name = fields.get("name").and_then(Value::as_str).unwrap_or("");
        if !name_pattern.is_match(name) {
            return Err(format!(
                "tools[{index}]: name must be 1 to 64 letters, digits, '_' or '-'"
            ));
        }
        if name == STRUCTURED_OUTPUT_TOOL {
            return Err(format!("tools[{index}]: name {name:?} is reserved"));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("tools[{index}]: duplicate name {name:?}"));
        }
        let description = match fields.get("description") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(value)) => value.clone(),
            Some(_) => return Err(format!("tools[{index}]: description must be a string")),
        };
        if description.len() > MAX_TOOL_DESCRIPTION_SIZE {
            return Err(format!(
                "tools[{index}]: description is longer than {MAX_TOOL_DESCRIPTION_SIZE} bytes"
            ));
        }
        let parameters = tool_parameters(fields.get("parameters"))
            .map_err(|e| format!("tools[{index}].parameters: {e}"))?;
        out.push(Tool {
            name: name.to_string(),
            description,
            parameters,
            client_executed: true,
            ..Default::default()
        });
    }
    Ok(out)
}

fn tool_parameters(raw: Option<&Value>) -> Result<Value, String> {
    let Some(raw) = raw else {
        return Ok(Value::Null);
    };
    if raw.is_null() {
        return Ok(Value::Null);
    }
    let Some(schema) = raw.as_object() else {
        return Err("must be a JSON schema object".into());
    };
    if schema.is_empty() {
        return Ok(Value::Null);
    }
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err("type must be \"object\"".into());
    }
    validate_schema(raw, raw)?;
    Ok(raw.clone())
}

fn validate_schema(root: &Value, schema: &Value) -> Result<(), String> {
    let Some(fields) = schema.as_object() else {
        return Err("invalid JSON schema: schema must be an object".into());
    };
    if let Some(properties) = fields.get("properties") {
        let Some(properties) = properties.as_object() else {
            return Err("invalid JSON schema: properties must be an object".into());
        };
        for child in properties.values() {
            validate_schema(root, child)?;
        }
    }
    if let Some(required) = fields.get("required") {
        let Some(required) = required.as_array() else {
            return Err("invalid JSON schema: required must be an array".into());
        };
        if required.iter().any(|v| !v.is_string()) {
            return Err("invalid JSON schema: required entries must be strings".into());
        }
    }
    if let Some(reference) = fields.get("$ref").and_then(Value::as_str) {
        if !reference.starts_with("#/") {
            return Err("invalid JSON schema: remote $ref is not supported".into());
        }
        let mut target = root;
        for component in reference[2..].split('/') {
            let component = component.replace("~1", "/").replace("~0", "~");
            target = target
                .get(&component)
                .ok_or_else(|| "invalid JSON schema: unresolved $ref".to_string())?;
        }
        validate_schema(root, target)?;
    }
    for keyword in ["items", "additionalProperties"] {
        if let Some(child) = fields.get(keyword) {
            if child.is_object() {
                validate_schema(root, child)?;
            }
        }
    }
    Ok(())
}

fn decode_resume(object: &Map<String, Value>) -> Result<Vec<ResumeEntry>, String> {
    let entries = match object.get("resume") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err("invalid RunAgentInput: resume must be an array".into()),
    };
    let mut out = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    for (index, raw) in entries.iter().enumerate() {
        let fields = raw.as_object();
        let interrupt_id = fields
            .and_then(|v| v.get("interruptId"))
            .and_then(Value::as_str)
            .unwrap_or("");
        validate_id(&format!("resume[{index}].interruptId"), interrupt_id)?;
        if !seen.insert(interrupt_id.to_string()) {
            return Err(format!(
                "resume[{index}]: duplicate interruptId {interrupt_id:?}"
            ));
        }
        let fields = fields.expect("validated by missing id above");
        let status = fields.get("status").and_then(Value::as_str).unwrap_or("");
        let mut entry = ResumeEntry {
            interrupt_id: interrupt_id.to_string(),
            ..Default::default()
        };
        match status {
            "cancelled" => {
                if fields.get("payload").is_some_and(|v| !v.is_null()) {
                    return Err(format!(
                        "resume[{index}]: a cancelled interrupt takes no payload"
                    ));
                }
                entry.cancelled = true;
            }
            "resolved" => {
                let payload = fields
                    .get("payload")
                    .and_then(Value::as_object)
                    .ok_or_else(|| format!("resume[{index}].payload: must be an object"))?;
                decode_payload(payload, &mut entry)
                    .map_err(|e| format!("resume[{index}].payload: {e}"))?;
            }
            _ => {
                return Err(format!(
                    "resume[{index}]: status must be \"resolved\" or \"cancelled\""
                ))
            }
        }
        out.push(entry);
    }
    Ok(out)
}

fn decode_payload(fields: &Map<String, Value>, entry: &mut ResumeEntry) -> Result<(), String> {
    if fields.contains_key("action") {
        entry.elicitation = Some(decode_elicitation_answer(fields).map_err(|e| e.to_string())?);
        return Ok(());
    }
    for (key, value) in fields {
        let text = value
            .as_str()
            .ok_or_else(|| format!("{key} must be a string"))?;
        match key.as_str() {
            "decision" => entry.decision = text.to_string(),
            "reason" => entry.reason = text.to_string(),
            "grant" => entry.grant = Some(text.to_string()),
            _ => return Err(format!("unknown field {key:?}")),
        }
    }
    if !RESUME_DECISIONS.contains(&entry.decision.as_str()) {
        return Err(format!(
            "decision must be one of [{}]",
            RESUME_DECISIONS.join(", ")
        ));
    }
    Ok(())
}

fn validate_id(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{field} is required"));
    }
    if value.len() > MAX_ID_LENGTH {
        return Err(format!("{field} is longer than {MAX_ID_LENGTH} bytes"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(body: &str) -> Result<RunInput, String> {
        decode_run_input(body.as_bytes())
    }

    fn user(content: &str) -> String {
        format!(
            r#"{{"threadId":"t","runId":"r","messages":[{{"id":"u1","role":"user","content":{content}}}]}}"#
        )
    }

    #[test]
    fn decodes_complete_input() {
        let input = decode(r#"{"threadId":"thread-1","runId":"run-1","state":{"n":1.20},"context":[{"description":"page","value":"home"}],"tools":[{"name":"pick","parameters":{"type":"object","properties":{"n":{"type":"number"}}}}],"messages":[{"id":"u1","role":"user","content":[{"type":"text","text":"Hi"}]}]}"#).unwrap();
        assert_eq!(input.thread_id, "thread-1");
        assert_eq!(input.run_id, "run-1");
        assert_eq!(input.new_messages.len(), 1);
        assert_eq!(input.tools.len(), 1);
        assert_eq!(input.context.len(), 1);
        assert!(!input.state_unset);
    }

    #[test]
    fn rejects_body_shapes_and_trailing_data() {
        assert!(decode(r#"{"threadId":"t"#)
            .unwrap_err()
            .contains("invalid JSON body"));
        assert_eq!(
            decode("[]").unwrap_err(),
            "request body must be a RunAgentInput object"
        );
        assert!(decode(r#"{"threadId":"t"} {}"#)
            .unwrap_err()
            .contains("unexpected data"));
        assert!(decode(r#"{"threadId":"t"}]"#)
            .unwrap_err()
            .contains("unexpected data"));
    }

    #[test]
    fn validates_ids_and_thread_token() {
        let valid = user(r#""Hi""#);
        assert_eq!(decode(&valid.replace(r#""threadId":"t""#, r#""threadId":"..""#)).unwrap_err(), "threadId must start with a letter or digit and contain only letters, digits, '.', '_' and '-'");
        assert!(decode(&valid.replace(r#""runId":"r""#, r#""runId":"""#))
            .unwrap_err()
            .contains("runId is required"));
    }

    #[test]
    fn decodes_only_the_trailing_user_turn() {
        let input = decode(r#"{"threadId":"t","runId":"r","messages":[{"id":"u1","role":"user","content":[{"type":"image"}]},{"id":"a1","role":"assistant","content":9},{"id":"u2","role":"user","content":"Hi"}]}"#).unwrap();
        assert_eq!(input.new_messages.len(), 1);
        assert_eq!(input.new_messages[0].id, "u2");
    }

    #[test]
    fn rejects_invalid_tail_content_and_duplicates() {
        assert!(decode(&user(r#""  ""#))
            .unwrap_err()
            .contains("content is empty"));
        let duplicate = r#"{"threadId":"t","runId":"r","messages":[{"id":"u1","role":"user","content":"one"},{"id":"u1","role":"user","content":"two"}]}"#;
        assert!(decode(duplicate).unwrap_err().contains("duplicate id"));
    }

    #[test]
    fn validates_frontend_tools() {
        let base = |tools: &str| {
            format!(
                r#"{{"threadId":"t","runId":"r","tools":{tools},"messages":[{{"id":"u1","role":"user","content":"Hi"}}]}}"#
            )
        };
        let got = decode(&base(
            r#"[{"name":"pick","description":"d","parameters":{"type":"object"}}]"#,
        ))
        .unwrap();
        assert!(got.tools[0].client_executed);
        for (tools, want) in [
            (r#"[{"name":"pick date"}]"#, "name must be"),
            (r#"[{"name":"a"},{"name":"a"}]"#, "duplicate name"),
            (
                r#"[{"name":"a","parameters":{"type":"array"}}]"#,
                "type must be",
            ),
            (
                r#"[{"name":"a","parameters":{"type":"object","required":5}}]"#,
                "invalid JSON schema",
            ),
        ] {
            assert!(decode(&base(tools)).unwrap_err().contains(want));
        }
    }

    #[test]
    fn validates_resume_entries() {
        let base = |resume: &str| {
            format!(r#"{{"threadId":"t","runId":"r","resume":{resume},"messages":[]}}"#)
        };
        let got = decode(&base(
            r#"[{"interruptId":"i","status":"resolved","payload":{"decision":"approve"}}]"#,
        ))
        .unwrap();
        assert_eq!(got.resume[0].decision, "approve");
        for (resume, want) in [
            (r#"[{"status":"cancelled"}]"#, "interruptId is required"),
            (r#"[{"interruptId":"i","status":"done"}]"#, "status must be"),
            (
                r#"[{"interruptId":"i","status":"resolved"}]"#,
                "payload: must be an object",
            ),
            (
                r#"[{"interruptId":"i","status":"cancelled","payload":{}}]"#,
                "takes no payload",
            ),
        ] {
            assert!(decode(&base(resume)).unwrap_err().contains(want));
        }
    }

    #[test]
    fn absent_and_null_state_are_empty_and_unset() {
        for body in [
            user(r#""Hi""#),
            user(r#""Hi""#).replace("\"messages\"", "\"state\":null,\"messages\""),
        ] {
            let input = decode(&body).unwrap();
            assert!(input.state_unset);
            assert_eq!(jsonpatch::encode_to_string(&input.state), "{}");
        }
    }

    #[test]
    fn unknown_roles_are_dropped_with_warning() {
        let input = decode(r#"{"threadId":"t","runId":"r","messages":[{"id":"x","role":"robot","content":7},{"id":"u1","role":"user","content":"Hi"}]}"#).unwrap();
        assert_eq!(input.warnings.list.len(), 1);
        assert!(input.warnings.list[0].contains("unknown role"));
    }
}
