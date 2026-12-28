//! Port of `pkg/tools/builtin/environment`. Tool-name constants are frozen API.
//!
//! Go reads `runtime.GOOS` and `shellpath.DetectShell()`; the Rust port reads
//! `std::env::consts::OS` and the same `shellpath` re-export the shell toolset
//! uses, so the model sees the same shell the shell tool would run.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolAnnotations, ToolCallResult, ToolSet};
use ruagent_core::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::capabilities::Instructable;
use crate::handler::new_handler;
use crate::support::shellpath::{detect_shell, shell_base_name};

/// Go `ToolNameGetEnvironmentInfo`.
pub const TOOL_NAME_GET_ENVIRONMENT_INFO: &str = "get_environment_info";

/// Go `category`.
const CATEGORY: &str = "environment";

/// Go `Args` — intentionally zero fields: the tool must not accept model- or
/// user-steered inputs, so the safety surface is what the code decides to
/// read, not what the caller asks for.
#[derive(Deserialize)]
pub struct Args {}

/// Go `Info` — the tool's fixed output shape. Deliberately narrow: OS and
/// shell only, no working directory, no full paths, no username. Anything
/// user-controlled would land in the conversation transcript.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Info {
    pub os: String,
    pub shell: String,
}

/// Go `MustSchemaFor[Args]()`: a zero-field struct emits no `properties`.
pub fn args_schema() -> Value {
    json!({"type": "object", "additionalProperties": false})
}

/// Go `MustSchemaFor[Info]()`.
pub fn info_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "os": {"type": "string"},
            "shell": {"type": "string"}
        },
        "required": ["os", "shell"],
        "additionalProperties": false
    })
}

pub struct EnvironmentToolSet;

impl EnvironmentToolSet {
    /// Go `New`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self)
    }

    /// Go `CreateToolSet` (used by the toolsets registry).
    pub fn create() -> Result<Arc<Self>> {
        Ok(Self::new())
    }
}

impl Default for EnvironmentToolSet {
    fn default() -> Self {
        Self
    }
}

impl Instructable for EnvironmentToolSet {
    fn instructions(&self) -> String {
        r#"## Environment Info

Call get_environment_info when you're unsure which shell syntax to use.
Returns the OS and the resolved shell (e.g. {"os":"Windows","shell":"powershell"}),
nothing else. Cheap: no arguments, no side effects, auto-approved."#
            .to_string()
    }
}

#[async_trait]
impl ToolSet for EnvironmentToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        let handler =
            new_handler(args_schema(), |_ctx, _a: Args| async move { Ok(get(Args {})) });
        Ok(vec![Tool {
            name: TOOL_NAME_GET_ENVIRONMENT_INFO.into(),
            category: CATEGORY.into(),
            description: "Returns the operating system and resolved shell that will run shell-tool commands (e.g. {\"os\":\"Windows\",\"shell\":\"powershell\"}). No arguments, no side effects. Call this when unsure which shell syntax to use.".into(),
            parameters: args_schema(),
            output_schema: info_schema(),
            handler: Some(handler),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "Environment Info".into(),
                ..Default::default()
            },
            add_description_parameter: true,
            ..Default::default()
        }])
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `get`: both reads are cheap and pure, so the `'static` handler closure
/// rebuilds the info per call instead of capturing a toolset.
fn get(_args: Args) -> ToolCallResult {
    // Go ignores the DetectShell error and reports the base name of whatever
    // was resolved (possibly empty).
    let (shell_path, _) = detect_shell();
    let info = Info {
        os: display_os(),
        shell: shell_base_name(&shell_path),
    };
    match serde_json::to_string(&info) {
        Ok(payload) => ToolCallResult::success(payload),
        Err(e) => ToolCallResult::error(format!("Error marshaling environment info: {e}")),
    }
}

/// Go `displayOS` mirrors the labels used by the shell tool description so
/// the value the model sees here matches what it saw in the shell tool schema.
fn display_os() -> String {
    match std::env::consts::OS {
        "macos" => "macOS".to_string(),
        "windows" => "Windows".to_string(),
        "linux" => "Linux".to_string(),
        // Go returns `runtime.GOOS` verbatim for the rest; the Rust constant
        // is the closest equivalent (naming differs: "freebsd" etc.).
        other => other.to_string(),
    }
}

#[cfg(test)]
#[path = "environment_tests.rs"]
mod tests;
