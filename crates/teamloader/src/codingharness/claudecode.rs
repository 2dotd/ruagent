//! Port of `github.com/rumpl/harness/claudecode` (`claudecode.go`,
//! `parse.go`): the Claude Code CLI driver.

use std::collections::{HashMap, HashSet};

use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessEventType as T};
use serde_json::{Map, Value};

use super::base::{
    event, extract_usage, json_object_string, levels, parse_json, str_field, CliProvider,
    EffortCapabilities, StreamParser, EFFORT_HIGH, EFFORT_LOW, EFFORT_MAX, EFFORT_MEDIUM,
    EFFORT_XHIGH,
};

const SUPPORTED_EFFORTS: &[&str] = &[
    EFFORT_LOW,
    EFFORT_MEDIUM,
    EFFORT_HIGH,
    EFFORT_XHIGH,
    EFFORT_MAX,
];

/// Go `claudecode.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    model: String,
    effort: String,
}

impl Provider {
    /// Go `claudecode.New`: the `anthropic/` prefix is stripped because
    /// Claude Code expects bare Claude model IDs.
    pub fn new(model: &str, effort: &str) -> Self {
        Self {
            model: model
                .strip_prefix("anthropic/")
                .unwrap_or(model)
                .to_string(),
            effort: effort.to_string(),
        }
    }

    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut args: Vec<String> = [
            "claude",
            "--print",
            "--verbose",
            "--dangerously-skip-permissions",
            "--include-partial-messages",
            "--output-format",
            "stream-json",
        ]
        .map(String::from)
        .to_vec();
        if !self.model.is_empty() {
            args.extend(["--model".into(), self.model.clone()]);
        }
        if !self.effort.is_empty() {
            args.extend(["--effort".into(), self.effort.clone()]);
        }
        if !session_id.is_empty() {
            args.extend(["--resume".into(), session_id.to_string()]);
        }
        args.extend(["-p".into(), prompt.to_string()]);
        args
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        "claude-code"
    }
    fn print_args(&self, prompt: &str) -> Vec<String> {
        self.args("", prompt)
    }
    fn resume_args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        self.args(session_id, prompt)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::<Parser>::default()
    }
    fn effort_capabilities(&self) -> Option<EffortCapabilities> {
        Some(EffortCapabilities {
            levels: levels(SUPPORTED_EFFORTS),
            current: self.effort.clone(),
        })
    }
}

struct StreamBlock {
    block_type: String,
    id: String,
    name: String,
}

/// Go `claudecode.parser`.
#[derive(Default)]
pub struct Parser {
    blocks: HashMap<i64, StreamBlock>,
    streamed_text_since_assistant: bool,
    emitted_tool_ids: HashSet<String>,
    emitted_tool_signatures: HashSet<String>,
    tool_names: HashMap<String, String>,
}

impl StreamParser for Parser {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        let Some(obj) = parse_json(line) else {
            return Vec::new();
        };
        match str_field(&obj, "type") {
            "system" => {
                if str_field(&obj, "subtype") != "init" {
                    return Vec::new();
                }
                let session_id = str_field(&obj, "session_id");
                if session_id.is_empty() {
                    return Vec::new();
                }
                let mut ev = event(T::SessionId);
                ev.session_id = session_id.to_string();
                vec![ev]
            }
            "assistant" => self.parse_assistant(&obj),
            "user" => self.parse_user(&obj),
            "result" => self.parse_result(&obj),
            "stream_event" => self.parse_stream_event(&obj),
            _ => Vec::new(),
        }
    }
}

