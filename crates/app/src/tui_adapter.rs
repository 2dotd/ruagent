//! Bridges [`crate::app::App`] to `ruagent-tui`'s abstract traits
//! (`ChatApp`, `TuiApp`, `CommandCategoriesSource`, `ElicitationResponder`,
//! `supervisor::AppHandle`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_config::types::{Command, Commands};
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::context::Context;
use ruagent_core::tools::Tool;
use ruagent_runtime::runtime::mcp::PromptInfo;
use ruagent_runtime::runtime::modelcatalog::ModelChoice;
use ruagent_runtime::runtime::resume::ElicitationAction;
use ruagent_runtime::runtime::QueuedMessage;
use ruagent_runtime::session::store::Store as SessionStore;
use ruagent_runtime::session::SharedSession;
use ruagent_support::effort::Level;
use ruagent_tools::skills::Skill;
use ruagent_tools::status::ToolsetStatus;
use ruagent_tui::commands::defaults::{
    AgentCommandsSource, AgentSkillsSource, AttachedFilesSource, CommandCategoriesSource,
    EffortLevelsSource, McpPromptsSource, SnapshotsSource, ToolsetStatusSource,
};
use ruagent_tui::dialog::ElicitationResponder;
use ruagent_tui::messages::Attachment;
use ruagent_tui::page::chat::{ChatApp, TitleUpdateError};
use ruagent_tui::service::supervisor::AppHandle;
use ruagent_tui::tea::{self, Msg};
use ruagent_tui::tui::app::TuiApp;
use tokio_util::sync::CancellationToken;

use crate::app::App;
use crate::subscriber::SubscribeOptions;

/// Newtype wrapper around `Arc<App>` implementing `ruagent_tui` traits.
pub struct AppTuiAdapter(pub Arc<App>);

impl AppTuiAdapter {
    pub fn into_tui_app(app: Arc<App>) -> Arc<dyn TuiApp> {
        Arc::new(Self(app))
    }
}

impl AppHandle for AppTuiAdapter {
    fn start(&self, cancel: CancellationToken) {
        let mut ctx = Context::background();
        ctx.cancel = cancel;
        self.0.start(&ctx);
    }

    fn subscribe_reliable(
        &self,
        cancel: CancellationToken,
        send: Arc<dyn Fn(Msg) + Send + Sync>,
        map: Arc<dyn Fn(Msg, u64) -> Option<Msg> + Send + Sync>,
        on_ready: Box<dyn FnOnce() + Send>,
    ) {
        let app = Arc::clone(&self.0);
        let gen_cell = Arc::new(AtomicU64::new(0));
        let gen_for_prep = Arc::clone(&gen_cell);
        let gen_for_send = Arc::clone(&gen_cell);
        let ready_slot = Mutex::new(Some(on_ready));

        let opts = SubscribeOptions {
            prepare: None,
            prepare_generation: Some(Arc::new(move |ev, gen| {
                gen_for_prep.store(gen, Ordering::SeqCst);
                Some(ev)
            })),
            registered: Some(Arc::new(move || {
                if let Some(f) = ready_slot.lock().unwrap().take() {
                    f();
                }
            })),
        };

        // InjectUserMessage reaches the TUI through the same send path.
        let inject_send = Arc::clone(&send);
        self.0
            .set_user_message_sink(Some(Arc::new(move |m| inject_send(tea::msg(m)))));

        std::thread::Builder::new()
            .name("tui-app-subscribe".into())
            .spawn(move || {
                let mut ctx = Context::background();
                ctx.cancel = cancel;
                app.subscribe_reliable(
                    &ctx,
                    move |ev| {
                        let gen = gen_for_send.load(Ordering::SeqCst);
                        if let Some(routed) = map(tea::msg(ev), gen) {
                            send(routed);
                        }
                    },
                    opts,
                );
            })
            .expect("spawn tui-app-subscribe thread");
    }

    fn is_event_generation(&self, generation: u64) -> bool {
        self.0.is_event_generation(generation)
    }

    fn retire_events(&self) {
        self.0.retire_events();
    }
}

impl ElicitationResponder for AppTuiAdapter {
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Option<serde_json::Map<String, serde_json::Value>>,
        elicitation_id: &str,
    ) -> Result<(), String> {
        let id = (!elicitation_id.is_empty()).then_some(elicitation_id);
        self.0
            .resume_elicitation(ctx, action, content.unwrap_or_default(), id)
            .map_err(|e| e.to_string())
    }
}

impl ToolsetStatusSource for AppTuiAdapter {
    fn current_agent_toolset_statuses(&self) -> Vec<ToolsetStatus> {
        self.0.current_agent_toolset_statuses()
    }
}

impl EffortLevelsSource for AppTuiAdapter {
    fn current_agent_thinking_levels(&self, ctx: &Context) -> Vec<Level> {
        self.0.current_agent_thinking_levels(ctx)
    }
}

