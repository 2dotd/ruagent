//! Port of docker-agent `pkg/teamloader/model_override.go`.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;
use ruagent_tools::capabilities::{get_instructions, Instructable};

/// Go `WithModelOverride`: wraps a toolset so that every tool it produces
/// carries the given model in its model-override field, enabling
/// per-toolset model routing. An empty model returns the inner toolset
/// unchanged.
pub fn with_model_override(inner: Arc<dyn ToolSet>, model: &str) -> Arc<dyn ToolSet> {
    if model.is_empty() {
        return inner;
    }
    Arc::new(ModelOverrideToolset {
        inner,
        model: model.to_string(),
    })
}

/// Go `modelOverrideToolset`.
struct ModelOverrideToolset {
    inner: Arc<dyn ToolSet>,
    model: String,
}

#[async_trait]
impl ToolSet for ModelOverrideToolset {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let inner_tools = self.inner.tools(ctx).await?;

        let mut result = Vec::with_capacity(inner_tools.len());
        for mut t in inner_tools {
            t.model_override = self.model.clone();
            result.push(t);
        }

        Ok(result)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `modelOverrideToolset.Instructions`: delegates to the inner toolset.
impl Instructable for ModelOverrideToolset {
    fn instructions(&self) -> String {
        get_instructions(&self.inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{tool, InstructableToolSet, MockToolSet};
    use ruagent_core::tools::as_cap;

    #[tokio::test]
    async fn with_model_override_empty() {
        let inner = Arc::new(MockToolSet::with_tools(vec![tool("read_file")])) as Arc<dyn ToolSet>;

        // Empty model string should return the inner toolset as-is.
        let wrapped = with_model_override(inner.clone(), "");
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn with_model_override_sets_model_on_tools() {
        let inner = MockToolSet::with_tools(vec![tool("read_file"), tool("write_file")]);
        let wrapped = with_model_override(Arc::new(inner), "openai/gpt-4o-mini");
        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].model_override, "openai/gpt-4o-mini");
        assert_eq!(result[1].model_override, "openai/gpt-4o-mini");
    }

    #[tokio::test]
    async fn with_model_override_does_not_mutate_original() {
        let inner = MockToolSet::with_tools(vec![tool("read_file")]);
        let wrapped = with_model_override(Arc::new(inner.clone()), "openai/gpt-4o-mini");
        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].model_override, "openai/gpt-4o-mini");

        // Original tools should be unaffected since we copy.
        let original_tools = inner.tools(&Context::background()).await.unwrap();
        assert!(original_tools[0].model_override.is_empty());
    }

    #[tokio::test]
    async fn with_model_override_unwrap() {
        let inner: Arc<dyn ToolSet> =
            Arc::new(MockToolSet::with_tools(vec![tool("read_file")]));
        let wrapped = with_model_override(inner.clone(), "openai/gpt-4o-mini");

        let unwrapped = wrapped.unwrap_toolset().expect("unwrapper");
        assert!(Arc::ptr_eq(&inner, &unwrapped));
    }

    #[tokio::test]
    async fn with_model_override_instructions() {
        let inner = Arc::new(InstructableToolSet {
            mock: MockToolSet::with_tools(vec![tool("read_file")]),
            instructions: "Use this for file operations".into(),
        });
        let wrapped: Arc<dyn ToolSet> = with_model_override(inner, "openai/gpt-4o-mini");

        let inst = as_cap::<dyn Instructable>(&wrapped).expect("Instructable");
        assert_eq!(inst.instructions(), "Use this for file operations");
    }
}
