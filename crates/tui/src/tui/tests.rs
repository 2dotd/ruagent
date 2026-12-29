use std::collections::HashMap;
use std::sync::Arc;

use ruagent_config::types::{Command, Commands};
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::context::Context;
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_runtime::runtime::resume::ElicitationAction;
use ruagent_runtime::runtime::QueuedMessage;
use ruagent_runtime::session::{Session, SharedSession};
use ruagent_support::effort::Level;
use ruagent_tools::skills::Skill;
use ruagent_tools::status::ToolsetStatus;
use tokio_util::sync::CancellationToken;

use crate::commands::defaults::{
    AgentCommandsSource, AgentSkillsSource, AttachedFilesSource, CommandCategoriesSource,
    EffortLevelsSource, McpPromptsSource, SnapshotsSource, ToolsetStatusSource,
};
use crate::dialog::ElicitationResponder;
use crate::messages::{Attachment, ExitSessionMsg, SendMsg};
use crate::page::chat::{ChatApp, TitleUpdateError};
use crate::service::supervisor::AppHandle;
use crate::tea::{self, Model as _, Msg, WindowSizeMsg};

use super::app::TuiApp;
use super::{new, with_app_name, with_show_banner_opt};

struct MockTuiApp {
    sess: SharedSession,
    read_only: bool,
}

impl Default for MockTuiApp {
    fn default() -> Self {
        Self {
            sess: Arc::new(std::sync::RwLock::new(Session::default())),
            read_only: false,
        }
    }
}

impl ChatApp for MockTuiApp {
    fn session(&self) -> Option<SharedSession> {
        Some(Arc::clone(&self.sess))
    }
    fn is_read_only(&self) -> bool {
        self.read_only
    }
    fn should_exit_after_first_response(&self) -> bool {
        false
    }
    fn begin_operation(&self, ctx: &Context) -> Context {
        ctx.clone()
    }
    fn run(&self, _ctx: &Context, _message: &str, _attachments: &[Attachment]) {}
    fn run_with_message(&self, _ctx: &Context, _msg: ChatMessage) {}
    fn retry(&self, _ctx: &Context) {}
    fn compact_session(&self, _ctx: &Context, _additional_prompt: &str) {}
    fn run_bang_command(&self, _ctx: &Context, _command: &str) -> String {
        String::new()
    }
    fn resolve_input(&self, _ctx: &Context, content: &str) -> String {
        content.to_string()
    }
    fn resolve_input_for_session(
        &self,
        _ctx: &Context,
        _sess: Option<&SharedSession>,
        content: &str,
    ) -> String {
        content.to_string()
    }
    fn skill_command_fork(&self, _ctx: &Context, _content: &str) -> Option<(String, String)> {
        None
    }
    fn run_skill_fork(
        &self,
        _ctx: &Context,
        _skill_name: &str,
        _task: &str,
        _attachments: &[Attachment],
    ) {
    }
    fn current_agent_commands(&self, _ctx: &Context) -> HashMap<String, Command> {
        HashMap::new()
    }
    fn current_agent_skills(&self, _ctx: &Context) -> Vec<Skill> {
        Vec::new()
    }
    fn queue_steering_message_for_session(
        &self,
        _ctx: &Context,
        _sess: Option<&SharedSession>,
        _content: &str,
        _attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        Err("unused".to_string())
    }
    fn queue_follow_up_message_for_session(
        &self,
        _ctx: &Context,
        _sess: Option<&SharedSession>,
        _content: &str,
        _attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        Err("unused".to_string())
    }
    fn cancel_pending_message(
        &self,
        _ctx: &Context,
        _msg: &QueuedMessage,
        _follow_up: bool,
    ) -> bool {
        false
    }
    fn update_session_title(&self, _ctx: &Context, _title: &str) -> Result<(), TitleUpdateError> {
        Ok(())
    }
}

