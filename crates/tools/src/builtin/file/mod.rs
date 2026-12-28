//! Port of `pkg/tools/builtin/file`: the single-file view of the
//! filesystem toolset. Exposes only read_file / write_file / edit_file and
//! unwraps to the inner filesystem set (Go `tools.Unwrapper`).
//!
//! Source: `file.go` (65 LOC), `creator.go` (17). Deviations from Go:
//!
//! - Go's `CreateToolSet` re-asserts the inner set with
//!   `tools.As[*filesystem.ToolSet]` and fails with "unexpected filesystem
//!   toolset type %T" when that fails; the port holds the concrete
//!   `Arc<FilesystemToolSet>`, so the assertion is structural and the
//!   error row cannot occur.
//! - Go's `Instructions()` returns the empty string; the port implements
//!   [`Instructable`] the same way.
//! - Go's `Unwrap` returns the inner `tools.ToolSet` interface; the port
//!   implements the trait's `unwrap_toolset` seam.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::Toolset;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;

use crate::builtin::filesystem::{
    FilesystemToolSet, TOOL_NAME_EDIT_FILE, TOOL_NAME_READ_FILE, TOOL_NAME_WRITE_FILE,
};
use crate::capabilities::Instructable;

/// Go `file.ToolSet`: exposes the single-file operations from the
/// filesystem toolset.
pub struct FileToolSet {
    filesystem: Arc<FilesystemToolSet>,
}

impl FileToolSet {
    /// Go `New`: creates a file toolset backed by `filesystem`.
    pub fn new(filesystem: Arc<FilesystemToolSet>) -> Arc<Self> {
        Arc::new(Self { filesystem })
    }

    /// Go `CreateToolSet` (registered as `file`): the filesystem set is
    /// built from the YAML declaration rooted at the working directory.
    pub fn create_tool_set(
        toolset: &Toolset,
        working_dir: &str,
    ) -> std::result::Result<Arc<Self>, String> {
        let inner = FilesystemToolSet::new_from_config(toolset, working_dir)?;
        Ok(Self::new(inner))
    }
}

impl Instructable for FileToolSet {
    /// Go `(*ToolSet).Instructions`: always empty — the filesystem set's
    /// instructions (if any) belong to the unwrapped set.
    fn instructions(&self) -> String {
        String::new()
    }
}

#[async_trait]
impl ToolSet for FileToolSet {
    /// Go `(*ToolSet).Tools`: only the three file operations, in the
    /// filesystem set's order.
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        let all_tools = self.filesystem.tools(ctx).await?;
        Ok(all_tools
            .into_iter()
            .filter(|tool| {
                matches!(
                    tool.name.as_str(),
                    TOOL_NAME_READ_FILE | TOOL_NAME_WRITE_FILE | TOOL_NAME_EDIT_FILE
                )
            })
            .collect())
    }

    /// Go `(*ToolSet).Unwrap`.
    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.filesystem.clone())
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod file_tests;
