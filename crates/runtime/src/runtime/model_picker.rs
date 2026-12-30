//! Port of docker-agent `pkg/runtime/model_picker.go`: the runtime side of
//! the `change_model` / `revert_model` tools.
//!
//! Deviation: `SetAgentModel` resolves references through the runtime's
//! [`ModelResolver`](super::model_resolver::ModelResolver) (alloys are not
//! supported there).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::tools::{ToolCall, ToolCallResult, ToolRuntime};
use ruagent_core::{Context, Error, Result};
use ruagent_tools::builtin::modelpicker::{ChangeModelArgs, ModelPickerToolSet};
use ruagent_tools::graph::as_;

use super::event::{Event, EventSink};
use super::local::LocalRuntime;
use super::toolexec::RuntimeToolHandler;
use crate::agent::Agent;
use crate::session::SharedSession;

/// Go `findModelPickerTool`.
pub(crate) fn find_model_picker_tool(a: &Agent) -> Option<Arc<ModelPickerToolSet>> {
    a.tool_sets().iter().find_map(as_::<ModelPickerToolSet>)
}

/// Go's `change_model` / `revert_model` handler binding.
pub(crate) struct ModelPickerHandler {
    pub rt: LocalRuntime,
    pub caller: Arc<Agent>,
    pub events: EventSink,
    pub revert: bool,
}

#[async_trait]
impl RuntimeToolHandler for ModelPickerHandler {
    async fn call(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        tc: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        if self.revert {
            return self
                .rt
                .handle_revert_model(ctx, sess, &self.caller, &self.events)
                .await;
        }
        self.rt
            .handle_change_model(ctx, sess, &self.caller, tc, &self.events)
            .await
    }
}

impl LocalRuntime {
    /// Go `handleChangeModel`: only models in the toolset's allow-list.
    pub(crate) async fn handle_change_model(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        tc: &ToolCall,
        events: &EventSink,
    ) -> Result<ToolCallResult> {
        let params: ChangeModelArgs = tc
            .parse_arguments()
            .map_err(|e| Error::Other(anyhow::anyhow!("invalid arguments: {e}")))?;
        if params.model.is_empty() {
            return Ok(ToolCallResult::error("model parameter is required"));
        }
        let Some(mpt) = find_model_picker_tool(a) else {
            return Ok(ToolCallResult::error(
                "model_picker is not configured for this agent",
            ));
        };
        let allowed = mpt.allowed_models();
        if !allowed.contains(&params.model) {
            return Ok(ToolCallResult::error(format!(
                "model {:?} is not in the allowed list. Available models: {}",
                params.model,
                allowed.join(", ")
            )));
        }
        self.set_model_and_emit_info(ctx, sess, a, &params.model, events)
            .await
    }

    /// Go `handleRevertModel`.
    pub(crate) async fn handle_revert_model(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> Result<ToolCallResult> {
        self.set_model_and_emit_info(ctx, sess, a, "", events).await
    }

    /// Go `setModelAndEmitInfo`.
    async fn set_model_and_emit_info(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        model_ref: &str,
        events: &EventSink,
    ) -> Result<ToolCallResult> {
        if let Err(e) = self.set_agent_model_ref(ctx, a.name(), model_ref).await {
            return Ok(ToolCallResult::error(format!("failed to set model: {e}")));
        }
        self.record_model_override(sess, a.name(), model_ref).await;
        let model = self
            .effective_model_id(a)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            a.name(),
            &model,
            a.description(),
            a.welcome_message(),
            0,
        ));
        if model_ref.is_empty() {
            tracing::info!(agent = a.name(), "Model reverted via model_picker tool");
            return Ok(ToolCallResult::success(
                "Model reverted to the agent's default model",
            ));
        }
        tracing::info!(
            agent = a.name(),
            model = model_ref,
            "Model changed via model_picker tool"
        );
        Ok(ToolCallResult::success(format!(
            "Model changed to {model_ref}"
        )))
    }

    /// Go `SetAgentModel`: "" clears the override; a reference resolves
    /// through the model resolver.
    pub(crate) async fn set_agent_model_ref(
        &self,
        ctx: &Context,
        agent_name: &str,
        model_ref: &str,
    ) -> Result<()> {
        let a = self.team().agent(agent_name)?;
        if model_ref.is_empty() {
            a.set_model_override(Vec::new());
            return Ok(());
        }
        let Some(resolver) = &self.inner.model_resolver else {
            return Err(Error::Other(anyhow::anyhow!(
                "model switching not configured for this runtime"
            )));
        };
        let p = resolver.resolve(ctx, model_ref).await?;
        a.set_model_override(vec![p]);
        Ok(())
    }

    /// Go `recordModelOverride`: persisted on root sessions only.
    async fn record_model_override(&self, sess: &SharedSession, agent_name: &str, model_ref: &str) {
        if !Self::is_persisted(sess) {
            return;
        }
        sess.write()
            .unwrap()
            .set_agent_model_override(agent_name, model_ref);
        self.store_session_metadata(sess).await;
    }
}