impl ToolsetStatusSource for MockTuiApp {
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        Vec::new()
    }
}
impl EffortLevelsSource for MockTuiApp {
    fn current_agent_thinking_levels(&self, _ctx: &Context) -> Vec<Level> {
        Vec::new()
    }
}
impl AttachedFilesSource for MockTuiApp {
    fn attached_files(&self) -> Vec<String> {
        Vec::new()
    }
}
impl AgentCommandsSource for MockTuiApp {
    fn current_agent_commands(&self, _ctx: &Context) -> Commands {
        Commands::default()
    }
}
impl McpPromptsSource for MockTuiApp {
    fn current_mcp_prompts(&self, _ctx: &Context) -> HashMap<String, PromptInfo> {
        HashMap::new()
    }
}
impl AgentSkillsSource for MockTuiApp {
    fn current_agent_skills(&self, _ctx: &Context) -> Vec<Skill> {
        Vec::new()
    }
}
impl SnapshotsSource for MockTuiApp {
    fn snapshots_enabled(&self) -> bool {
        false
    }
}
impl ElicitationResponder for MockTuiApp {
    fn resume_elicitation(
        &self,
        _ctx: &Context,
        _action: ElicitationAction,
        _content: Option<serde_json::Map<String, serde_json::Value>>,
        _elicitation_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
}
impl AppHandle for MockTuiApp {
    fn start(&self, _cancel: CancellationToken) {}
    fn subscribe_reliable(
        &self,
        _cancel: CancellationToken,
        _send: Arc<dyn Fn(Msg) + Send + Sync>,
        _map: Arc<dyn Fn(Msg, u64) -> Option<Msg> + Send + Sync>,
        on_ready: Box<dyn FnOnce() + Send>,
    ) {
        on_ready();
    }
    fn is_event_generation(&self, _generation: u64) -> bool {
        true
    }
    fn retire_events(&self) {}
}

impl TuiApp for MockTuiApp {
    fn as_chat_app(self: Arc<Self>) -> Arc<dyn ChatApp> {
        self
    }
    fn as_command_source(self: Arc<Self>) -> Arc<dyn CommandCategoriesSource> {
        self
    }
    fn as_app_handle(self: Arc<Self>) -> Arc<dyn AppHandle> {
        self
    }
}

#[test]
fn app_model_init_resize_view_and_exit() {
    let app: Arc<dyn TuiApp> = Arc::new(MockTuiApp::default());
    let mut m = new(
        &Context::background(),
        None,
        app,
        "/work/app",
        None,
        vec![with_app_name("ruagent"), with_show_banner_opt(true)],
    );
    assert_eq!(m.app_name, "ruagent");
    let _ = m.init();
    let _ = m.update(tea::msg(WindowSizeMsg {
        width: 120,
        height: 40,
    }));
    let rendered = m.view();
    assert!(!rendered.content.is_empty());

    let _ = m.update(tea::msg(SendMsg {
        content: "hello".to_string(),
        ..Default::default()
    }));
    let exit_cmd = m.update(tea::msg(ExitSessionMsg));
    assert!(!exit_cmd.is_none());
    m.cleanup_on_exit();
}

#[test]
fn composer_dock_hit_testing_and_shrink_curve() {
    use std::sync::Arc;

    use super::composer::{delayed_editor_shrink, settle_height_cmd, ComposerDock, ComposerHeight};
    use crate::animation::Runtime as AnimationRuntime;

    let dock = ComposerDock {
        width: 50,
        ..Default::default()
    };
    assert!(dock.contains_x(0));
    assert!(dock.contains_x(49));
    assert!(!dock.contains_x(-1));
    assert!(!dock.contains_x(50));
    let tab_orig = dock.tab_origin() as i32;
    assert!(dock.contains_tab_x(tab_orig));
    assert!(!dock.contains_tab_x(tab_orig - 1));

    assert_eq!(delayed_editor_shrink(0.0), 0.0);
    assert_eq!(delayed_editor_shrink(0.1), 0.0);
    assert!((delayed_editor_shrink(1.0) - 1.0).abs() < 1e-6);

    let ar = Arc::new(AnimationRuntime::new());
    let mut ch = ComposerHeight::new(&ar);
    assert!(settle_height_cmd(&mut ch, 1, 10, false, "", false, false).is_none());
}

#[test]
fn routed_global_and_action_messages() {
    use crate::messages::{
        ClearSessionMsg, RouteScope, RoutedMsg, SwitchAgentMsg, SwitchTabMsg, ToggleYoloMsg,
    };
    use crate::page::chat::GlobalMsg;

    let app: Arc<dyn TuiApp> = Arc::new(MockTuiApp::default());
    let mut m = new(&Context::background(), None, app, "/work/app", None, vec![]);
    let _ = m.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    let active = m.active_tab_id.clone();

    // RoutedMsg targeted at the active tab.
    let _ = m.update(tea::msg(RoutedMsg {
        session_id: active.clone(),
        valid: Some(Arc::new(|| true)),
        scope: Some(Arc::new(RouteScope::default())),
        inner: tea::msg(SwitchAgentMsg {
            agent_name: "default".to_string(),
        }),
    }));

    // GlobalMsg broadcasts to all tabs.
    let _ = m.update(tea::msg(GlobalMsg {
        tab_id: active.clone(),
        origin: None,
        application: None,
        inner: tea::msg(ToggleYoloMsg),
    }));

    // Action messages: ClearSessionMsg, SwitchTabMsg, and dialog openers.
    let _ = m.update(tea::msg(ClearSessionMsg));
    let _ = m.update(tea::msg(SwitchTabMsg { session_id: active }));
    assert!(!m.open_command_palette().is_none());
    assert!(!m.open_help_dialog().is_none());
    assert!(!m.open_theme_picker().is_none());
}
