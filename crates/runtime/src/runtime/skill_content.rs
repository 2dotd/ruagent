//! Port of docker-agent `pkg/runtime/skill_content.go`: the tool runtime
//! of standalone tools (slash commands) that keeps embedded skill commands
//! disabled while enforcing the caller's skill-content policy.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::{SkillContent, Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime};
use ruagent_core::{Context, Result};

use super::hooks::HookDispatcher;
use super::toolexec::dispatcher::check_skill_content;
use crate::agent::Agent;

/// Go `skillRuntime`: a no-op runtime except for skill-content checks.
#[derive(Clone)]
pub(crate) struct SkillRuntime {
    pub(crate) hooks: Option<Arc<dyn HookDispatcher>>,
    pub(crate) agent: Arc<Agent>,
    pub(crate) session_id: String,
}

#[async_trait]
impl ToolRuntime for SkillRuntime {
    async fn check_skill_content(&self, ctx: &Context, content: SkillContent) -> Result<()> {
        check_skill_content(
            ctx,
            self.hooks.as_ref(),
            &self.agent,
            &self.session_id,
            content,
        )
        .await
    }
}

/// A handler bound to one runtime, whatever runtime it is later called with.
struct BoundHandler {
    inner: Arc<dyn ToolHandler>,
    rt: SkillRuntime,
}

#[async_trait]
impl ToolHandler for BoundHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        self.inner.call(ctx, call, &self.rt).await
    }
}

/// Go `bindSkillRuntime`: binds the policy to the same agent snapshot that
/// supplied these standalone tools.
pub(crate) fn bind_skill_runtime(tools: Vec<Tool>, rt: SkillRuntime) -> Vec<Tool> {
    tools
        .into_iter()
        .map(|mut t| {
            if let Some(inner) = t.handler.take() {
                t.handler = Some(Arc::new(BoundHandler {
                    inner,
                    rt: rt.clone(),
                }));
            }
            t
        })
        .collect()
}
