//! Port of docker-agent `pkg/teamloader/filter.go`.
//!
//! Toolset wrappers that narrow the tools a toolset exposes:
//! [`with_tools_filter`] / [`with_tools_exclude_filter`] keep or drop named
//! tools, [`with_no_tools_filter`] hides every tool while preserving other
//! capabilities (like instructions) of the inner toolset.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;
use ruagent_tools::capabilities::{get_instructions, Instructable};

/// Go `WithToolsFilter`: creates a toolset that only includes the specified
/// tools. If no tool names are provided, all tools are included.
pub fn with_tools_filter(inner: Arc<dyn ToolSet>, tool_names: &[&str]) -> Arc<dyn ToolSet> {
    if tool_names.is_empty() {
        return inner;
    }
    Arc::new(FilterTools {
        inner,
        tool_names: tool_names.iter().map(|s| s.to_string()).collect(),
        exclude: false,
    })
}

/// Go `WithToolsExcludeFilter`: creates a toolset that excludes the
/// specified tools. If no tool names are provided, all tools are included.
pub fn with_tools_exclude_filter(
    inner: Arc<dyn ToolSet>,
    tool_names: &[&str],
) -> Arc<dyn ToolSet> {
    if tool_names.is_empty() {
        return inner;
    }
    Arc::new(FilterTools {
        inner,
        tool_names: tool_names.iter().map(|s| s.to_string()).collect(),
        exclude: true,
    })
}

/// Go `filterTools`.
struct FilterTools {
    inner: Arc<dyn ToolSet>,
    tool_names: Vec<String>,
    exclude: bool,
}

#[async_trait]
impl ToolSet for FilterTools {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let all_tools = self.inner.tools(ctx).await?;

        let mut filtered = Vec::new();
        for tool in all_tools {
            let contains = self.tool_names.contains(&tool.name);

            // Exclude mode: drop tools IN the list; include mode: drop tools
            // NOT in the list. Both branches reduce to `exclude == contains`.
            if self.exclude == contains {
                tracing::debug!(tool = %tool.name, "Filtering out tool");
                continue;
            }

            filtered.push(tool);
        }

        Ok(filtered)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `filterTools.Instructions`: delegates to the inner toolset.
impl Instructable for FilterTools {
    fn instructions(&self) -> String {
        get_instructions(&self.inner)
    }
}

/// Go `WithNoToolsFilter`: creates a toolset that exposes no tools but
/// preserves all other capabilities (like instructions) of the inner
/// toolset.
pub fn with_no_tools_filter(inner: Arc<dyn ToolSet>) -> Arc<dyn ToolSet> {
    Arc::new(NoToolsFilter { inner })
}

/// Go `noToolsFilter`.
struct NoToolsFilter {
    inner: Arc<dyn ToolSet>,
}

#[async_trait]
impl ToolSet for NoToolsFilter {
    async fn tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
        Ok(Vec::new())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `noToolsFilter.Instructions`: delegates to the inner toolset.
impl Instructable for NoToolsFilter {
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
    async fn with_tools_filter_nil_tool_names() {
        let inner: Arc<dyn ToolSet> = Arc::new(MockToolSet { tools_func: None });
        let wrapped = with_tools_filter(inner.clone(), &[]);
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn with_tools_filter_empty_names() {
        let inner: Arc<dyn ToolSet> = Arc::new(MockToolSet { tools_func: None });
        let wrapped = with_tools_filter(inner.clone(), &[]);
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn with_tools_filter_pick_one() {
        let inner = MockToolSet::with_tools(vec![tool("tool1"), tool("tool2"), tool("tool3")]);
        let wrapped = with_tools_filter(Arc::new(inner), &["tool2"]);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "tool2");
    }

    #[tokio::test]
    async fn with_tools_filter_pick_all() {
        let inner = MockToolSet::with_tools(vec![tool("tool1"), tool("tool2"), tool("tool3")]);
        let wrapped = with_tools_filter(Arc::new(inner), &["tool1", "tool2", "tool3"]);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].name, "tool1");
        assert_eq!(result[1].name, "tool2");
        assert_eq!(result[2].name, "tool3");
    }

    #[tokio::test]
    async fn with_tools_filter_no_match() {
        let inner = MockToolSet::with_tools(vec![tool("tool1"), tool("tool2")]);
        let wrapped = with_tools_filter(Arc::new(inner), &["tool3", "tool4"]);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn with_tools_filter_error_from_inner() {
        let inner = MockToolSet::with_func(|_| {
            Err(anyhow::anyhow!("mock error").into())
        });
        let wrapped = with_tools_filter(Arc::new(inner), &["tool1"]);

        let result = wrapped.tools(&Context::background()).await;
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().to_string(), "mock error");
    }

