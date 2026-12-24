//! Port of `pkg/tools/mcp/prompts.go` (aliases of `pkg/tools/prompts.go`).
// Defined here until ru-tools ports `pkg/tools/prompts.go`; then re-export.

use serde::{Deserialize, Serialize};

/// Metadata about an MCP prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PromptInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub arguments: Vec<PromptArgument>,
}

/// One argument of an MCP prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PromptArgument {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

impl From<&rmcp::model::Prompt> for PromptInfo {
    fn from(p: &rmcp::model::Prompt) -> Self {
        Self {
            name: p.name.to_string(),
            description: p.description.clone().unwrap_or_default(),
            arguments: p
                .arguments
                .iter()
                .flatten()
                .map(|a| PromptArgument {
                    name: a.name.clone(),
                    description: a.description.clone().unwrap_or_default(),
                    required: a.required.unwrap_or(false),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rmcp_prompt() {
        let p: rmcp::model::Prompt = serde_json::from_value(serde_json::json!({
            "name": "greet",
            "description": "say hi",
            "arguments": [{"name": "who", "description": "target", "required": true}, {"name": "tone"}]
        }))
        .unwrap();
        let info = PromptInfo::from(&p);
        assert_eq!(info.name, "greet");
        assert_eq!(info.description, "say hi");
        assert_eq!(
            info.arguments,
            vec![
                PromptArgument {
                    name: "who".into(),
                    description: "target".into(),
                    required: true
                },
                PromptArgument {
                    name: "tone".into(),
                    description: String::new(),
                    required: false
                },
            ]
        );
    }

    #[test]
    fn prompt_without_arguments_has_empty_list() {
        let p: rmcp::model::Prompt =
            serde_json::from_value(serde_json::json!({"name": "x"})).unwrap();
        assert!(PromptInfo::from(&p).arguments.is_empty());
    }
}
