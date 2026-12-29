//! Port of `pkg/tools/builtin/deferred/deferred_test.go`.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use ruagent_core::tools::{NoopRuntime, ToolCall};

use super::*;
use crate::lifecycle::Sentinel;

/// Go `mockToolSet`.
#[derive(Default)]
struct MockToolSet {
    tool_list: Vec<Tool>,
    /// Makes `tools` fail like an MCP toolset that is still starting.
    not_started: AtomicBool,
    calls: AtomicI32,
}

#[async_trait]
impl ToolSet for MockToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.not_started.load(Ordering::SeqCst) {
            return Err(crate::lifecycle::Error::from(Sentinel::NotStarted).into());
        }
        Ok(self.tool_list.clone())
    }
}

fn tool(name: &str, description: &str) -> Tool {
    Tool {
        name: name.into(),
        description: description.into(),
        ..Default::default()
    }
}

fn mock(tools: Vec<Tool>) -> Arc<MockToolSet> {
    Arc::new(MockToolSet {
        tool_list: tools,
        ..Default::default()
    })
}

fn ctx() -> Context {
    Context::background()
}

async fn search(dt: &DeferredToolSet, query: &str) -> ToolCallResult {
    dt.handle_search_tool(
        &ctx(),
        SearchToolArgs {
            query: query.into(),
        },
    )
    .await
    .unwrap()
}

async fn add(dt: &DeferredToolSet, name: &str) -> ToolCallResult {
    dt.handle_add_tool(&ctx(), AddToolArgs { name: name.into() })
        .await
        .unwrap()
}

/// Go `TestDeferredToolset_SearchTool`.
#[tokio::test]
async fn test_deferred_toolset_search_tool() {
    let dt = DeferredToolSet::new();
    dt.add_source(
        mock(vec![
            tool("create_file", "Creates a new file"),
            tool("read_file", "Reads file content"),
            tool("delete_file", "Deletes a file"),
        ]),
        true,
        Vec::new(),
    );
    dt.tools(&ctx()).await.unwrap();

    // search by name
    let r = search(&dt, "create").await;
    assert!(r.output.contains("create_file"));
    assert!(!r.output.contains("read_file"));
    // search by description
    let r = search(&dt, "content").await;
    assert!(r.output.contains("read_file"));
    // search no results
    let r = search(&dt, "nonexistent").await;
    assert!(r.output.contains("No deferred tools found"));
    // fuzzy search by name
    let r = search(&dt, "crfil").await;
    assert!(r.output.contains("create_file"));
    assert!(!r.output.contains("read_file"));
    // fuzzy search by description
    let r = search(&dt, "dfle").await;
    assert!(r.output.contains("delete_file"));
}

/// Go `TestDeferredToolset_SearchRanking`.
#[tokio::test]
async fn test_deferred_toolset_search_ranking() {
    const QUERY: &str = "read";
    let dt = DeferredToolSet::new();
    dt.add_source(
        mock(vec![
            tool("file_read", ""),
            tool("read", ""),
            tool("read_file", ""),
            tool("xyz", ""),
        ]),
        true,
        Vec::new(),
    );

    let r = search(&dt, QUERY).await;
    let (_, output) = r.output.split_once('\n').expect("a header line");
    let matches: Vec<SearchToolResult> = serde_json::from_str(output).unwrap();
    assert_eq!(matches.len(), 3);
    let query: Vec<char> = QUERY.chars().collect();
    let mut previous = 0;
    let mut names = Vec::new();
    for (i, m) in matches.iter().enumerate() {
        names.push(m.name.clone());
        let (score, matched) =
            ruagent_support::fuzzy::score(&format!("{} {}", m.name, m.description), &query);
        assert!(matched);
        if i > 0 {
            assert!(previous >= score, "{names:?}");
        }
        previous = score;
    }
    names.sort();
    assert_eq!(names, ["file_read", "read", "read_file"]);
}

