//! Port of `pkg/permissions/grant.go`.

use ruagent_core::tools::ToolCall;

use super::Args;
use crate::support::safety::{command_arg, is_command_tool};

/// Go `BuildPermissionPattern`: `shell:cmd=<first word>*` for command tools.
pub fn build_permission_pattern(call: &ToolCall) -> String {
    let tool = &call.function.name;
    if is_command_tool(tool) {
        if let Ok(args) =
            crate::handler::unmarshal_tool_arguments::<Args>(call, &serde_json::Value::Null)
        {
            if let Some(cmd) = command_arg(Some(&args)) {
                if let Some(word) = cmd.split_whitespace().next() {
                    return format!("{tool}:cmd={word}*");
                }
            }
        }
    }
    tool.clone()
}

/// Go `ScopedPermissionPattern`: "" when a command call cannot be scoped.
pub fn scoped_permission_pattern(call: &ToolCall) -> String {
    let pattern = build_permission_pattern(call);
    if !is_command_tool(&call.function.name) {
        return pattern;
    }
    let Some((_, cmd)) = pattern.split_once(":cmd=") else {
        return String::new();
    };
    let word = cmd.strip_suffix('*').unwrap_or(cmd);
    if word.is_empty() || word.contains(['*', '?', '[', '\\', ':']) {
        return String::new();
    }
    pattern
}

pub fn always_allow_label(pattern: &str) -> String {
    format!("always allow {}", pattern_label(pattern))
}

pub fn pattern_label(pattern: &str) -> String {
    let p = pattern.split_once(":cmd=").map_or(pattern, |(_, c)| c);
    p.split_whitespace().collect::<Vec<_>>().join(" ")
}
