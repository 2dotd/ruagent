//! Port of `pkg/tools/builtin/lsp/lsp_multiplexer_test.go`.

use std::collections::HashSet;

use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};

use super::*;

fn new_test_multiplexer() -> (Arc<Multiplexer>, Arc<LspToolSet>) {
    let go = LspToolSet::new("gopls", Vec::new(), Vec::new(), "/tmp", None);
    go.set_file_types(vec![".go".into(), ".mod".into()]);
    let py = LspToolSet::new("pyright", Vec::new(), Vec::new(), "/tmp", None);
    py.set_file_types(vec![".py".into()]);
    let mux = Multiplexer::new(vec![
        Backend {
            lsp: go.clone(),
            toolset: go.clone(),
        },
        Backend {
            lsp: py.clone(),
            toolset: py,
        },
    ]);
    (mux, go)
}

fn find_tool(tools: &[Tool], name: &str) -> Tool {
    tools
        .iter()
        .find(|t| t.name == name)
        .cloned()
        .unwrap_or_else(|| panic!("tool {name:?} not found"))
}

async fn call(mux: &Multiplexer, name: &str, args: &str) -> ToolCallResult {
    let tools = mux.tools(&Context::background()).await.unwrap();
    let tool = find_tool(&tools, name);
    let tc = ToolCall {
        function: FunctionCall {
            name: name.into(),
            arguments: args.into(),
        },
        ..Default::default()
    };
    tool.handler
        .expect("tool has a handler")
        .call(&Context::background(), &tc, &NoopRuntime)
        .await
        .unwrap()
}

// Go TestLSPMultiplexer_Tools_NoDuplicates.
#[tokio::test]
async fn tools_no_duplicates() {
    let (mux, go) = new_test_multiplexer();
    let all = mux.tools(&Context::background()).await.unwrap();
    let single = go.tools(&Context::background()).await.unwrap();
    assert_eq!(all.len(), single.len());
    let mut seen = HashSet::new();
    for t in &all {
        assert!(
            seen.insert(t.name.clone()),
            "duplicate tool name: {}",
            t.name
        );
    }
}

// Go TestLSPMultiplexer_RoutesToCorrectBackend: both backends answer (their
// auto-start fails, which is still a routed, non-empty response).
#[tokio::test]
async fn routes_to_correct_backend() {
    let (mux, _) = new_test_multiplexer();
    for file in ["/tmp/main.go", "/tmp/app.py"] {
        let r = call(
            &mux,
            TOOL_NAME_LSP_HOVER,
            &format!(r#"{{"file": "{file}", "line": 1, "character": 1}}"#),
        )
        .await;
        assert!(!r.output.is_empty(), "expected output for {file}");
    }
}

// Go TestLSPMultiplexer_NoBackendForFile.
#[tokio::test]
async fn no_backend_for_file() {
    let (mux, _) = new_test_multiplexer();
    let r = call(
        &mux,
        TOOL_NAME_LSP_HOVER,
        r#"{"file": "/tmp/main.rs", "line": 1, "character": 1}"#,
    )
    .await;
    assert!(r.is_error);
    assert!(r.output.contains("no LSP server configured for file"));
}

// Go TestLSPMultiplexer_EmptyFileArgument.
#[tokio::test]
async fn empty_file_argument() {
    let (mux, _) = new_test_multiplexer();
    let r = call(&mux, TOOL_NAME_LSP_HOVER, r#"{"line": 1, "character": 1}"#).await;
    assert!(r.is_error);
    assert!(r.output.contains("file argument is required"));
}

// Go TestLSPMultiplexer_InvalidJSON.
#[tokio::test]
async fn invalid_json() {
    let (mux, _) = new_test_multiplexer();
    let r = call(&mux, TOOL_NAME_LSP_HOVER, "{invalid").await;
    assert!(r.is_error);
    assert!(
        r.output.contains("failed to parse file argument"),
        "{}",
        r.output
    );
}

// Go TestLSPMultiplexer_Instructions: identical instructions deduplicate.
#[test]
fn instructions_deduplicate() {
    let (mux, _) = new_test_multiplexer();
    let instructions = mux.instructions();
    assert!(instructions.contains("lsp_hover"));
    assert!(instructions.contains("Stateless"));
    assert_eq!(
        instructions.matches("Stateless").count(),
        1,
        "identical instructions should be deduplicated"
    );
}

// Go TestLSPMultiplexer_WorkspaceToolBroadcasts.
#[tokio::test]
async fn workspace_tool_broadcasts() {
    let (mux, _) = new_test_multiplexer();
    let args = serde_json::to_string(&WorkspaceArgs::default()).unwrap();
    let r = call(&mux, TOOL_NAME_LSP_WORKSPACE, &args).await;
    assert!(!r.output.is_empty());
}

// Go TestLSPMultiplexer_Stop_NotStarted.
#[tokio::test]
async fn stop_not_started() {
    let (mux, _) = new_test_multiplexer();
    mux.stop(&Context::background()).await.unwrap();
}

// Port-side: Merge combines LSP siblings into one multiplexer whose name
// lists the backends.
#[test]
fn merge_builds_a_multiplexer() {
    let go = LspToolSet::new("/usr/bin/gopls", Vec::new(), Vec::new(), "/tmp", None);
    let py = LspToolSet::new("pyright", Vec::new(), Vec::new(), "/tmp", None);
    let siblings = vec![
        MergeSibling {
            raw: go.clone(),
            wrapped: go.clone(),
        },
        MergeSibling {
            raw: py.clone(),
            wrapped: py.clone(),
        },
    ];
    assert_eq!(go.merge_key(), "lsp");
    let merged = go.merge(siblings);
    let named = crate::graph::as_::<dyn Named>(&merged).expect("multiplexer is named");
    assert_eq!(named.name(), "gopls,pyright");
    assert_eq!(merged.children().len(), 2);
}