impl Parser {
    fn parse_stream_event(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(inner) = obj.get("event").and_then(Value::as_object) else {
            return Vec::new();
        };
        let index = inner.get("index").and_then(Value::as_i64).unwrap_or(0);
        match str_field(inner, "type") {
            "content_block_start" => {
                let Some(cb) = inner.get("content_block").and_then(Value::as_object) else {
                    return Vec::new();
                };
                let block = StreamBlock {
                    block_type: str_field(cb, "type").to_string(),
                    id: str_field(cb, "id").to_string(),
                    name: str_field(cb, "name").to_string(),
                };
                let out = if block.block_type == "tool_use" && !block.name.is_empty() {
                    let mut ev = event(T::ToolCallStart);
                    ev.tool_id = block.id.clone();
                    ev.tool_name = block.name.clone();
                    self.mark_tool_call_emitted(&ev);
                    vec![ev]
                } else {
                    Vec::new()
                };
                self.blocks.insert(index, block);
                out
            }
            "content_block_delta" => {
                let Some(delta) = inner.get("delta").and_then(Value::as_object) else {
                    return Vec::new();
                };
                match str_field(delta, "type") {
                    "text_delta" => {
                        let text = str_field(delta, "text");
                        if text.is_empty() {
                            return Vec::new();
                        }
                        self.streamed_text_since_assistant = true;
                        let mut ev = event(T::Text);
                        ev.text = text.to_string();
                        vec![ev]
                    }
                    "thinking_delta" => {
                        let thinking = str_field(delta, "thinking");
                        if thinking.is_empty() {
                            return Vec::new();
                        }
                        let mut ev = event(T::Reasoning);
                        ev.reasoning = thinking.to_string();
                        vec![ev]
                    }
                    "input_json_delta" => {
                        let partial = str_field(delta, "partial_json");
                        match self.blocks.get(&index) {
                            Some(b)
                                if b.block_type == "tool_use"
                                    && !b.name.is_empty()
                                    && !partial.is_empty() =>
                            {
                                let mut ev = event(T::ToolCallDelta);
                                ev.tool_id = b.id.clone();
                                ev.tool_name = b.name.clone();
                                ev.tool_args = partial.to_string();
                                vec![ev]
                            }
                            _ => Vec::new(),
                        }
                    }
                    _ => Vec::new(),
                }
            }
            "content_block_stop" => match self.blocks.remove(&index) {
                Some(b) if b.block_type == "tool_use" && !b.name.is_empty() => {
                    let mut ev = event(T::ToolCall);
                    ev.tool_id = b.id;
                    ev.tool_name = b.name;
                    vec![ev]
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn parse_assistant(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(content) = obj
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let suppress_text = self.streamed_text_since_assistant;
        for block in content.iter().filter_map(Value::as_object) {
            match str_field(block, "type") {
                "text" => {
                    if suppress_text {
                        continue;
                    }
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        texts.push(t.to_string());
                    }
                }
                "tool_use" => {
                    let Some(ev) = tool_call_from_assistant_block(block) else {
                        continue;
                    };
                    if self.tool_call_emitted(&ev) {
                        continue;
                    }
                    // Flush accumulated text before the tool call.
                    if !texts.is_empty() {
                        let mut t = event(T::Text);
                        t.text = texts.concat();
                        events.push(t);
                        texts.clear();
                    }
                    self.mark_tool_call_emitted(&ev);
                    events.push(ev);
                }
                _ => {}
            }
        }
        if !texts.is_empty() {
            let mut t = event(T::Text);
            t.text = texts.concat();
            events.push(t);
        }
        self.streamed_text_since_assistant = false;
        events
    }

    fn parse_user(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(content) = obj
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        content
            .iter()
            .filter_map(Value::as_object)
            .filter(|b| str_field(b, "type") == "tool_result")
            .map(|b| {
                let id = str_field(b, "tool_use_id").to_string();
                let mut ev = event(T::ToolResult);
                ev.tool_name = self.tool_names.get(&id).cloned().unwrap_or_default();
                ev.tool_id = id;
                ev.tool_output = extract_tool_result_content(b);
                ev.tool_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                ev
            })
            .collect()
    }

    fn parse_result(&mut self, obj: &Map<String, Value>) -> Vec<HarnessEvent> {
        let Some(result) = obj.get("result").and_then(Value::as_str) else {
            return Vec::new();
        };
        let mut ev = event(T::Result);
        ev.result = result.to_string();
        ev.usage = extract_usage(obj);
        *self = Self::default();
        vec![ev]
    }

    fn tool_call_emitted(&self, ev: &HarnessEvent) -> bool {
        (!ev.tool_id.is_empty() && self.emitted_tool_ids.contains(&ev.tool_id))
            || self.emitted_tool_signatures.contains(&tool_signature(ev))
    }

    fn mark_tool_call_emitted(&mut self, ev: &HarnessEvent) {
        if !ev.tool_id.is_empty() {
            self.emitted_tool_ids.insert(ev.tool_id.clone());
            self.tool_names
                .insert(ev.tool_id.clone(), ev.tool_name.clone());
        }
        self.emitted_tool_signatures.insert(tool_signature(ev));
    }
}

fn tool_call_from_assistant_block(block: &Map<String, Value>) -> Option<HarnessEvent> {
    let name = str_field(block, "name");
    if name.is_empty() {
        return None;
    }
    let mut ev = event(T::ToolCall);
    ev.tool_id = str_field(block, "id").to_string();
    ev.tool_name = name.to_string();
    ev.tool_args = json_object_string(block.get("input"));
    Some(ev)
}

fn tool_signature(ev: &HarnessEvent) -> String {
    format!("{}\x00{}", ev.tool_name, ev.tool_args)
}

fn extract_tool_result_content(block: &Map<String, Value>) -> String {
    match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        Some(Value::Object(m)) => str_field(m, "text").to_string(),
        _ => String::new(),
    }
}
