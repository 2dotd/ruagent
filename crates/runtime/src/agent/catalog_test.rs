//! Port of docker-agent `pkg/agent/catalog_test.go`. Go's `catalogToolSet`
//! is the `catalog` mode of the shared `StubToolSet` fixture.
//!
//! `TestAgentToolsWithCatalog_DoesNotTraverseCodeMode` is not ported:
//! `codemode.Wrap` has no `ruagent-tools` counterpart yet.

use std::sync::{Arc, Mutex};

use ruagent_core::Context;
use ruagent_core::tools::Tool;
use ruagent_tools::description::DESCRIPTION_PARAM;

use super::agent_test::{StubToolSet, tool_names};
use crate::agent::Agent;

fn names_where(ts: &[Tool], keep: impl Fn(&Tool) -> bool) -> Vec<String> {
    ts.iter()
        .filter(|t| keep(t))
        .map(|t| t.name.clone())
        .collect()
}

fn search_only_names(ts: &[Tool]) -> Vec<String> {
    names_where(ts, |t| t.search_only)
}

fn in_catalog_names(ts: &[Tool]) -> Vec<String> {
    names_where(ts, |t| t.in_catalog)
}

fn named(name: &str, desc: &str) -> Tool {
    Tool {
        name: name.into(),
        description: desc.into(),
        ..Default::default()
    }
}

fn catalog_toolset(
    start_err: Option<&str>,
    tools: Vec<Tool>,
    catalog: Vec<Tool>,
    catalog_err: Option<&str>,
) -> Arc<StubToolSet> {
    Arc::new(StubToolSet {
        start_err: start_err.map(str::to_string),
        tools: Mutex::new(tools),
        catalog: Some(catalog),
        catalog_err: catalog_err.map(str::to_string),
        ..Default::default()
    })
}

// A regular tool from another toolset wins over a same-named catalog tool;
// the catalog toolset's own listing of a catalog tool is marked in_catalog
// in place (not search_only); everything else joins as in_catalog +
// search_only.
#[tokio::test]
async fn test_agent_tools_with_catalog() {
    let regular = StubToolSet::described(
        "regular",
        vec![named("shared", "regular"), named("plain", "")],
    );
    let activated = named("activated", "catalog");
    let catalog = catalog_toolset(
        None,
        vec![named("search_tool", ""), activated.clone()],
        vec![activated, named("shared", "catalog"), named("hidden", "")],
        None,
    );
    let a = Agent::builder("root", "test")
        .with_tool_sets([regular as _, catalog as _])
        .build();

    let got = a.tools_with_catalog(&Context::background()).await.unwrap();
    assert_eq!(
        tool_names(&got),
        ["shared", "plain", "search_tool", "activated", "hidden"]
    );
    assert_eq!(in_catalog_names(&got), ["activated", "hidden"]);
    assert_eq!(search_only_names(&got), ["hidden"]);
    assert_eq!(
        got[0].description, "regular",
        "first toolset in config wins"
    );
    assert!(
        a.drain_warnings().is_empty(),
        "catalog duplicates are not collisions"
    );

    let got = a.tools(&Context::background()).await.unwrap();
    assert_eq!(
        tool_names(&got),
        ["shared", "plain", "search_tool", "activated"]
    );
    assert!(in_catalog_names(&got).is_empty());
}

#[tokio::test]
async fn test_agent_tools_with_catalog_skips_unstarted_toolset() {
    let catalog = catalog_toolset(
        Some("boom"),
        vec![named("search_tool", "")],
        vec![named("hidden", "")],
        None,
    );
    let plain = StubToolSet::new(None, vec![named("plain", "")], None);
    let a = Agent::builder("root", "test")
        .with_tool_sets([plain as _, catalog as _])
        .build();

    let got = a.tools_with_catalog(&Context::background()).await.unwrap();
    assert_eq!(tool_names(&got), ["plain"]);
}

#[tokio::test]
async fn test_agent_tools_with_catalog_adds_description_parameter() {
    let catalog = catalog_toolset(
        None,
        vec![],
        vec![Tool {
            name: "hidden".into(),
            parameters: serde_json::json!({"type": "object"}),
            add_description_parameter: true,
            ..Default::default()
        }],
        None,
    );
    let a = Agent::builder("root", "test")
        .with_tool_sets([catalog as _])
        .with_add_description_parameter(true)
        .build();

    let got = a.tools_with_catalog(&Context::background()).await.unwrap();
    assert_eq!(got.len(), 1);
    assert!(
        got[0].parameters["properties"]
            .get(DESCRIPTION_PARAM)
            .is_some(),
        "{}",
        got[0].parameters
    );
}

#[tokio::test]
async fn test_agent_tools_with_catalog_error() {
    let catalog = catalog_toolset(None, vec![], vec![], Some("boom"));
    let a = Agent::builder("root", "test")
        .with_tool_sets([catalog as _])
        .build();

    let e = a
        .tools_with_catalog(&Context::background())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("boom"), "{e}");
}
