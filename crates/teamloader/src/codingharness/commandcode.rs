//! Port of `github.com/rumpl/harness/commandcode` (`commandcode.go`,
//! `parse.go`): the Command Code (`cmd`) CLI driver.
//!
//! Deviation: Go's `json.Encoder` HTML-escapes `<`, `>` and `&` in tool
//! arguments; serde_json does not.

use ruagent_runtime::runtime::harness::{HarnessEvent, HarnessEventType as T, HarnessUsage};
use serde_json::Value;

use super::base::{
    event, json_object_string, levels, str_field, CliProvider, EffortCapabilities, StreamParser,
    EFFORT_HIGH, EFFORT_LOW, EFFORT_MAX, EFFORT_MEDIUM, EFFORT_XHIGH,
};

const SUPPORTED_EFFORTS: &[&str] = &[
    EFFORT_LOW,
    EFFORT_MEDIUM,
    EFFORT_HIGH,
    EFFORT_XHIGH,
    EFFORT_MAX,
];

/// Go `commandcode.provider`.
#[derive(Debug, Clone, Default)]
pub struct Provider {
    model: String,
    effort: String,
}

impl Provider {
    /// Go `commandcode.New` + `WithEffort`.
    pub fn new(model: &str, effort: &str) -> Self {
        Self {
            model: model.to_string(),
            effort: effort.to_string(),
        }
    }

    fn args(&self, session_id: &str, prompt: &str) -> Vec<String> {
        let mut argv: Vec<String> = ["cmd", "-p", "--output-format", "json", "--yolo"]
            .map(String::from)
            .to_vec();
        if !self.model.is_empty() {
            argv.extend(["--model".into(), self.model.clone()]);
        }
        if !self.effort.is_empty() {
            argv.extend(["--effort".into(), self.effort.clone()]);
        }
        if !session_id.is_empty() {
            argv.extend(["-r".into(), session_id.to_string()]);
        }
        argv.push(prompt.to_string());
        argv
    }
}

impl CliProvider for Provider {
    fn name(&self) -> &str {
        "command-code"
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

/// Go `commandcode.parser`: carries `run_end`'s turn count to the result.
#[derive(Default)]
pub struct Parser {
    pending_num_turns: i64,
}

impl StreamParser for Parser {
    fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        if !line.starts_with('{') {
            return Vec::new();
        }
        let Ok(Value::Object(env)) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        match str_field(&env, "type") {
            "event" => self.parse_event(env.get("event")),
            "result" => self.parse_result(&env),
            _ => Vec::new(),
        }
    }
}

impl Parser {
    fn parse_event(&mut self, raw: Option<&Value>) -> Vec<HarnessEvent> {
        let Some(ev) = raw.and_then(Value::as_object) else {
            return Vec::new();
        };
        let typ = str_field(ev, "type");
        if typ == "run_end" {
            let turns = ev
                .get("result")
                .and_then(|r| r.get("turnCount"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if turns > 0 {
                self.pending_num_turns = turns;
            }
            return Vec::new();
        }
        match typ {
            "run_start" => {
                let id = str_field(ev, "sessionId");
                if id.is_empty() {
                    return Vec::new();
                }
                let mut out = event(T::SessionId);
                out.session_id = id.to_string();
                vec![out]
            }
            "text_delta" | "thinking_delta" => {
                let delta = str_field(ev, "delta");
                if delta.is_empty() {
                    return Vec::new();
                }
                if typ == "text_delta" {
                    let mut out = event(T::Text);
                    out.text = delta.to_string();
                    vec![out]
                } else {
                    let mut out = event(T::Reasoning);
                    out.reasoning = delta.to_string();
                    vec![out]
                }
            }
            "tool_queued" => {
                let mut out = event(T::ToolCall);
                out.tool_id = str_field(ev, "toolCallId").to_string();
                out.tool_name = str_field(ev, "toolName").to_string();
                out.tool_args = json_object_string(ev.get("input"));
                vec![out]
            }
            "tool_completed" => {
                let mut out = event(T::ToolResult);
                out.tool_id = str_field(ev, "toolCallId").to_string();
                out.tool_name = str_field(ev, "toolName").to_string();
                let items = ev.get("result").and_then(Value::as_array);
                for item in items.into_iter().flatten().filter_map(Value::as_object) {
                    if str_field(item, "type") == "error" {
                        out.tool_error = true;
                    }
                    out.tool_output.push_str(str_field(item, "text"));
                }
                vec![out]
            }
            _ => Vec::new(),
        }
    }

    fn parse_result(&mut self, env: &serde_json::Map<String, Value>) -> Vec<HarnessEvent> {
        let num = |m: &serde_json::Map<String, Value>, k: &str| {
            m.get(k).and_then(Value::as_i64).unwrap_or(0)
        };
        let mut usage = env.get("usage").map(|u| {
            let m = u.as_object().cloned().unwrap_or_default();
            HarnessUsage {
                input_tokens: num(&m, "inputTokens"),
                output_tokens: num(&m, "outputTokens"),
                cache_read_input_tokens: num(&m, "cacheReadTokens"),
                cache_creation_input_tokens: num(&m, "cacheWriteTokens"),
                total_cost_usd: 0.0,
            }
        });
        // NumTurns is not carried by the runtime usage; a turn count alone
        // still yields an (empty) usage, as Go does.
        if self.pending_num_turns > 0 {
            usage.get_or_insert_with(HarnessUsage::default);
            self.pending_num_turns = 0;
        }
        let mut ev = event(T::Result);
        ev.result = str_field(env, "finalText").to_string();
        ev.usage = usage;
        vec![ev]
    }
}
