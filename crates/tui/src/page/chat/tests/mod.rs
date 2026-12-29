//! Port of `docker-agent/pkg/tui/page/chat/*_test.go`.

mod agent_click_test;
mod agent_switching_test;
mod assistant_content_test;
mod async_input_test;
mod attention_test;
mod background_agents_test;
mod banner_animation_test;
mod chat_test;
mod cleanup_test;
mod compact_work_status_test;
mod compaction_events_test;
mod effects_test;
mod generated_media_test;
mod handoff_test;
mod hittest_test;
mod image_generation_warning_test;
mod layout_position_test;
mod plans_test;
mod queue_test;
mod shell_command_test;
mod sidebar_grip_test;
mod sidebar_scroll_test;
mod skill_output_test;
mod spinner_context_test;
mod stream_depth_regression_test;
mod tool_registry_test;
mod warning_routing_test;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ruagent_config::types::Command;
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::context::Context;
use ruagent_runtime::runtime::QueuedMessage;
use ruagent_runtime::session::{Session, SharedSession};
use ruagent_tools::skills::Skill;

use crate::animation::Runtime as AnimationRuntime;
use crate::dialog::ElicitationResponder;
use crate::messages::{Attachment, LayoutSettings, SidebarPosition};
use crate::service::SessionState;

use super::app::{ChatApp, GeneratedFileRef, ResolvedGeneratedFile, TitleUpdateError};
use super::chat::{with_layout_settings, ChatPage};

pub(crate) type QueueHookFn = Box<dyn Fn(&Context, &str) -> Result<QueuedMessage, String> + Send + Sync>;
pub(crate) type ResolveHookFn =
    Box<dyn Fn(&Context, &GeneratedFileRef) -> Result<ResolvedGeneratedFile, String> + Send + Sync>;
pub(crate) type RunHookFn = Box<dyn Fn(&Context, &str) + Send + Sync>;
pub(crate) type RetryHookFn = Box<dyn Fn(&Context) + Send + Sync>;

/// Configurable mock implementation of [`ChatApp`] for `page::chat` unit tests.
pub(crate) struct MockChatApp {
    pub(crate) session: Option<SharedSession>,
    pub(crate) read_only: bool,
    pub(crate) exit_after_first_response: bool,
    pub(crate) can_resolve_generated_files: bool,
    pub(crate) agent_commands: Mutex<HashMap<String, Command>>,
    pub(crate) agent_skills: Mutex<Vec<Skill>>,
    pub(crate) fork_skills: Mutex<HashMap<String, (String, String)>>,
    pub(crate) runs: Mutex<Vec<(Context, String, Vec<Attachment>)>>,
    pub(crate) fork_runs: Mutex<Vec<(String, String)>>,
    pub(crate) retries: Mutex<Vec<Context>>,
    pub(crate) compactions: Mutex<Vec<(Context, String)>>,
    pub(crate) bang_commands: Mutex<Vec<String>>,
    pub(crate) bang_id: String,
    pub(crate) steered: Mutex<Vec<QueuedMessage>>,
    pub(crate) followed_up: Mutex<Vec<QueuedMessage>>,
    pub(crate) cancelled_pending: Mutex<Vec<(String, bool)>>,
    pub(crate) steer_fn: Option<QueueHookFn>,
    pub(crate) follow_up_fn: Option<QueueHookFn>,
    pub(crate) cancel_pending_result: bool,
    pub(crate) title_updates: Mutex<Vec<String>>,
    pub(crate) title_error: Option<TitleUpdateError>,
    pub(crate) resolved_files: Mutex<HashMap<String, Result<ResolvedGeneratedFile, String>>>,
    pub(crate) resolve_fn: Option<ResolveHookFn>,
    pub(crate) elicitation_responder: Option<Arc<dyn ElicitationResponder>>,
    pub(crate) on_run: Option<RunHookFn>,
    pub(crate) on_retry: Option<RetryHookFn>,
    pub(crate) on_compact: Option<RunHookFn>,
}

impl Default for MockChatApp {
    fn default() -> Self {
        Self {
            session: Some(Arc::new(std::sync::RwLock::new(Session::default()))),
            read_only: false,
            exit_after_first_response: false,
            can_resolve_generated_files: false,
            agent_commands: Mutex::new(HashMap::new()),
            agent_skills: Mutex::new(Vec::new()),
            fork_skills: Mutex::new(HashMap::new()),
            runs: Mutex::new(Vec::new()),
            fork_runs: Mutex::new(Vec::new()),
            retries: Mutex::new(Vec::new()),
            compactions: Mutex::new(Vec::new()),
            bang_commands: Mutex::new(Vec::new()),
            bang_id: String::new(),
            steered: Mutex::new(Vec::new()),
            followed_up: Mutex::new(Vec::new()),
            cancelled_pending: Mutex::new(Vec::new()),
            steer_fn: None,
            follow_up_fn: None,
            cancel_pending_result: true,
            title_updates: Mutex::new(Vec::new()),
            title_error: None,
            resolved_files: Mutex::new(HashMap::new()),
            resolve_fn: None,
            elicitation_responder: None,
            on_run: None,
            on_retry: None,
            on_compact: None,
        }
    }
}

impl ChatApp for MockChatApp {
    fn session(&self) -> Option<SharedSession> {
        self.session.clone()
    }

    fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn should_exit_after_first_response(&self) -> bool {
        self.exit_after_first_response
    }

