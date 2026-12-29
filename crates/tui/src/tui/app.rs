//! Trait seam between `crate::tui` (`AppModel`) and `ruagent-app::App`,
//! plus configuration options (`Option` in Go `pkg/tui/tui.go`).

use std::sync::Arc;

use ruagent_config::types::Commands;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::session::store::Store as SessionStore;
use ruagent_runtime::session::SharedSession;
use ruagent_support::effort::Level;
use ruagent_tools::skills::Skill;
use ruagent_tools::status::ToolsetStatus;

use crate::commands::defaults::{
    AgentCommandsSource, AgentSkillsSource, AttachedFilesSource, CommandCategoriesSource,
    EffortLevelsSource, McpPromptsSource, SnapshotsSource, ToolsetStatusSource,
};
use crate::dialog::ElicitationResponder;
use crate::page::chat::ChatApp;
use crate::service::supervisor::AppHandle;

/// Sized wrapper around `Arc<dyn CommandCategoriesSource>` so generic
/// `build_command_categories<S>` accepts it without `?Sized`.
pub(crate) struct CommandSourceBox(pub(crate) Arc<dyn CommandCategoriesSource>);

impl ToolsetStatusSource for CommandSourceBox {
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        self.0.current_agent_toolset_statuses()
    }
}
impl EffortLevelsSource for CommandSourceBox {
    fn current_agent_thinking_levels(&self, ctx: &Context) -> Vec<Level> {
        self.0.current_agent_thinking_levels(ctx)
    }
}
impl AttachedFilesSource for CommandSourceBox {
    fn attached_files(&self) -> Vec<String> {
        self.0.attached_files()
    }
}
impl AgentCommandsSource for CommandSourceBox {
    fn current_agent_commands(&self, ctx: &Context) -> Commands {
        self.0.current_agent_commands(ctx)
    }
}
impl McpPromptsSource for CommandSourceBox {
    fn current_mcp_prompts(&self, ctx: &Context) -> std::collections::HashMap<String, PromptInfo> {
        self.0.current_mcp_prompts(ctx)
    }
}
impl AgentSkillsSource for CommandSourceBox {
    fn current_agent_skills(&self, ctx: &Context) -> Vec<Skill> {
        self.0.current_agent_skills(ctx)
    }
}
impl SnapshotsSource for CommandSourceBox {
    fn snapshots_enabled(&self) -> bool {
        self.0.snapshots_enabled()
    }
}

/// Application surface consumed by the top-level [`super::AppModel`].
pub trait TuiApp:
    ChatApp + CommandCategoriesSource + ElicitationResponder + AppHandle + Send + Sync
{
    fn as_chat_app(self: Arc<Self>) -> Arc<dyn ChatApp>;
    fn as_command_source(self: Arc<Self>) -> Arc<dyn CommandCategoriesSource>;
    fn as_app_handle(self: Arc<Self>) -> Arc<dyn AppHandle>;

    fn session_store(&self) -> Option<Arc<dyn SessionStore>> {
        None
    }

    fn switch_agent(&self, _agent_name: &str) -> Result<(), String> {
        Ok(())
    }

    fn current_agent_model(&self, _ctx: &Context) -> String {
        String::new()
    }

    fn available_models(&self, _ctx: &Context) -> Vec<ModelChoice> {
        Vec::new()
    }

    fn supports_model_switching(&self) -> bool {
        false
    }

    fn set_current_agent_model(&self, _ctx: &Context, _model_ref: &str) -> Result<(), String> {
        Err("model switching unsupported".to_string())
    }

    fn cycle_agent_thinking_level(&self, _ctx: &Context) -> Result<Level, String> {
        Err("thinking level cycling unsupported".to_string())
    }

    fn set_agent_thinking_level(&self, _ctx: &Context, _level: Level) -> Result<Level, String> {
        Err("thinking level unsupported".to_string())
    }

    fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>, String> {
        Ok(Vec::new())
    }

    fn restart_toolset(&self, _ctx: &Context, _name: &str) -> Result<(), String> {
        Ok(())
    }

    fn regenerate_session_title(&self, _ctx: &Context) -> Result<(), String> {
        Ok(())
    }

    fn new_session(&self) {}

    fn replace_session(&self, _ctx: &Context, _session: SharedSession) {}

    /// Go `App.ExecuteMCPPrompt`: renders the prompt to send.
    fn execute_mcp_prompt(
        &self,
        _ctx: &Context,
        _name: &str,
        _args: &std::collections::HashMap<String, String>,
    ) -> Result<String, String> {
        Err("MCP prompts are not supported by this runtime".to_string())
    }

    /// Go `App.LookupCommand`: the agent command named by `/name args`.
    fn lookup_command(&self, ctx: &Context, input: &str) -> Option<ruagent_config::types::Command> {
        let name = input.trim().strip_prefix('/')?.split_whitespace().next()?;
        ChatApp::current_agent_commands(self, ctx)
            .get(name)
            .cloned()
    }

    /// Go `App.ResolveCommand`: expands `/command args` into its prompt.
    fn resolve_command(&self, ctx: &Context, input: &str) -> String {
        self.resolve_input(ctx, input)
    }

    /// Go `App.IsRemoteRuntime`: local-credential flows are refused.
    fn is_remote_runtime(&self) -> bool {
        false
    }

    fn toggle_pause(&self) -> (bool, bool) {
        (false, false)
    }

    fn toggle_yolo(&self) -> bool {
        false
    }

    fn plain_text_transcript(&self) -> String {
        String::new()
    }

    fn startup_input(&self) -> (Option<String>, String, Vec<String>) {
        (None, String::new(), Vec::new())
    }
}
