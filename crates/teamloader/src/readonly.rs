//! Port of docker-agent `pkg/teamloader/readonly.go`.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;
use ruagent_tools::capabilities::{get_instructions, Instructable};
use ruagent_tools::description::filter_read_only;

/// Go `WithReadOnlyFilter`: wraps a toolset so it only lists and exposes
/// tools whose annotations carry a read-only hint. Every other tool is
/// filtered out, so the agent can never call a mutating tool from this
/// toolset. When `read_only` is false the inner toolset is returned
/// unchanged.
pub fn with_read_only_filter(inner: Arc<dyn ToolSet>, read_only: bool) -> Arc<dyn ToolSet> {
    if !read_only {
        return inner;
    }
    Arc::new(ReadOnlyTools { inner })
}

/// Go `readOnlyTools`.
struct ReadOnlyTools {
    inner: Arc<dyn ToolSet>,
}

#[async_trait]
impl ToolSet for ReadOnlyTools {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let all_tools = self.inner.tools(ctx).await?;
        Ok(filter_read_only(all_tools))
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `readOnlyTools.Instructions`: delegates to the inner toolset.
impl Instructable for ReadOnlyTools {
    fn instructions(&self) -> String {
        get_instructions(&self.inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{read_only_tool, InstructableToolSet, MockToolSet};

    #[tokio::test]
    async fn with_read_only_filter_disabled() {
        let inner: Arc<dyn ToolSet> = Arc::new(MockToolSet { tools_func: None });
        let wrapped = with_read_only_filter(inner.clone(), false);
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn with_read_only_filter_keeps_only_read_only() {
        let inner = MockToolSet::with_tools(vec![
            read_only_tool("read_file", true),
            read_only_tool("write_file", false),
            read_only_tool("list_files", true),
        ]);
        let wrapped = with_read_only_filter(Arc::new(inner), true);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "read_file");
        assert_eq!(result[1].name, "list_files");
    }

    #[tokio::test]
    async fn with_read_only_filter_no_read_only_tools() {
        let inner = MockToolSet::with_tools(vec![
            read_only_tool("write_file", false),
            read_only_tool("shell", false),
        ]);
        let wrapped = with_read_only_filter(Arc::new(inner), true);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn with_read_only_filter_instructable_passthrough() {
        let inner = Arc::new(InstructableToolSet {
            mock: MockToolSet::with_tools(vec![read_only_tool("read_file", true)]),
            instructions: "Read-only instructions".into(),
        });
        let wrapped: Arc<dyn ToolSet> = with_read_only_filter(inner, true);
        assert_eq!(get_instructions(&wrapped), "Read-only instructions");
    }
}