    fn begin_operation(&self, ctx: &Context) -> Context {
        ctx.clone()
    }

    fn run(&self, ctx: &Context, message: &str, attachments: &[Attachment]) {
        self.runs
            .lock()
            .unwrap()
            .push((ctx.clone(), message.to_string(), attachments.to_vec()));
        if let Some(cb) = &self.on_run {
            cb(ctx, message);
        }
    }

    fn run_with_message(&self, _ctx: &Context, _msg: ChatMessage) {}

    fn retry(&self, ctx: &Context) {
        self.retries.lock().unwrap().push(ctx.clone());
        if let Some(cb) = &self.on_retry {
            cb(ctx);
        }
    }

    fn compact_session(&self, ctx: &Context, additional_prompt: &str) {
        self.compactions
            .lock()
            .unwrap()
            .push((ctx.clone(), additional_prompt.to_string()));
        if let Some(cb) = &self.on_compact {
            cb(ctx, additional_prompt);
        }
    }

    fn run_bang_command(&self, _ctx: &Context, command: &str) -> String {
        self.bang_commands.lock().unwrap().push(command.to_string());
        self.bang_id.clone()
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

    fn skill_command_fork(&self, _ctx: &Context, content: &str) -> Option<(String, String)> {
        self.fork_skills.lock().unwrap().get(content).cloned()
    }

    fn run_skill_fork(
        &self,
        _ctx: &Context,
        skill_name: &str,
        task: &str,
        _attachments: &[Attachment],
    ) {
        self.fork_runs
            .lock()
            .unwrap()
            .push((skill_name.to_string(), task.to_string()));
    }

    fn current_agent_commands(&self, _ctx: &Context) -> HashMap<String, Command> {
        self.agent_commands.lock().unwrap().clone()
    }

    fn current_agent_skills(&self, _ctx: &Context) -> Vec<Skill> {
        self.agent_skills.lock().unwrap().clone()
    }

    fn queue_steering_message_for_session(
        &self,
        ctx: &Context,
        _sess: Option<&SharedSession>,
        content: &str,
        _attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        if let Some(f) = &self.steer_fn {
            return f(ctx, content);
        }
        let q = QueuedMessage {
            id: format!("steer-{}", self.steered.lock().unwrap().len() + 1),
            content: content.to_string(),
            ..Default::default()
        };
        self.steered.lock().unwrap().push(q.clone());
        Ok(q)
    }

    fn queue_follow_up_message_for_session(
        &self,
        ctx: &Context,
        _sess: Option<&SharedSession>,
        content: &str,
        _attachments: &[Attachment],
    ) -> Result<QueuedMessage, String> {
        if let Some(f) = &self.follow_up_fn {
            return f(ctx, content);
        }
        let q = QueuedMessage {
            id: format!("followup-{}", self.followed_up.lock().unwrap().len() + 1),
            content: content.to_string(),
            ..Default::default()
        };
        self.followed_up.lock().unwrap().push(q.clone());
        Ok(q)
    }

    fn cancel_pending_message(&self, _ctx: &Context, msg: &QueuedMessage, follow_up: bool) -> bool {
        self.cancelled_pending
            .lock()
            .unwrap()
            .push((msg.id.clone(), follow_up));
        self.cancel_pending_result
    }

    fn update_session_title(&self, _ctx: &Context, title: &str) -> Result<(), TitleUpdateError> {
        self.title_updates.lock().unwrap().push(title.to_string());
        if let Some(err) = &self.title_error {
            return Err(err.clone());
        }
        Ok(())
    }

    fn can_resolve_generated_files(&self) -> bool {
        self.can_resolve_generated_files
    }

    fn resolve_generated_file(
        &self,
        ctx: &Context,
        req: &GeneratedFileRef,
    ) -> Result<ResolvedGeneratedFile, String> {
        if let Some(f) = &self.resolve_fn {
            return f(ctx, req);
        }
        self.resolved_files
            .lock()
            .unwrap()
            .get(&req.path)
            .cloned()
            .unwrap_or_else(|| Err("not found".to_string()))
    }

    fn elicitation_responder(&self) -> Option<Arc<dyn ElicitationResponder>> {
        self.elicitation_responder.clone()
    }
}

pub(crate) fn new_session_state(sess: &SharedSession) -> Arc<SessionState> {
    let guard = sess.read().unwrap();
    Arc::new(SessionState::new(Some(&guard)))
}

pub(crate) fn new_test_chat_page() -> ChatPage {
    let ar = AnimationRuntime::new();
    let sess = Arc::new(std::sync::RwLock::new(Session::default()));
    let ss = new_session_state(&sess);
    let mut p = ChatPage::new(ar, &Context::background(), None, ss, vec![]);
    p.working = true;
    p
}

pub(crate) fn new_layout_test_page(position: SidebarPosition) -> ChatPage {
    let ar = AnimationRuntime::new();
    let sess = Arc::new(std::sync::RwLock::new(Session::default()));
    let ss = new_session_state(&sess);
    let mut p = ChatPage::new(
        ar,
        &Context::background(),
        None,
        ss,
        vec![with_layout_settings(LayoutSettings {
            sidebar_position: position,
            ..Default::default()
        })],
    );
    p.width = 160;
    p.height = 40;
    p.show_startup_banner = true;
    p.sidebar_grip = crate::internal::resizegrip::Reveal::default();
    p
}