impl AttachedFilesSource for AppTuiAdapter {
    fn attached_files(&self) -> Vec<String> {
        self.0.attached_files()
    }
}

impl AgentCommandsSource for AppTuiAdapter {
    fn current_agent_commands(&self, ctx: &Context) -> Commands {
        self.0.current_agent_commands(ctx)
    }
}

impl McpPromptsSource for AppTuiAdapter {
    fn current_mcp_prompts(&self, ctx: &Context) -> HashMap<String, PromptInfo> {
        self.0.current_mcp_prompts(ctx)
    }
}

impl AgentSkillsSource for AppTuiAdapter {
    fn current_agent_skills(&self, _ctx: &Context) -> Vec<Skill> {
        self.0.current_agent_skills()
    }
}

impl SnapshotsSource for AppTuiAdapter {
    fn snapshots_enabled(&self) -> bool {
        self.0.snapshots_enabled()
    }
}

// `CommandCategoriesSource` has a blanket impl in `ruagent_tui`.

impl ChatApp for AppTuiAdapter {
    fn session(&self) -> Option<SharedSession> {
        Some(self.0.session())
    }

    fn is_read_only(&self) -> bool {
        self.0.read_only()
    }

    fn should_exit_after_first_response(&self) -> bool {
        self.0.exit_after_first_response()
    }

    fn begin_operation(&self, ctx: &Context) -> Context {
        self.0.begin_operation(ctx)
    }

    fn run(&self, ctx: &Context, message: &str, attachments: &[Attachment]) {
        self.0.run(ctx, message, attachments);
    }

    fn run_with_message(&self, ctx: &Context, msg: ChatMessage) {
        self.0.run_with_message(
            ctx,
            ruagent_runtime::session::Message {
                message: msg,
                ..Default::default()
            },
        );
    }

    fn retry(&self, ctx: &Context) {
        self.0.retry(ctx);
    }

    fn compact_session(&self, ctx: &Context, additional_prompt: &str) {
        self.0.compact_session(ctx, additional_prompt);
    }

    fn run_bang_command(&self, ctx: &Context, command: &str) -> String {
        Arc::clone(&self.0).run_bang_command(ctx, command)
    }

    fn resolve_input(&self, ctx: &Context, content: &str) -> String {
        self.0.resolve_input(ctx, content)
    }

    // Commands resolve against the current agent (session-scoped lookup is
    // not ported — ledger), so the session is not consulted.
    fn resolve_input_for_session(
        &self,
        ctx: &Context,
        _sess: Option<&SharedSession>,
        content: &str,
    ) -> String {
        self.0.resolve_input(ctx, content)
    }

    fn skill_command_fork(&self, _ctx: &Context, content: &str) -> Option<(String, String)> {
        self.0.skill_command_fork(content)
    }

    fn run_skill_fork(
        &self,
        ctx: &Context,
        skill_name: &str,
        task: &str,
        attachments: &[Attachment],
    ) {
        self.0.run_skill_fork(ctx, skill_name, task, attachments);
    }

    fn current_agent_commands(&self, ctx: &Context) -> HashMap<String, Command> {
        self.0.current_agent_commands(ctx).0.into_iter().collect()
    }

    fn current_agent_skills(&self, _ctx: &Context) -> Vec<Skill> {
        self.0.current_agent_skills()
    }

    fn queue_steering_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        let fallback;
        let s = match sess {
            Some(s) => s,
            None => {
                fallback = self.0.session();
                &fallback
            }
        };
        self.0
            .queue_steering_message_for_session(ctx, s, content, attachments)
            .map_err(|e| e.to_string())
    }

    fn queue_follow_up_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        let fallback;
        let s = match sess {
            Some(s) => s,
            None => {
                fallback = self.0.session();
                &fallback
            }
        };
        self.0
            .queue_follow_up_message_for_session(ctx, s, content, attachments)
            .map_err(|e| e.to_string())
    }

    fn cancel_pending_message(&self, _ctx: &Context, msg: &QueuedMessage, follow_up: bool) -> bool {
        self.0.cancel_pending_message(msg, follow_up)
    }

    fn update_session_title(&self, ctx: &Context, title: &str) -> Result<(), TitleUpdateError> {
        self.0
            .update_session_title(ctx, title)
            .map_err(|e| TitleUpdateError {
                is_title_generating: self.0.is_title_generating(),
                message: e.to_string(),
            })
    }

    fn elicitation_responder(&self) -> Option<Arc<dyn ElicitationResponder>> {
        Some(Arc::new(Self(Arc::clone(&self.0))))
    }
}

impl TuiApp for AppTuiAdapter {
    fn as_chat_app(self: Arc<Self>) -> Arc<dyn ChatApp> {
        self
    }

    fn as_command_source(self: Arc<Self>) -> Arc<dyn CommandCategoriesSource> {
        self
    }

    fn as_app_handle(self: Arc<Self>) -> Arc<dyn AppHandle> {
        self
    }

