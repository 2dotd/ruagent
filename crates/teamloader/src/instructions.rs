//! Port of docker-agent `pkg/teamloader/instructions.go`.

use std::any::{Any, TypeId};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Result;
use ruagent_tools::capabilities::{get_instructions, Instructable};

/// Go `WithInstructions`: replaces the toolset's instructions. An empty
/// instruction leaves the toolset unchanged; `{ORIGINAL_INSTRUCTIONS}` in
/// the replacement is substituted with the inner toolset's instructions
/// (first occurrence only).
pub fn with_instructions(inner: Arc<dyn ToolSet>, instruction: &str) -> Arc<dyn ToolSet> {
    if instruction.is_empty() {
        return inner;
    }
    Arc::new(ReplaceInstruction {
        inner,
        instruction: instruction.to_string(),
    })
}

/// Go `replaceInstruction`.
struct ReplaceInstruction {
    inner: Arc<dyn ToolSet>,
    instruction: String,
}

#[async_trait]
impl ToolSet for ReplaceInstruction {
    async fn tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        self.inner.tools(ctx).await
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        ruagent_tools::provide_caps!(self, cap, dyn Instructable, Self)
    }

    fn unwrap_toolset(&self) -> Option<Arc<dyn ToolSet>> {
        Some(self.inner.clone())
    }
}

/// Go `replaceInstruction.Instructions`.
impl Instructable for ReplaceInstruction {
    fn instructions(&self) -> String {
        let original = get_instructions(&self.inner);
        self.instruction
            .replacen("{ORIGINAL_INSTRUCTIONS}", &original, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::InstructableToolSet;
    use crate::testutil::MockToolSet;

    // Go instructions_test.go defines its own `toolSet` with instructions;
    // `InstructableToolSet` is the shared equivalent.
    fn instructable(instruction: &str) -> Arc<dyn ToolSet> {
        Arc::new(InstructableToolSet {
            mock: MockToolSet { tools_func: None },
            instructions: instruction.into(),
        })
    }

    #[test]
    fn with_empty_instructions() {
        let inner = instructable("");
        let wrapped = with_instructions(inner.clone(), "");
        assert!(Arc::ptr_eq(&wrapped, &inner));
    }

    #[test]
    fn with_instructions_replace() {
        let inner = instructable("Existing instructions");
        let wrapped = with_instructions(inner, "New instructions");
        assert_eq!(get_instructions(&wrapped), "New instructions");
    }

    #[test]
    fn with_instructions_add() {
        let inner = instructable("Existing instructions");
        let wrapped = with_instructions(inner, "{ORIGINAL_INSTRUCTIONS}\nMore instructions");
        assert_eq!(
            get_instructions(&wrapped),
            "Existing instructions\nMore instructions"
        );
    }
}
