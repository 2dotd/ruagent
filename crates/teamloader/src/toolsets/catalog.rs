//! Port of `pkg/teamloader/toolsets/catalog.go`.

use serde::{Deserialize, Serialize};

pub const DOCS_BASE_URL: &str = "https://docker.github.io/docker-agent/tools/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinToolsetInfo {
    #[serde(rename = "type")]
    pub kind: String,
    pub summary: String,
    pub docs: String,
}

/// (type, docs slug, summary), sorted by type like the Go catalog.
const ENTRIES: &[(&str, &str, &str)] = &[
    (
        "a2a",
        "a2a",
        "Connect to remote agents via the Agent-to-Agent (A2A) protocol",
    ),
    ("api", "api", "Create custom tools that call HTTP APIs"),
    (
        "background_agents",
        "background-agents",
        "Dispatch work to sub-agents concurrently and collect results",
    ),
    (
        "background_jobs",
        "background-jobs",
        "Run and manage long-running shell commands",
    ),
    (
        "calculator",
        "calculator",
        "Evaluate arithmetic expressions with exact results and no code execution",
    ),
    (
        "datetime",
        "datetime",
        "Obtain the current date and time in a chosen format and timezone",
    ),
    (
        "environment",
        "environment",
        "Report the OS and resolved shell (read-only, no arguments)",
    ),
    ("fetch", "fetch", "Read content from HTTP/HTTPS URLs"),
    ("file", "file", "Read, write, and edit individual files"),
    (
        "filesystem",
        "filesystem",
        "Read, write, list, search, and navigate files and directories",
    ),
    (
        "git",
        "git",
        "Read-only git repository inspection: status, log, branches, show, blame",
    ),
    (
        "lsp",
        "lsp",
        "Connect to Language Server Protocol servers for code intelligence",
    ),
    (
        "mcp",
        "mcp",
        "Extend agents with external tools via the Model Context Protocol",
    ),
    (
        "mcp_catalog",
        "mcp-catalog",
        "Discover and activate remote MCP servers from the Docker MCP Catalog",
    ),
    (
        "memory",
        "memory",
        "Persistent key-value storage for cross-session recall",
    ),
    (
        "model_picker",
        "model-picker",
        "Let the agent pick between several models per turn",
    ),
    (
        "open_url",
        "open-url",
        "Open a fixed URL in the user's default browser",
    ),
    (
        "openapi",
        "openapi",
        "Generate tools automatically from an OpenAPI specification",
    ),
    (
        "plan",
        "plan",
        "Shared persistent scratchpad for multi-agent collaboration",
    ),
    (
        "rag",
        "rag",
        "Search document knowledge bases with hybrid retrieval (RAG)",
    ),
    (
        "random",
        "random",
        "Generate random integers between agent-chosen inclusive bounds",
    ),
    (
        "scheduler",
        "scheduler",
        "Schedule instructions to run at a time or on a recurring interval",
    ),
    (
        "script",
        "script",
        "Define custom shell scripts as named tools with typed parameters",
    ),
    (
        "session_context",
        "session_context",
        "Reference a previous session as context in the current one",
    ),
    (
        "shell",
        "shell",
        "Execute shell commands in the user's environment",
    ),
    (
        "tasks",
        "tasks",
        "Persistent task database with priorities and dependencies",
    ),
    (
        "think",
        "think",
        "Step-by-step reasoning scratchpad for planning",
    ),
    (
        "todo",
        "todo",
        "Manage a task list for complex multi-step workflows",
    ),
    (
        "user_prompt",
        "user-prompt",
        "Ask the user questions and collect interactive input",
    ),
    (
        "webhook",
        "webhook",
        "Send outbound notifications (Slack, Discord, Telegram, IFTTT, Teams, and more)",
    ),
];

/// Built-in toolset types referenced under `toolsets:` in an agent YAML.
pub static BUILTIN_TOOLSETS: std::sync::LazyLock<Vec<BuiltinToolsetInfo>> =
    std::sync::LazyLock::new(|| {
        ENTRIES
            .iter()
            .map(|(t, slug, summary)| BuiltinToolsetInfo {
                kind: (*t).to_string(),
                summary: (*summary).to_string(),
                docs: format!("{DOCS_BASE_URL}{slug}"),
            })
            .collect()
    });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn have_summaries() {
        for ts in BUILTIN_TOOLSETS.iter() {
            assert!(
                !ts.summary.is_empty(),
                "toolset {:?} must have a summary",
                ts.kind
            );
        }
    }

    #[test]
    fn sorted_unique_and_docs_prefixed() {
        let types: Vec<_> = BUILTIN_TOOLSETS.iter().map(|t| t.kind.as_str()).collect();
        let mut sorted = types.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(types, sorted);
        assert_eq!(types.len(), 30);
        assert!(BUILTIN_TOOLSETS
            .iter()
            .all(|t| t.docs.starts_with(DOCS_BASE_URL)));
    }

    #[test]
    fn json_uses_go_field_names() {
        let v = serde_json::to_value(&BUILTIN_TOOLSETS[0]).unwrap();
        assert_eq!(v["type"], "a2a");
        assert_eq!(v["docs"], "https://docker.github.io/docker-agent/tools/a2a");
    }
}
