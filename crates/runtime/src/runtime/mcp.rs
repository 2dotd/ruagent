//! Seam types ported from docker-agent `pkg/tools/prompts.go` — MCP prompt
//! metadata.
//!
//! Go keeps these in `pkg/tools`; the Rust `ruagent-tools` crate has not
//! ported MCP prompt discovery yet, so the runtime owns the wire types
//! until it does (seam pattern, see docs/port/runtime.md). When the tools
//! crate ports `prompts.go`, move these types there and re-export.

use serde::{Deserialize, Serialize};

/// Go `tools.PromptInfo`: metadata about an available MCP prompt.
///
/// JSON tags match Go 1:1 (no omitempty — all fields always serialize).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptInfo {
    /// The prompt name/identifier.
    #[serde(default)]
    pub name: String,
    /// Human-readable description of what this prompt does.
    #[serde(default)]
    pub description: String,
    /// List of arguments this prompt accepts.
    #[serde(default)]
    pub arguments: Vec<PromptArgument>,
}

/// Go `tools.PromptArgument`: a single argument for an MCP prompt.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptArgument {
    /// The name of the argument.
    #[serde(default)]
    pub name: String,
    /// Human-readable description of the argument.
    #[serde(default)]
    pub description: String,
    /// Whether this argument is required.
    #[serde(default)]
    pub required: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Wire format: Go marshals every field unconditionally (no omitempty).
    #[test]
    fn prompt_info_wire_format_matches_go_json_tags() {
        let v = serde_json::to_value(PromptInfo::default()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"name": "", "description": "", "arguments": []})
        );

        let v = serde_json::to_value(PromptArgument::default()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"name": "", "description": "", "required": false})
        );
    }

    // Go unmarshal tolerates missing fields (zero values).
    #[test]
    fn prompt_info_roundtrips_go_shaped_json() {
        let json = r#"{"name":"deploy","description":"Deploy the app","arguments":[{"name":"env","description":"Target environment","required":true}]}"#;
        let p: PromptInfo = serde_json::from_str(json).unwrap();
        assert_eq!(p.name, "deploy");
        assert_eq!(p.arguments.len(), 1);
        assert_eq!(p.arguments[0].name, "env");
        assert!(p.arguments[0].required);
        assert_eq!(serde_json::to_string(&p).unwrap(), json);

        let partial: PromptInfo = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert_eq!(partial.description, "");
        assert!(partial.arguments.is_empty());
    }
}