    fn session_store(&self) -> Option<Arc<dyn SessionStore>> {
        Some(self.0.session_store())
    }

    fn switch_agent(&self, agent_name: &str) -> Result<(), String> {
        self.0.switch_agent(agent_name).map_err(|e| e.to_string())
    }

    fn current_agent_model(&self, ctx: &Context) -> String {
        self.0.current_agent_model(ctx)
    }

    fn available_models(&self, ctx: &Context) -> Vec<ModelChoice> {
        self.0.available_models(ctx)
    }

    fn supports_model_switching(&self) -> bool {
        self.0.supports_model_switching()
    }

    fn set_current_agent_model(&self, ctx: &Context, model_ref: &str) -> Result<(), String> {
        self.0
            .set_current_agent_model(ctx, model_ref)
            .map_err(|e| e.to_string())
    }

    fn cycle_agent_thinking_level(&self, ctx: &Context) -> Result<Level, String> {
        self.0
            .cycle_agent_thinking_level(ctx)
            .map_err(|e| e.to_string())
    }

    fn set_agent_thinking_level(&self, ctx: &Context, level: Level) -> Result<Level, String> {
        self.0
            .set_agent_thinking_level(ctx, level)
            .map_err(|e| e.to_string())
    }

    fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>, String> {
        self.0.current_agent_tools(ctx).map_err(|e| e.to_string())
    }

    fn restart_toolset(&self, ctx: &Context, name: &str) -> Result<(), String> {
        self.0.restart_toolset(ctx, name).map_err(|e| e.to_string())
    }

    fn regenerate_session_title(&self, ctx: &Context) -> Result<(), String> {
        self.0
            .regenerate_session_title(ctx)
            .map_err(|e| e.to_string())
    }

    fn new_session(&self) {
        self.0.new_session();
    }

    fn replace_session(&self, ctx: &Context, session: SharedSession) {
        self.0.replace_session(ctx, session);
    }

    fn toggle_pause(&self) -> (bool, bool) {
        self.0.toggle_pause()
    }

    fn toggle_yolo(&self) -> bool {
        let sess = self.0.session();
        let mut guard = sess.write().unwrap();
        guard.toggle_yolo();
        guard.tools_approved
    }

    fn plain_text_transcript(&self) -> String {
        self.0.plain_text_transcript()
    }

    fn startup_input(&self) -> (Option<String>, String, Vec<String>) {
        self.0.startup_input()
    }

    fn send_first_message(&self) -> Option<tea::Cmd> {
        self.0.send_first_message()
    }

    fn resume(&self, req: ruagent_runtime::runtime::resume::ResumeRequest) {
        self.0.resume(req);
    }

    fn track_current_agent_model(&self, model: &str) {
        self.0.track_current_agent_model(model);
    }

    fn export_html(&self, ctx: &Context, filename: &str) -> Result<String, String> {
        self.0.export_html(ctx, filename).map_err(|e| e.to_string())
    }

    fn compact_live_session(
        &self,
        ctx: &Context,
        session_id: &str,
        additional_prompt: &str,
    ) -> Result<(), String> {
        self.0
            .compact_live_session(ctx, session_id, additional_prompt)
            .map_err(|e| e.to_string())
    }

    fn undo_last_snapshot(&self, ctx: &Context) -> Result<usize, ruagent_tui::tui::AppError> {
        self.0
            .undo_last_snapshot(ctx)
            .map(|r| r.restored_files)
            .map_err(snapshot_error)
    }

    fn list_snapshots(&self) -> Vec<i32> {
        self.0
            .list_snapshots()
            .into_iter()
            .map(|n| n as i32)
            .collect()
    }

    fn reset_snapshot(
        &self,
        ctx: &Context,
        keep: i32,
    ) -> Result<usize, ruagent_tui::tui::AppError> {
        self.0
            .reset_snapshot(ctx, keep.max(0) as usize)
            .map(|r| r.restored_files)
            .map_err(snapshot_error)
    }

    fn drop_attached_file(&self, ctx: &Context, path: &str) -> Result<String, String> {
        self.0
            .drop_attached_file(ctx, path)
            .map_err(|e| e.to_string())
    }

    fn permissions_info(&self) -> Option<ruagent_runtime::runtime::PermissionsInfo> {
        self.0.permissions_info()
    }

    fn refresh_models_catalog(&self, ctx: &Context) -> Result<(), ruagent_tui::tui::AppError> {
        self.0
            .refresh_models_catalog(ctx)
            .map_err(|e| ruagent_tui::tui::AppError::Other(e.to_string()))
    }
}

/// Maps the app's snapshot sentinel onto the TUI's typed error.
fn snapshot_error(err: anyhow::Error) -> ruagent_tui::tui::AppError {
    if err.to_string() == crate::undo::ERR_NOTHING_TO_UNDO {
        return ruagent_tui::tui::AppError::NothingToUndo;
    }
    ruagent_tui::tui::AppError::Other(err.to_string())
}