    #[tokio::test]
    async fn with_tools_filter_case_sensitive() {
        let inner = MockToolSet::with_tools(vec![
            tool("Tool1"),
            tool("tool1"),
            tool("TOOL1"),
        ]);
        let wrapped = with_tools_filter(Arc::new(inner), &["tool1"]);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "tool1");
    }

    #[tokio::test]
    async fn with_tools_filter_instructable_passthrough() {
        // Test that filtering preserves instructions from inner toolset
        let inner = Arc::new(InstructableToolSet {
            mock: MockToolSet::with_tools(vec![tool("tool1"), tool("tool2")]),
            instructions: "Test instructions for the toolset".into(),
        });
        let wrapped: Arc<dyn ToolSet> = with_tools_filter(inner, &["tool1"]);

        // Verify instructions are preserved through the filter wrapper
        let instructions = get_instructions(&wrapped);
        assert_eq!(instructions, "Test instructions for the toolset");

        // Verify filtering still works
        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "tool1");
    }

    #[tokio::test]
    async fn with_tools_filter_non_instructable_inner() {
        // Test that filter works with toolsets that don't implement Instructable
        let inner = MockToolSet::with_tools(vec![tool("tool1")]);
        let wrapped = with_tools_filter(Arc::new(inner), &["tool1"]);

        // Verify instructions are empty for non-instructable inner toolset
        let instructions = get_instructions(&wrapped);
        assert!(instructions.is_empty());
    }

    #[tokio::test]
    async fn with_tools_exclude_filter_drops_listed() {
        let inner = MockToolSet::with_tools(vec![tool("tool1"), tool("tool2"), tool("tool3")]);
        let wrapped = with_tools_exclude_filter(Arc::new(inner), &["tool2"]);

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "tool1");
        assert_eq!(result[1].name, "tool3");
    }

    #[tokio::test]
    async fn with_tools_exclude_filter_empty_names_returns_inner() {
        let inner: Arc<dyn ToolSet> = Arc::new(MockToolSet { tools_func: None });
        let wrapped = with_tools_exclude_filter(inner.clone(), &[]);
        assert!(Arc::ptr_eq(&inner, &wrapped));
    }

    #[tokio::test]
    async fn with_no_tools_filter_hides_all_tools() {
        let inner = MockToolSet::with_tools(vec![tool("tool1"), tool("tool2")]);
        let wrapped = with_no_tools_filter(Arc::new(inner));

        let result = wrapped.tools(&Context::background()).await.unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn with_no_tools_filter_preserves_instructions() {
        let inner = Arc::new(InstructableToolSet {
            mock: MockToolSet::with_tools(vec![tool("tool1")]),
            instructions: "Test instructions for the toolset".into(),
        });
        let wrapped: Arc<dyn ToolSet> = with_no_tools_filter(inner);

        let instructions = get_instructions(&wrapped);
        assert_eq!(instructions, "Test instructions for the toolset");
    }

    #[tokio::test]
    async fn with_no_tools_filter_non_instructable_inner() {
        let inner = MockToolSet::with_tools(vec![tool("tool1")]);
        let wrapped = with_no_tools_filter(Arc::new(inner));

        let instructions = get_instructions(&wrapped);
        assert!(instructions.is_empty());
    }

    #[tokio::test]
    async fn filters_unwrap_to_inner() {
        let inner = Arc::new(MockToolSet { tools_func: None }) as Arc<dyn ToolSet>;
        let wrapped = with_tools_filter(inner.clone(), &["tool1"]);
        let unwrapped = wrapped.unwrap_toolset().expect("unwrapper");
        assert!(Arc::ptr_eq(&inner, &unwrapped));
    }

    #[tokio::test]
    async fn instructable_capability_reachable_through_wrapper() {
        let inner = Arc::new(InstructableToolSet {
            mock: MockToolSet::with_tools(vec![tool("tool1")]),
            instructions: "cap".into(),
        });
        let wrapped: Arc<dyn ToolSet> = with_tools_filter(inner, &["tool1"]);
        let cap = as_cap::<dyn Instructable>(&wrapped).expect("Instructable");
        assert_eq!(cap.instructions(), "cap");
    }
}
