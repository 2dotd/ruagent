//! Shared test doubles for the teamloader wrapper tests (cfg(test) only).
//!
//! Go `mockToolSet` / `instructableToolSet` from `filter_test.go`, reused by
//! `readonly_test.go`, `instructions_test.go` and `model_override_test.go`.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;
use ruagent_tools::capabilities::Instructable;

/// Closure type behind [`MockToolSet::tools_func`].
pub type ToolsFn = Arc<dyn Fn(&Context) -> Result<Vec<Tool>> + Send + Sync>;

/// Go `mockToolSet`: a toolset whose `Tools` comes from a closure; with no
/// closure it lists nothing (like the Go zero value).
pub struct MockToolSet {
    pub tools_func: Option<ToolsFn>,
}

impl Clone for MockToolSet {
    fn clone(&self) -> Self {
        Self {
            tools_func: self.tools_func.clone(),
        }
    }
}

impl MockToolSet {
    pub fn with_func(f: impl Fn(&Context) -> Result<Vec<Tool>> + Send + Sync + 'static) -> Self {
        Self {
            tools_func: Some(Arc::new(f)),
        }
    }

    pub fn with_tools(tools: Vec<Tool>) -> Self {
        // Clone per call: the closure is `Fn`, and callers may list twice
        // (e.g. the model-override no-mutation test).
        Self::with_func(move |_| Ok(tools.clone()))
    }
}

#[async_trait]
impl ToolSet for MockToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        match &self.tools_func {
            Some(f) => f(ctx),
            None => Ok(Vec::new()),
        }
    }
}

/// Go `instructableToolSet`: a [`MockToolSet`] that also carries instructions.
pub struct InstructableToolSet {
    pub mock: MockToolSet,
    pub instructions: String,
}

impl Instructable for InstructableToolSet {
    fn instructions(&self) -> String {
        self.instructions.clone()
    }
}

#[async_trait]
impl ToolSet for InstructableToolSet {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.mock.tools(ctx).await
    }
    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

/// Go `readOnlyTool`.
pub fn read_only_tool(name: &str, read_only: bool) -> Tool {
    Tool {
        name: name.into(),
        annotations: ruagent_core::tools::ToolAnnotations {
            read_only_hint: Some(read_only),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Go `tool` helper.
pub fn tool(name: &str) -> Tool {
    Tool {
        name: name.into(),
        ..Default::default()
    }
}
