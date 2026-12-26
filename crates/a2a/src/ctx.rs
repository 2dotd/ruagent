//! Request-scoped context: the typed subset of Go `context.Context` values
//! used across `pkg/a2a` and the a2asrv SDK. Rust has no ctx value chain, so
//! the values the port actually reads become plain fields (all Clone so the
//! context can be carried across tasks like Go's immutable ctx).
//!
//! Go keys and their Rust homes:
//! - `taskstore` user (`userKey{}`, a2astore/tasks.go via SDK Authenticator)
//!   → [`Ctxt::user`]
//! - `withTaskInfo` / `taskInfoFrom` (adapter.go) → [`Ctxt::task_info`]
//! - `a2asrv.CallContextFrom(ctx).User` (adapter.go:162) → [`Ctxt::call_user`]
//! - `withResume` / `resumeFrom` (executor_wrapper.go, approval.go) — the
//!   resume ticket owns runtime state, so it travels out-of-band through the
//!   approval registry, not here.

use crate::types::{Message, TaskInfo};

/// Go `context.Context` (typed-value subset).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ctxt {
    /// Identity recorded as task owner (Go `userKey{}` ctx value).
    pub user: Option<String>,
    /// Task identity attached by the SDK executor (Go `withTaskInfo`).
    pub task_info: Option<TaskInfo>,
    /// Authenticated end-user name from `a2asrv.CallContext.User`.
    pub call_user: Option<String>,
    /// Inbound user message text (Go `ctx.UserContent()` flattened to the
    /// string the adapter feeds the session; ADK content → `contentToMessage`
    /// joins text parts with "\n").
    pub user_message: Option<String>,
}

impl Ctxt {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `context.WithValue(userKey{}, user)`.
    pub fn with_user(mut self, user: impl Into<String>) -> Self {
        self.user = Some(user.into());
        self
    }

    /// Go `withTaskInfo(ctx, info)`.
    pub fn with_task_info(mut self, info: TaskInfo) -> Self {
        self.task_info = Some(info);
        self
    }

    /// Go `a2a.MessageRoleUser` text content (adapter `contentToMessage`).
    pub fn with_user_message(mut self, msg: Message) -> Self {
        self.user_message = Some(join_text_parts(&msg));
        self
    }

    /// Go `user()` from the taskstore authenticator context.
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }
}

/// Go `contentToMessage`: join non-empty text parts with "\n".
pub(crate) fn join_text_parts(msg: &Message) -> String {
    let mut out = String::new();
    for part in &msg.parts {
        if let crate::types::PartContent::Text(t) = &part.content {
            if !t.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(t);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Message, MessageRole, Part, PartContent};
    use pretty_assertions::assert_eq;

    #[test]
    fn ctxt_builders() {
        let ctx = Ctxt::new().with_user("alice").with_task_info(TaskInfo {
            task_id: "t".into(),
            context_id: "c".into(),
        });
        assert_eq!(ctx.user(), Some("alice"));
        assert_eq!(ctx.task_info.as_ref().unwrap().task_id, "t");
        assert_eq!(Ctxt::default(), Ctxt::new());
    }

    #[test]
    fn user_message_joins_text_parts() {
        let msg = Message::new(
            MessageRole::User,
            vec![
                Part::text("first"),
                Part {
                    content: PartContent::Data(serde_json::json!({})),
                    ..Default::default()
                },
                Part::text("second"),
                Part::text(""),
            ],
        );
        let ctx = Ctxt::new().with_user_message(msg);
        assert_eq!(ctx.user_message.as_deref(), Some("first\nsecond"));
    }
}