/// Go `TestDeferredToolset_AddTool`.
#[tokio::test]
async fn test_deferred_toolset_add_tool() {
    let dt = DeferredToolSet::new();
    dt.add_source(
        mock(vec![
            tool("tool1", "First tool"),
            tool("tool2", "Second tool"),
        ]),
        true,
        Vec::new(),
    );
    assert_eq!(dt.tools(&ctx()).await.unwrap().len(), 2);

    // add existing deferred tool
    let r = add(&dt, "tool1").await;
    assert!(r.output.contains("has been activated"));
    let current = dt.tools(&ctx()).await.unwrap();
    assert_eq!(current.len(), 3); // search_tool, add_tool, tool1
    assert!(current.iter().any(|t| t.name == "tool1"));

    // add already active tool
    assert!(add(&dt, "tool1").await.output.contains("already active"));
    // add non-existent tool
    assert!(add(&dt, "nonexistent").await.output.contains("not found"));
    // activated tool no longer listed by search
    let r = search(&dt, "tool").await;
    assert!(r.output.contains("tool2"));
    assert!(!r.output.contains("tool1"));
}

/// Go `TestDeferredToolset_PartialDefer`.
#[tokio::test]
async fn test_deferred_toolset_partial_defer() {
    let dt = DeferredToolSet::new();
    dt.add_source(
        mock(vec![
            tool("kept", "Always exposed"),
            tool("deferred", "Only on demand"),
        ]),
        false,
        vec!["deferred".into()],
    );

    let r = search(&dt, "").await;
    assert!(r.output.contains("deferred"));
    assert!(!r.output.contains("kept"));
    assert!(add(&dt, "kept").await.output.contains("not found"));
}

/// Go `TestDeferredToolset_SourceNotStartedYet`: a source still starting
/// must not break the toolset; its tools are absent until it is ready.
#[tokio::test]
async fn test_deferred_toolset_source_not_started_yet() {
    let slow = mock(vec![tool("slow_tool", "From the slow source")]);
    slow.not_started.store(true, Ordering::SeqCst);
    let ready = mock(vec![tool("ready_tool", "From the ready source")]);

    let dt = DeferredToolSet::new();
    dt.add_source(slow.clone(), true, Vec::new());
    dt.add_source(ready.clone(), true, Vec::new());

    let r = search(&dt, "tool").await;
    assert!(r.output.contains("ready_tool"));
    assert!(!r.output.contains("slow_tool"));
    assert!(add(&dt, "slow_tool").await.output.contains("not found"));

    slow.not_started.store(false, Ordering::SeqCst);

    assert!(search(&dt, "slow").await.output.contains("slow_tool"));
    assert!(add(&dt, "slow_tool")
        .await
        .output
        .contains("has been activated"));
    assert_eq!(dt.tools(&ctx()).await.unwrap().len(), 3);

    // Each source is listed until it succeeds, then snapshotted: slow failed
    // twice then succeeded once; ready succeeded on the first call.
    assert_eq!(slow.calls.load(Ordering::SeqCst), 3);
    assert_eq!(ready.calls.load(Ordering::SeqCst), 1);
}

/// Go `TestDeferredToolset_FirstSourceWinsOnDuplicateName`.
#[tokio::test]
async fn test_deferred_toolset_first_source_wins_on_duplicate_name() {
    let dt = DeferredToolSet::new();
    dt.add_source(mock(vec![tool("dup", "from first")]), true, Vec::new());
    dt.add_source(mock(vec![tool("dup", "from second")]), true, Vec::new());
    assert!(add(&dt, "dup").await.output.contains("from first"));
}

/// Go `TestDeferredToolset_ConcurrentAddTool`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_deferred_toolset_concurrent_add_tool() {
    let dt = DeferredToolSet::new();
    dt.add_source(mock(vec![tool("tool1", "First tool")]), true, Vec::new());

    let calls: Vec<_> = (0..16)
        .map(|_| {
            let dt = dt.clone();
            tokio::spawn(async move { add(&dt, "tool1").await.output })
        })
        .collect();
    let (mut activated, mut already_active) = (0, 0);
    for call in calls {
        let output = call.await.unwrap();
        if output.contains("has been activated") {
            activated += 1;
        } else if output.contains("already active") {
            already_active += 1;
        } else {
            panic!("unexpected outcome: {output}");
        }
    }
    assert_eq!(activated, 1, "exactly one call must report the activation");
    assert_eq!(already_active, 15);
    // search_tool, add_tool, tool1 — never duplicated
    assert_eq!(dt.tools(&ctx()).await.unwrap().len(), 3);
}

