//! Port of `github.com/rumpl/harness/codex` (`codex.go`, `parse.go`,
//! `validate.go`): the OpenAI Codex CLI driver.

use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessEventType as T};
use serde_json::{Map, Value};

use super::base::{
    event, extract_codex_usage, levels, parse_json, str_field, CliProvider, EffortCapabilities,
    StreamParser, StreamValidator, EFFORT_HIGH, EFFORT_LOW, EFFORT_MEDIUM, EFFORT_XHIGH,
};

const SUPPORTED_EFFORTS: &[&str] = &[EFFORT_LOW, EFFORT_MEDIUM, EFFORT_HIGH, EFFORT_XHIGH];

/// Go `codex.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    model: String,
    effort: String,
}

impl Provider {
    /// Go `codex.New` + `WithEffort`.
    pub fn new(model: &str, effort: &str) -> Self {
        Self {
            model: model.to_string(),
            effort: effort.to_string(),
        }
    }

    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut args = vec!["codex".to_string(), "exec".to_string()];
        if !session_id.is_empty() {
            args.extend(["resume".into(), session_id.to_string()]);
        }
        args.extend([
            "--json".into(),
            "--dangerously-bypass-approvals-and-sandbox".into(),
        ]);
        if !self.model.is_empty() {
            args.extend(["-m".into(), self.model.clone()]);
        }
        if !self.effort.is_empty() {
            args.extend([
                "-c".into(),
                format!("model_reasoning_effort={}", self.effort),
            ]);
        }
        args.push(prompt.to_string());
        args
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        "codex"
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
    fn new_stream_validator(&self) -> Option<Box<dyn StreamValidator>> {
        Some(Box::<TurnValidator>::default())
    }
    fn effort_capabilities(&self) -> Option<EffortCapabilities> {
        Some(EffortCapabilities {
            levels: levels(SUPPORTED_EFFORTS),
            current: self.effort.clone(),
        })
    }
}

/// Go `codex.parseStreamLine` (stateless).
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
        "thread.started" => {
            let id = str_field(&obj, "thread_id");
            if id.is_empty() {
                return Vec::new();
            }
            let mut ev = event(T::SessionId);
            ev.session_id = id.to_string();
            vec![ev]
        }
        "item.completed" => {
            let Some(item) = obj.get("item").and_then(Value::as_object) else {
                return Vec::new();
            };
            match str_field(item, "type") {
                "agent_message" => {
                    let Some(text) = item.get("text").and_then(Value::as_str) else {
                        return Vec::new();
                    };
                    let mut t = event(T::Text);
                    t.text = text.to_string();
                    let mut r = event(T::Result);
                    r.result = text.to_string();
                    vec![t, r]
                }
                "command_execution" => {
                    let mut ev = event(T::ToolResult);
                    ev.tool_id = first_string(item, &["id", "call_id", "tool_call_id"]).to_string();
                    ev.tool_name = "Bash".into();
                    ev.tool_output = command_output(item);
                    ev.tool_error = command_errored(item);
                    vec![ev]
                }
                _ => Vec::new(),
            }
        }
        "item.started" => {
            let Some(item) = obj.get("item").and_then(Value::as_object) else {
                return Vec::new();
            };
            if str_field(item, "type") != "command_execution" {
                return Vec::new();
            }
            let Some(command) = item.get("command").and_then(Value::as_str) else {
                return Vec::new();
            };
            let mut ev = event(T::ToolCall);
            ev.tool_id = first_string(item, &["id", "call_id", "tool_call_id"]).to_string();
            ev.tool_name = "Bash".into();
            ev.tool_args = command.to_string();
            vec![ev]
        }
        "turn.completed" => match extract_codex_usage(&obj) {
            Some(usage) => {
                let mut ev = event(T::Result);
                ev.usage = Some(usage);
                vec![ev]
            }
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn first_string<'a>(m: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|k| m.get(*k).and_then(Value::as_str))
        .unwrap_or("")
}

const OUTPUT_KEYS: &[&str] = &["output", "aggregated_output", "stdout", "stderr"];

fn command_output(item: &Map<String, Value>) -> String {
    let out = first_string(item, OUTPUT_KEYS);
    if !out.is_empty() {
        return out.to_string();
    }
    item.get("result")
        .and_then(Value::as_object)
        .map(|r| first_string(r, OUTPUT_KEYS).to_string())
        .unwrap_or_default()
}

fn command_errored(item: &Map<String, Value>) -> bool {
    if let Some(b) = item.get("is_error").and_then(Value::as_bool) {
        return b;
    }
    if let Some(code) = item.get("exit_code").and_then(Value::as_f64) {
        return code as i64 != 0;
    }
    let status = first_string(item, &["status"]).to_lowercase();
    status == "failed" || status == "error"
}

/// Go `turnValidator`.
#[derive(Default)]
pub struct TurnValidator {
    completed: bool,
}

impl StreamValidator for TurnValidator {
    fn validate_stream_line(&mut self, line: &str) -> std::result::Result<(), String> {
        if line.trim().is_empty() {
            return Ok(());
        }
        // Decoder errors can quote raw input; never expose stream contents.
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return Err("invalid Codex JSON event".into());
        };
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        match typ {
            "" => return Err("invalid Codex JSON event: missing event type".into()),
            "turn.started" => self.completed = false,
            "turn.completed" => self.completed = true,
            "turn.failed" => return Err("codex turn failed".into()),
            _ => {}
        }
        Ok(())
    }

    fn end_stream(&mut self) -> std::result::Result<(), String> {
        if !self.completed {
            return Err("codex stream ended without turn.completed".into());
        }
        Ok(())
    }
}
