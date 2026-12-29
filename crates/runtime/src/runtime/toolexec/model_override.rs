//! Port of docker-agent `pkg/runtime/toolexec/model_override.go`.

use std::collections::HashMap;

use ruagent_core::tools::{Tool, ToolCall};

/// Go `ResolveModelOverride`: the per-toolset model override of the first
/// call whose tool declares one, or empty.
pub fn resolve_model_override(calls: &[ToolCall], agent_tools: &[Tool]) -> String {
    if calls.is_empty() {
        return String::new();
    }
    let by_name: HashMap<&str, &Tool> = agent_tools.iter().map(|t| (t.name.as_str(), t)).collect();
    for call in calls {
        let declared = by_name.get(call.function.name.as_str());
        if let Some(t) = declared.filter(|t| !t.model_override.is_empty()) {
            tracing::debug!(tool = %call.function.name, model = %t.model_override, "Per-tool model override detected");
            return t.model_override.clone();
        }
    }
    String::new()
}

/// Port of `model_override_test.go`.
#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, model_override: &str) -> Tool {
        Tool {
            name: name.into(),
            model_override: model_override.into(),
            ..Default::default()
        }
    }

    fn call(name: &str) -> ToolCall {
        ToolCall::function("", name, "")
    }

    #[test]
    fn test_resolve_model_override_no_calls() {
        assert!(resolve_model_override(&[], &[]).is_empty());
    }

    #[test]
    fn test_resolve_model_override_no_override() {
        let tools = [tool("read_file", ""), tool("write_file", "")];
        assert!(resolve_model_override(&[call("read_file")], &tools).is_empty());
    }

    #[test]
    fn test_resolve_model_override_single_override() {
        let tools = [
            tool("read_file", "openai/gpt-4o-mini"),
            tool("write_file", ""),
        ];
        assert_eq!(
            resolve_model_override(&[call("read_file")], &tools),
            "openai/gpt-4o-mini"
        );
    }

    #[test]
    fn test_resolve_model_override_first_override_wins() {
        let tools = [
            tool("read_file", "openai/gpt-4o-mini"),
            tool("search_kb", "anthropic/claude-haiku"),
        ];
        assert_eq!(
            resolve_model_override(&[call("read_file"), call("search_kb")], &tools),
            "openai/gpt-4o-mini"
        );
    }

    #[test]
    fn test_resolve_model_override_mixed_override_and_non_override() {
        let tools = [
            tool("read_file", ""),
            tool("search_kb", "openai/gpt-4o-mini"),
        ];
        // read_file comes first but has no override, so search_kb's wins.
        assert_eq!(
            resolve_model_override(&[call("read_file"), call("search_kb")], &tools),
            "openai/gpt-4o-mini"
        );
    }

    #[test]
    fn test_resolve_model_override_unknown_tool() {
        let tools = [tool("read_file", "")];
        assert!(resolve_model_override(&[call("unknown_tool")], &tools).is_empty());
    }
}
