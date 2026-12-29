//! Port of `pkg/skills/mcp.go`: Agent Skills served by MCP servers
//! (`io.modelcontextprotocol/skills`, SEP-2640).

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::Result;

const MCP_SKILL_REF_PREFIX: &str = "mcp:";

/// Go `MCPSkillSummary`: a skill advertised by a connected MCP server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpSkillSummary {
    pub uri: String,
    pub name: String,
    pub description: String,
    /// Relative supporting file paths (excluding SKILL.md).
    pub files: Vec<String>,
    pub dynamic: bool,
}

/// Go `MCPSkillProvider`: implemented by MCP toolsets that can discover and
/// serve verified Agent Skills.
#[async_trait]
pub trait McpSkillProvider: Send + Sync {
    /// The host-assigned label for this server (never its self-reported
    /// `serverInfo.name`).
    fn skill_origin(&self) -> String;
    /// Connected, opted in, and declares both resources and the skills
    /// extension.
    fn supports_mcp_skills(&self) -> bool;
    /// Validated skill entries, without fetching SKILL.md or file bodies.
    async fn list_mcp_skills(&self, ctx: &Context) -> Result<Vec<McpSkillSummary>>;
    /// Loads and verifies SKILL.md by URI and returns origin-tagged content.
    async fn read_mcp_skill(&self, ctx: &Context, uri: &str) -> Result<String>;
    /// Reads and verifies a supporting file of a loaded skill (or lists a
    /// directory when `rel_path` is empty, `.`, or ends with `/`).
    async fn read_mcp_skill_file(
        &self,
        ctx: &Context,
        skill_uri: &str,
        rel_path: &str,
    ) -> Result<String>;
}

/// Go `FormatMCPSkillRef`: `mcp:<path-escaped origin>/<uri>`.
pub fn format_mcp_skill_ref(origin: &str, uri: &str) -> String {
    format!(
        "{MCP_SKILL_REF_PREFIX}{}/{uri}",
        crate::builtin::openapi::go_path_escape(origin)
    )
}

/// Go `ParseMCPSkillRef`: `(origin, uri)` for `mcp:<origin>/<uri>`, where
/// the uri must carry a scheme.
pub fn parse_mcp_skill_ref(r: &str) -> Option<(String, String)> {
    let rest = r.strip_prefix(MCP_SKILL_REF_PREFIX)?;
    let (raw_origin, uri) = rest.split_once('/')?;
    if raw_origin.is_empty() || uri.is_empty() || !uri.contains("://") {
        return None;
    }
    let origin = super::github::path_unescape(raw_origin).filter(|o| !o.is_empty())?;
    Some((origin, uri.to_string()))
}
