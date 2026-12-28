//! Port of `pkg/tools/builtin/file/file_test.go` (1 test function).
//!
//! Deviations from Go:
//! - `t.TempDir()` → `tempfile::TempDir` (the filesystem tests' pattern).
//! - `tools.As[*filesystem.ToolSet]` + `assert.Same` →
//!   [`ToolSet::unwrap_toolset`] + `Arc::ptr_eq` on the boxed trait
//!   objects (an upcast preserves the data pointer, so this pins Go's
//!   same-instance assertion).
//! - `assert.ElementsMatch` → sort-then-compare (order-insensitive set).

use super::*;
use pretty_assertions::assert_eq;

/// Go `TestToolSetTools`.
#[tokio::test]
async fn toolset_tools() {
    let dir = tempfile::tempdir().unwrap();
    let filesystem_toolset = FilesystemToolSet::new(dir.path(), Default::default());
    let toolset = FileToolSet::new(Arc::clone(&filesystem_toolset));

    let tool_list = toolset.tools(&Context::background()).await.unwrap();

    let mut names: Vec<&str> = tool_list.iter().map(|tool| tool.name.as_str()).collect();
    let mut want = vec![
        TOOL_NAME_READ_FILE,
        TOOL_NAME_WRITE_FILE,
        TOOL_NAME_EDIT_FILE,
    ];
    names.sort_unstable();
    want.sort_unstable();
    assert_eq!(names, want);
    assert_eq!(tool_list.len(), 3);
    assert!(toolset.instructions().is_empty());

    let unwrapped = toolset.unwrap_toolset().expect("file toolset unwraps");
    let expected: Arc<dyn ToolSet> = filesystem_toolset.clone();
    assert!(
        Arc::ptr_eq(&unwrapped, &expected),
        "unwrap must return the same filesystem instance"
    );
}
