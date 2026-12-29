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
    elicitations: std::sync::Mutex<Vec<(ElicitationAction, String)>>,
    commands: HashMap<String, Command>,
    switch_err: Option<String>,
}

impl Default for MockTuiApp {
    fn default() -> Self {
        Self {
            sess: Arc::new(std::sync::RwLock::new(Session::default())),
            read_only: false,
            elicitations: std::sync::Mutex::new(Vec::new()),
            commands: HashMap::new(),
            switch_err: None,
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
        self.commands.clone()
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
        action: ElicitationAction,
        _content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: &str,
    ) -> Result<(), String> {
        self.elicitations
            .lock()
            .unwrap()
            .push((action, elicitation_id.to_string()));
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
    fn switch_agent(&self, _agent_name: &str) -> Result<(), String> {
        self.switch_err.clone().map_or(Ok(()), Err)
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

pub(super) fn routing_model() -> super::AppModel {
    let app: Arc<dyn TuiApp> = Arc::new(MockTuiApp::default());
    let mut m = new(&Context::background(), None, app, "/work/app", None, vec![]);
    let _ = m.update(tea::msg(WindowSizeMsg {
        width: 100,
        height: 30,
    }));
    m
}

async fn run_msgs(cmd: tea::Cmd) -> Vec<Msg> {
    let Some(msg) = cmd.run().await else {
        return Vec::new();
    };
    match msg.downcast::<tea::BatchMsg>() {
        Ok(batch) => {
            let mut out = Vec::new();
            for inner in batch.0 {
                out.extend(Box::pin(run_msgs(inner)).await);
            }
            out
        }
        Err(msg) => vec![msg],
    }
}

/// Go `case tea.PasteMsg`: a bracketed paste lands in the active editor.
#[test]
fn paste_routes_to_active_editor() {
    let mut m = routing_model();
    let _ = m.update(tea::msg(tea::PasteMsg {
        content: "pasted text".to_string(),
    }));
    let tab = m.tabs.get(&m.active_tab_id).unwrap();
    assert_eq!("pasted text", tab.editor.value());
}

/// Go `routeClipboard`: results only reach the editor that started them.
#[test]
fn clipboard_result_routes_by_target_editor() {
    use crate::components::editor::clipboard_image::ClipboardMsg;
    let mut m = routing_model();
    let target = m.tabs.get(&m.active_tab_id).unwrap().editor.instance_id;
    // Unknown target: dropped without touching the active editor.
    let _ = m.update(tea::msg(ClipboardMsg {
        target: target + 1000,
        id: 1,
        text: "stray".to_string(),
        ..Default::default()
    }));
    assert_eq!("", m.tabs.get(&m.active_tab_id).unwrap().editor.value());
}

/// Go `handleAttachFile`: no path opens the file picker; a valid path is
/// attached and inserted into the draft.
#[tokio::test]
async fn attach_file_opens_picker_or_attaches() {
    use crate::dialog::common::dialog::OpenDialogMsg;
    use crate::messages::{AttachFileMsg, InsertFileRefMsg};

    let mut m = routing_model();
    let msgs = run_msgs(m.update(tea::msg(AttachFileMsg {
        file_path: String::new(),
    })))
    .await;
    assert!(msgs.iter().any(|m| m.is::<OpenDialogMsg>()), "picker opens");

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("photo.png");
    std::fs::write(&file, "PNG").unwrap();
    let path = file.to_string_lossy().to_string();
    let _ = m.update(tea::msg(InsertFileRefMsg {
        file_path: path.clone(),
    }));
    let tab = m.tabs.get(&m.active_tab_id).unwrap();
    assert!(tab.editor.value().contains(&format!("@{path}")));
    assert_eq!(tab.editor.attachments.len(), 1);

    // A failing attach reports the error and falls back to the picker.
    let msgs = run_msgs(m.update(tea::msg(AttachFileMsg {
        file_path: "/nonexistent/x.png".to_string(),
    })))
    .await;
    assert!(msgs.iter().any(|m| m.is::<OpenDialogMsg>()));
    assert!(msgs.iter().any(|m| m
        .downcast_ref::<crate::components::notification::ShowMsg>()
        .is_some_and(|n| n.text.starts_with("Failed to attach"))));
}

/// Go `handleCloseTab`: without a spawner the last tab is kept.
#[test]
fn closing_last_tab_without_spawner_keeps_it() {
    use crate::messages::CloseTabMsg;
    let mut m = routing_model();
    let active = m.active_tab_id.clone();
    let _ = m.update(tea::msg(CloseTabMsg {
        session_id: active.clone(),
    }));
    assert!(m.tabs.contains_key(&active));
}

/// Go `restorePendingDraft`: restored pending messages refill the editor.
#[test]
fn restore_pending_refills_editor() {
    use crate::messages::RestorePendingMessagesMsg;
    let mut m = routing_model();
    let _ = m.update(tea::msg(RestorePendingMessagesMsg {
        content: "first\nsecond".to_string(),
        attachments: Vec::new(),
    }));
    assert_eq!(
        "first\nsecond",
        m.tabs.get(&m.active_tab_id).unwrap().editor.value()
    );
}

/// Go `handleOpenModelPicker` / `handleOpenSessionBrowser` with a runtime
/// that supports neither.
#[tokio::test]
async fn unsupported_dialogs_explain_why() {
    use crate::messages::{OpenModelPickerMsg, OpenSessionBrowserMsg};
    let mut m = routing_model();
    let texts = |msgs: Vec<Msg>| -> Vec<String> {
        msgs.iter()
            .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
            .map(|n| n.text.clone())
            .collect()
    };
    let t = texts(run_msgs(m.update(tea::msg(OpenModelPickerMsg))).await);
    assert_eq!(
        t,
        vec!["Model switching is not supported with remote runtimes"]
    );
    let t = texts(run_msgs(m.update(tea::msg(OpenSessionBrowserMsg))).await);
    assert_eq!(t, vec!["No session store configured"]);
}

/// Go `handleElicitationResponse`: the dialog's answer resumes the runtime.
#[test]
fn elicitation_response_resumes_runtime() {
    use crate::messages::ElicitationResponseMsg;
    let mock = Arc::new(MockTuiApp::default());
    let app: Arc<dyn TuiApp> = Arc::clone(&mock) as Arc<dyn TuiApp>;
    let mut m = new(&Context::background(), None, app, "/work/app", None, vec![]);
    let cmd = m.update(tea::msg(ElicitationResponseMsg {
        action: ElicitationAction::Accept,
        content: serde_json::Map::new(),
        elicitation_id: "el-1".to_string(),
    }));
    assert!(cmd.is_none());
    assert_eq!(
        *mock.elicitations.lock().unwrap(),
        vec![(ElicitationAction::Accept, "el-1".to_string())]
    );
}

/// Go `handleApplySettings`: applies to every tab, then reports the save.
#[tokio::test]
async fn apply_settings_updates_tabs_and_reports_save() {
    let mut m = routing_model();
    let mut p = m.current_preferences(&Default::default());
    p.send_mode = crate::messages::SendMode::Queue;
    p.show_banner = false;
    p.split_diff_view = !p.split_diff_view;

    let saved = std::sync::Mutex::new(None);
    let cmd = m.apply_settings(p.clone(), |p| {
        *saved.lock().unwrap() = Some(p.clone());
        Ok(())
    });
    assert_eq!(crate::messages::SendMode::Queue, m.send_mode);
    assert!(!m.show_banner);
    let tab = m.tabs.get(&m.active_tab_id).unwrap();
    assert_eq!(p.split_diff_view, tab.session_state.split_diff_view());
    assert_eq!(Some(p), saved.into_inner().unwrap());
    let texts: Vec<String> = run_msgs(cmd)
        .await
        .iter()
        .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
        .map(|n| n.text.clone())
        .collect();
    assert!(texts.contains(&"Settings updated".to_string()), "{texts:?}");

    let p = m.current_preferences(&Default::default());
    let texts: Vec<String> = run_msgs(m.apply_settings(p, |_| Err("disk full".into())))
        .await
        .iter()
        .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
        .map(|n| n.text.clone())
        .collect();
    assert!(texts.contains(&"Settings applied but could not be saved".to_string()));
}

/// Go `expandSessionPlaceholder`: the ID is query-escaped so it cannot
/// inject parameters.
#[test]
fn url_command_placeholder_is_query_escaped() {
    use super::commands::expand_session_placeholder;
    assert_eq!(
        "https://x/s?id=a%26b%3Dc+d",
        expand_session_placeholder("https://x/s?id={{session_id}}", "a&b=c d")
    );
    assert_eq!("https://x/", expand_session_placeholder("https://x/", "id"));
}

/// Go `handleAgentCommand`: a URL command opens the browser instead of
/// prompting; a failed agent switch never sends to the wrong agent.
#[tokio::test]
async fn agent_commands_open_urls_and_guard_agent_switch() {
    use crate::messages::{AgentCommandMsg, OpenURLMsg};
    let mut mock = MockTuiApp::default();
    mock.commands.insert(
        "docs".into(),
        Command {
            url: "https://example.com/{{session_id}}".into(),
            ..Default::default()
        },
    );
    mock.commands.insert(
        "review".into(),
        Command {
            instruction: "review it".into(),
            agent: "reviewer".into(),
            ..Default::default()
        },
    );
    mock.switch_err = Some("no such agent".into());
    let session_id = mock.sess.read().unwrap().id.clone();
    let app: Arc<dyn TuiApp> = Arc::new(mock);
    let mut m = new(&Context::background(), None, app, "/work/app", None, vec![]);

    let msgs = run_msgs(m.update(tea::msg(AgentCommandMsg {
        command: "/docs".into(),
    })))
    .await;
    let open = msgs
        .iter()
        .find_map(|m| m.downcast_ref::<OpenURLMsg>())
        .expect("URL command opens the browser");
    assert_eq!(format!("https://example.com/{session_id}"), open.url);

    // The switch fails: the prompt must not be sent.
    let msgs = run_msgs(m.update(tea::msg(AgentCommandMsg {
        command: "/review".into(),
    })))
    .await;
    let texts: Vec<String> = msgs
        .iter()
        .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
        .map(|n| n.text.clone())
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("Failed to switch agent")),
        "{texts:?}"
    );
    assert!(!m.tabs.get(&m.active_tab_id).unwrap().chat_page.is_working());
}

#[tokio::test]
async fn unsupported_command_paths_notify() {
    use crate::messages::{MCPPromptMsg, RestartToolsetMsg, TogglePauseMsg};
    let mut m = routing_model();
    let texts = |msgs: Vec<Msg>| -> Vec<String> {
        msgs.iter()
            .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
            .map(|n| n.text.clone())
            .collect()
    };
    let t = texts(run_msgs(m.update(tea::msg(TogglePauseMsg))).await);
    assert_eq!(t, vec!["Pause is not supported with remote runtimes"]);
    let t = texts(
        run_msgs(m.update(tea::msg(RestartToolsetMsg {
            name: String::new(),
        })))
        .await,
    );
    assert_eq!(t, vec!["usage: /toolset-restart <name>"]);
    let t = texts(
        run_msgs(m.update(tea::msg(MCPPromptMsg {
            prompt_name: "greet".into(),
            arguments: HashMap::new(),
        })))
        .await,
    );
    assert_eq!(t.len(), 1);
    assert!(
        t[0].starts_with("Error executing MCP prompt 'greet'"),
        "{t:?}"
    );
}

/// Go `handleOpenLoginDialog` / `handleOpenLogoutDialog` guards.
#[tokio::test]
async fn login_logout_openers_guard_providers() {
    use crate::dialog::common::dialog::OpenDialogMsg;
    use crate::dialog::LoginProvider;
    use crate::messages::{OpenLoginDialogMsg, OpenLogoutDialogMsg};

    let texts = |msgs: &[Msg]| -> Vec<String> {
        msgs.iter()
            .filter_map(|m| m.downcast_ref::<crate::components::notification::ShowMsg>())
            .map(|n| n.text.clone())
            .collect()
    };
    let mut m = routing_model();
    m.login_providers_fn = Some(Arc::new(|| {
        vec![LoginProvider {
            id: "chatgpt".into(),
            name: "ChatGPT".into(),
            ..Default::default()
        }]
    }));

    let msgs = run_msgs(m.update(tea::msg(OpenLoginDialogMsg {
        provider: "github".into(),
    })))
    .await;
    assert_eq!(
        texts(&msgs),
        vec![r#"Unsupported login provider "github" (supported: chatgpt)"#]
    );
    let msgs = run_msgs(m.update(tea::msg(OpenLoginDialogMsg {
        provider: "ChatGPT".into(),
    })))
    .await;
    assert!(
        msgs.iter().any(|m| m.is::<OpenDialogMsg>()),
        "login dialog opens"
    );

    // The provider has no sign-out support.
    let msgs = run_msgs(m.update(tea::msg(OpenLogoutDialogMsg {
        provider: String::new(),
    })))
    .await;
    assert_eq!(texts(&msgs), vec!["No sign-out providers are available."]);
    let msgs = run_msgs(m.update(tea::msg(OpenLogoutDialogMsg {
        provider: "github".into(),
    })))
    .await;
    assert_eq!(
        texts(&msgs),
        vec![r#"Unsupported logout provider "github" (no sign-out providers available)"#]
    );
    let msgs = run_msgs(m.update(tea::msg(OpenLogoutDialogMsg {
        provider: "chatgpt".into(),
    })))
    .await;
    assert_eq!(
        texts(&msgs),
        vec![r#"Sign-out is not supported for provider "chatgpt""#]
    );

    m.cassette_mode = true;
    let msgs = run_msgs(m.update(tea::msg(OpenLoginDialogMsg {
        provider: String::new(),
    })))
    .await;
    assert_eq!(
        texts(&msgs),
        vec!["/login is disabled during session recording and cassette replay."]
    );
}
