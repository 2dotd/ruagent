//! The model-reference half of docker-agent `pkg/runtime/model_switcher.go`
//! (`resolveModelRef`, `WithAgentModel`).
//!
//! Deviation: Go builds providers itself from the team's model configs
//! (`modelSwitcherCfg` + `createProviderFromConfig`). The runtime crate does
//! not depend on the provider factory, so the embedder hands in a
//! [`ModelResolver`] (named config model or inline `provider/model`); without
//! one, references fail like Go's unconfigured switcher.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};

use super::local::LocalRuntime;

/// Resolves a model reference (a named model from the config or an inline
/// `provider/model`) to a single provider.
#[async_trait]
pub trait ModelResolver: Send + Sync {
    async fn resolve(&self, ctx: &Context, model_ref: &str) -> Result<Arc<dyn Provider>>;
}

impl LocalRuntime {
    /// Go `resolveModelRef`.
    pub(crate) async fn resolve_model_ref(
        &self,
        ctx: &Context,
        model_ref: &str,
    ) -> Result<Arc<dyn Provider>> {
        match &self.inner.model_resolver {
            Some(r) => r.resolve(ctx, model_ref).await,
            None => Err(Error::Other(anyhow::anyhow!(
                "model switching not configured for this runtime"
            ))),
        }
    }

    /// Go `WithAgentModel`: a scoped override of `agent_name`'s model; the
    /// returned guard restores the previous override unless something else
    /// changed it meanwhile.
    pub(crate) async fn with_agent_model(
        &self,
        ctx: &Context,
        agent_name: &str,
        model_ref: &str,
    ) -> Result<impl FnOnce()> {
        let a = self.inner.team.agent(agent_name)?;
        let provider = self.resolve_model_ref(ctx, model_ref).await?;
        let prev = a.snapshot_model_override();
        let ours = a.set_model_override(vec![provider]);
        Ok(move || a.restore_model_override(&prev, &ours))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use ruagent_core::provider::Provider;
    use ruagent_core::tools::{ToolCall, ToolCallResult};
    use ruagent_core::{Context, Error, Result};

    use super::ModelResolver;
    use crate::agent::Agent;
    use crate::runtime::{LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, FnHandler, Script, StreamBuilder, tool_with_handler};

    struct OneModel(Arc<FakeProvider>);

    #[async_trait]
    impl ModelResolver for OneModel {
        async fn resolve(&self, _: &Context, model_ref: &str) -> Result<Arc<dyn Provider>> {
            if model_ref == "cheap/m" {
                Ok(self.0.clone())
            } else {
                Err(Error::Other(anyhow::anyhow!("unknown model {model_ref}")))
            }
        }
    }

    fn text(c: &str) -> Script {
        Script::Stream(
            StreamBuilder::new()
                .add_content(c)
                .add_stop_with_usage(3, 2),
        )
    }

    /// A tool's `model_override` routes the next model call (and only that
    /// one) to the resolved model.
    #[tokio::test]
    async fn per_tool_model_override_applies_to_the_next_call_only() {
        let primary = FakeProvider::with_scripts(
            "p/primary",
            vec![Script::Stream(
                StreamBuilder::new()
                    .add_tool_call_name("c1", "lookup")
                    .add_tool_call_arguments("c1", "{}")
                    .add_tool_call_stop_with_usage(3, 2),
            )],
        );
        let cheap = FakeProvider::with_scripts("cheap/m", vec![text("cheap answer")]);
        let mut tool = tool_with_handler(
            "lookup",
            true,
            FnHandler::new(|_: &ToolCall| Ok(ToolCallResult::success("found"))),
        );
        tool.model_override = "cheap/m".into();
        let a = Agent::builder("root", "")
            .with_model(primary.clone())
            .with_tools([tool])
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .with_model_resolver(Arc::new(OneModel(cheap.clone())))
            .build()
            .unwrap();
        let sess = Session::new().with_user_message("go").shared();
        let mut rx = rt.run_stream(&Context::background(), sess.clone());
        while rx.recv().await.is_some() {}

        assert_eq!(primary.calls.lock().unwrap().len(), 1);
        assert_eq!(cheap.calls.lock().unwrap().len(), 1);
        assert_eq!(
            sess.read().unwrap().get_last_assistant_message_content(),
            "cheap answer"
        );
    }
}
