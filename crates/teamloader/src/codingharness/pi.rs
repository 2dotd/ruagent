//! Port of `github.com/rumpl/harness/pi` (`pi.go`, `parse.go`): the Pi
//! coding agent CLI driver.

use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessEventType as T};
use serde_json::{Map, Value};

use super::base::{
    event, extract_pi_usage, json_object_string, levels, parse_json, str_field, CliProvider,
    EffortCapabilities, StreamParser, EFFORT_HIGH, EFFORT_LOW, EFFORT_MAX, EFFORT_MEDIUM,
    EFFORT_MINIMAL, EFFORT_NONE, EFFORT_XHIGH,
};

const SUPPORTED_EFFORTS: &[&str] = &[
    EFFORT_NONE,
    EFFORT_MINIMAL,
    EFFORT_LOW,
    EFFORT_MEDIUM,
    EFFORT_HIGH,
    EFFORT_XHIGH,
    EFFORT_MAX,
];

/// Go `pi.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    model: String,
    effort: String,
}

impl Provider {
    /// Go `pi.New` + `WithEffort`.
    pub fn new(model: &str, effort: &str) -> Self {
        Self {
            model: model.to_string(),
            effort: effort.to_string(),
        }
    }

    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut args: Vec<String> = ["pi", "-p", "--mode", "json"].map(String::from).to_vec();
        if !self.model.is_empty() {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if !self.effort.is_empty() {
            args.extend(["--thinking".into(), thinking_arg(&self.effort).to_string()]);
        }
        if !session_id.is_empty() {
            args.extend(["--session".into(), session_id.to_string()]);
        }
        args.push(prompt.to_string());
        args
    }
}

/// Go `thinkingArg`: Pi spells "none" as "off".
fn thinking_arg(effort: &str) -> &str {
    if effort == EFFORT_NONE {
        "off"
    } else {
        effort
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        "pi"
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.args("", prompt)
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.args(session_id, prompt)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::new(Parser)
    }
    fn effort_capabilities(&self) -> Option<EffortCapabilities> {
        Some(EffortCapabilities {
            levels: levels(SUPPORTED_EFFORTS),
            current: self.effort.clone(),
        })
    }
}

/// Go `pi.parseStreamLine` (stateless).
pub struct Parser;

impl StreamParser for Parser {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        parse_stream_line(line)
    }
}

/// Go `parseStreamLine`.
pub fn parse_stream_line(line: &str) -> Vec<HarnessEvent> {
    let Some(obj) = parse_json(line) else {
        return Vec::new();
    };
    match str_field(&obj, "type") {
        "session" => {
            let id = str_field(&obj, "id");
            if id.is_empty() {
                return Vec::new();
            }
            let mut ev = event(T::SessionId);
            ev.session_id = id.to_string();
            vec![ev]
        }
        "message_update" => {
            let Some(ev) = obj.get("assistantMessageEvent").and_then(Value::as_object) else {
                return Vec::new();
            };
            if str_field(ev, "type") != "text_delta" {
                return Vec::new();
            }
            let delta = str_field(ev, "delta");
            if delta.is_empty() {
                return Vec::new();
            }
            let mut out = event(T::Text);
            out.text = delta.to_string();
            vec![out]
        }
        "tool_execution_start" => {
            let name = str_field(&obj, "toolName");
            if name.is_empty() {
                return Vec::new();
            }
            let mut ev = event(T::ToolCall);
            ev.tool_id = str_field(&obj, "toolCallId").to_string();
            ev.tool_name = name.to_string();
            ev.tool_args = json_object_string(obj.get("args"));
            vec![ev]
        }
        "tool_execution_end" => {
            let mut ev = event(T::ToolResult);
            ev.tool_id = str_field(&obj, "toolCallId").to_string();
            ev.tool_name = str_field(&obj, "toolName").to_string();
            ev.tool_output = obj
                .get("result")
                .and_then(Value::as_object)
                .map(|r| content_blocks_text(r.get("content")))
                .unwrap_or_default();
            ev.tool_error = obj.get("isError").and_then(Value::as_bool).unwrap_or(false);
            vec![ev]
        }
        "agent_end" => parse_agent_end(&obj),
        _ => Vec::new(),
    }
}

fn content_blocks_text(raw: Option<&Value>) -> String {
    let Some(blocks) = raw.and_then(Value::as_array) else {
        return String::new();
    };
    blocks
        .iter()
        .filter_map(Value::as_object)
        .filter(|b| matches!(str_field(b, "type"), "" | "text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect()
}

fn parse_agent_end(obj: &Map<String, Value>) -> Vec<HarnessEvent> {
    let Some(msgs) = obj.get("messages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(last) = msgs
        .iter()
        .rev()
        .filter_map(Value::as_object)
        .find(|m| str_field(m, "role") == "assistant")
    else {
        return Vec::new();
    };
    let mut ev = event(T::Result);
    ev.result = last
        .get("content")
        .and_then(Value::as_array)
        .map(|c| {
            c.iter()
                .filter_map(Value::as_object)
                .filter(|b| str_field(b, "type") == "text")
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    ev.usage = extract_pi_usage(last);
    vec![ev]
}
