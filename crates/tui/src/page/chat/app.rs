//! Seam between `page::chat` and `ruagent-app::App` (which depends on
//! `ruagent-tui`, so `ruagent-tui` cannot depend on `ruagent-app` directly).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use ruagent_config::types::Command;
use ruagent_core::chat::{ArtifactRootKind, Message as ChatMessage};
use ruagent_core::context::Context;
use ruagent_runtime::runtime::QueuedMessage;
use ruagent_runtime::session::SharedSession;
use ruagent_tools::skills::Skill;

use crate::dialog::ElicitationResponder;
use crate::messages::Attachment;

/// Error returned by [`ChatApp::update_session_title`].
#[derive(Debug, Clone)]
pub struct TitleUpdateError {
    pub is_title_generating: bool,
    pub message: String,
}

impl fmt::Display for TitleUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TitleUpdateError {}

/// Reference to a model-generated artifact file (`artifacts.GeneratedFileRef`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GeneratedFileRef {
    pub owner_session_id: String,
    pub root: Option<ArtifactRootKind>,
    pub path: String,
}

/// Resolved artifact bytes and canonical workspace path (`artifacts.ResolvedGeneratedFile`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedGeneratedFile {
    pub path: String,
    pub data: Vec<u8>,
}

/// Minimal application surface consumed by `page::chat` (`*app.App` in Go).
pub trait ChatApp: Send + Sync {
    fn session(&self) -> Option<SharedSession>;
    fn is_read_only(&self) -> bool;
    fn should_exit_after_first_response(&self) -> bool;
    fn begin_operation(&self, ctx: &Context) -> Context;

    fn run(&self, ctx: &Context, message: &str, attachments: &[Attachment]);
    fn run_with_message(&self, ctx: &Context, msg: ChatMessage);
    fn retry(&self, ctx: &Context);
    fn compact_session(&self, ctx: &Context, additional_prompt: &str);
    fn run_bang_command(&self, ctx: &Context, command: &str) -> String;

    fn resolve_input(&self, ctx: &Context, content: &str) -> String;
    fn resolve_input_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
    ) -> String;
    fn skill_command_fork(&self, ctx: &Context, content: &str) -> Option<(String, String)>;
    fn run_skill_fork(
        &self,
        ctx: &Context,
        skill_name: &str,
        task: &str,
        attachments: &[Attachment],
    );
    fn current_agent_commands(&self, ctx: &Context) -> HashMap<String, Command>;
    fn current_agent_skills(&self, ctx: &Context) -> Vec<Skill>;

    fn queue_steering_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage, String>;

    fn queue_follow_up_message_for_session(
        &self,
        ctx: &Context,
        sess: Option<&SharedSession>,
        content: &str,
        attachments: &[Attachment],
    ) -> Result<QueuedMessage, String>;

    fn cancel_pending_message(&self, ctx: &Context, msg: &QueuedMessage, follow_up: bool) -> bool;

    fn update_session_title(&self, ctx: &Context, title: &str) -> Result<(), TitleUpdateError>;

    fn can_resolve_generated_files(&self) -> bool {
        false
    }

    fn resolve_generated_file(
        &self,
        _ctx: &Context,
        _req: &GeneratedFileRef,
    ) -> Result<ResolvedGeneratedFile, String> {
        Err("generated file resolution unsupported".to_string())
    }

    fn elicitation_responder(&self) -> Option<Arc<dyn ElicitationResponder>> {
        None
    }
}
