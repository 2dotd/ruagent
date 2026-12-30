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

/// Typed failures of the optional app capabilities (Go sentinel errors
/// `runtime.ErrUnsupported`, `harness.ErrDiscoveryPending`,
/// `app.ErrTitleGenerating`, `app.ErrNothingToUndo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppError {
    Unsupported,
    DiscoveryPending,
    TitleGenerating,
    NothingToUndo,
    Other(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::Unsupported => f.write_str("unsupported"),
            AppError::DiscoveryPending => f.write_str("discovery pending"),
            AppError::TitleGenerating => f.write_str("title is being generated"),
            AppError::NothingToUndo => f.write_str("nothing to undo"),
            AppError::Other(s) => f.write_str(s),
        }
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

    /// Go `App.SendFirstMessage`: prepares the first command-line prompt and
    /// reports it as a `StartupPromptsMsg`.
    fn send_first_message(&self) -> Option<crate::tea::Cmd> {
        let (Some(prompt), _, queued) = self.startup_input() else {
            return None;
        };
        let session_id = ChatApp::session(self)
            .map(|s| s.read().unwrap().id.clone())
            .unwrap_or_default();
        let mut prompts = vec![prompt];
        prompts.extend(queued);
        Some(crate::tea::Cmd::msg(crate::messages::StartupPromptsMsg {
            session_id,
            prompts,
            first_attachment: None,
            err: None,
        }))
    }

    /// Go `App.IsCurrentOperation`: drops results of superseded operations.
    fn is_current_operation(&self, _msg: &crate::tea::Msg) -> bool {
        true
    }

    /// Go `App.Resume`: answers a tool confirmation / max-iterations prompt.
    fn resume(&self, _req: ruagent_runtime::runtime::resume::ResumeRequest) {}

    /// Go `App.TrackCurrentAgentModel`.
    fn track_current_agent_model(&self, _model: &str) {}

    /// Go `App.ExportHTML`.
    fn export_html(&self, _ctx: &Context, _filename: &str) -> Result<String, String> {
        Err("HTML export is not supported by this runtime".to_string())
    }

    /// Go `evaluation.Save`: the written file.
    fn save_eval(&self, _filename: &str) -> String {
        String::new()
    }

    /// Go `App.CompactLiveSession`.
    fn compact_live_session(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _additional_prompt: &str,
    ) -> Result<(), String> {
        Err("live session compaction is not supported by this runtime".to_string())
    }

    /// Go `App.UndoLastSnapshot`: the number of restored files.
    fn undo_last_snapshot(&self, _ctx: &Context) -> Result<usize, AppError> {
        Err(AppError::NothingToUndo)
    }

    /// Go `App.ListSnapshots`: the file count of each snapshot.
    fn list_snapshots(&self) -> Vec<i32> {
        Vec::new()
    }

    /// Go `App.ResetSnapshot`.
    fn reset_snapshot(&self, _ctx: &Context, _keep: i32) -> Result<usize, AppError> {
        Err(AppError::NothingToUndo)
    }

    /// Go `App.DropAttachedFile`: the dropped path.
    fn drop_attached_file(&self, _ctx: &Context, path: &str) -> Result<String, String> {
        Err(format!("{path} is not attached"))
    }

    /// Go `App.PermissionsInfo`.
    fn permissions_info(&self) -> Option<ruagent_runtime::runtime::PermissionsInfo> {
        None
    }

    /// Go `App.ContextBreakdown`.
    fn context_breakdown(
        &self,
        _ctx: &Context,
    ) -> Result<crate::dialog::ContextBreakdown, AppError> {
        Err(AppError::Unsupported)
    }

    /// Go `App.LiveSessions`.
    fn live_sessions(&self, _ctx: &Context) -> Vec<crate::dialog::LiveSession> {
        Vec::new()
    }

    /// Go `App.AgentConfigInfo`.
    fn agent_config_info(
        &self,
        _ctx: &Context,
        _agent_name: &str,
    ) -> crate::dialog::AgentConfigInfo {
        Default::default()
    }

    /// Go `App.PrepareSideQuery`: the runner of an isolated `/btw` request.
    fn prepare_side_query(&self, _ctx: &Context) -> Result<crate::dialog::SideQueryRunner, String> {
        Err("Side questions are not supported by this runtime".to_string())
    }

    /// Go `App.RefreshModelsCatalog`.
    fn refresh_models_catalog(&self, _ctx: &Context) -> Result<(), AppError> {
        Err(AppError::Unsupported)
    }

    /// Go `App.CurrentAgentToolsetStatuses`.
    fn agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        ToolsetStatusSource::current_agent_toolset_statuses(self)
    }
}