/// Go `TestDeferredToolset_CatalogTools`: the catalog exposes every deferred
/// tool, handler included, before any add_tool call; activation does not
/// change it.
#[tokio::test]
async fn test_deferred_toolset_catalog_tools() {
    let handler = || {
        Some(new_handler(json!({}), |_ctx, _: Value| async {
            Ok(ToolCallResult::success("ran"))
        }))
    };
    let with_handler = |name: &str, description: &str| Tool {
        handler: handler(),
        ..tool(name, description)
    };
    let source = mock(vec![
        with_handler("write_file", "Writes"),
        tool("kept", "Always exposed"),
        with_handler("read_file", "Reads"),
    ]);
    let slow = mock(vec![with_handler("slow_tool", "")]);
    slow.not_started.store(true, Ordering::SeqCst);

    let dt = DeferredToolSet::new();
    dt.add_source(source, false, vec!["read_file".into(), "write_file".into()]);
    dt.add_source(slow.clone(), true, Vec::new());

    let catalog = dt.catalog_tools(&ctx()).await.unwrap();
    assert_eq!(catalog_names(&catalog), ["read_file", "write_file"]);
    for t in &catalog {
        let result = t
            .handler
            .as_ref()
            .expect(&t.name)
            .call(&ctx(), &ToolCall::default(), &NoopRuntime)
            .await
            .unwrap();
        assert_eq!(result.output, "ran");
    }

    slow.not_started.store(false, Ordering::SeqCst);
    assert!(add(&dt, "read_file")
        .await
        .output
        .contains("has been activated"));

    let catalog = dt.catalog_tools(&ctx()).await.unwrap();
    assert_eq!(
        catalog_names(&catalog),
        ["read_file", "slow_tool", "write_file"]
    );
    assert_eq!(dt.tools(&ctx()).await.unwrap().len(), 3); // search_tool, add_tool, read_file

    let r = search(&dt, "").await;
    assert!(
        !r.output.contains(r#""read_file""#),
        "search_tool only offers what add_tool can still activate"
    );
}

fn catalog_names(catalog: &[Tool]) -> Vec<String> {
    catalog.iter().map(|t| t.name.clone()).collect()
}

/// Rust-only: the handlers registered by `tools()` reach the shared state,
/// and the toolset advertises Named/Instructable/Catalog.
#[tokio::test]
async fn test_deferred_toolset_handlers_and_capabilities() {
    let dt = DeferredToolSet::new();
    assert!(!dt.has_sources());
    dt.add_source(mock(vec![tool("tool1", "First tool")]), true, Vec::new());
    assert!(dt.has_sources());

    let all = dt.tools(&ctx()).await.unwrap();
    let call = |name: &str, args: &str| ToolCall {
        function: ruagent_core::tools::FunctionCall {
            name: name.into(),
            arguments: args.into(),
        },
        ..Default::default()
    };
    let add_tool = all.iter().find(|t| t.name == TOOL_NAME_ADD_TOOL).unwrap();
    let r = add_tool
        .handler
        .as_ref()
        .unwrap()
        .call(
            &ctx(),
            &call(TOOL_NAME_ADD_TOOL, r#"{"name":"tool1"}"#),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(r.output.contains("has been activated"));
    assert_eq!(dt.tools(&ctx()).await.unwrap().len(), 3);

    let ts: Arc<dyn ToolSet> = dt.clone();
    assert_eq!(
        crate::graph::as_::<dyn Named>(&ts).unwrap().name(),
        "deferred"
    );
    assert!(crate::graph::as_::<dyn Instructable>(&ts).is_some());
    assert!(crate::graph::as_::<dyn Catalog>(&ts).is_some());
}
