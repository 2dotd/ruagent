//! Additive edge tests for the ACP toolset registry (registry.go has no Go
//! tests; crate convention keeps added coverage here).

use std::sync::Arc;

use ruagent_config::latest::Toolset;
use ruagent_configload::config::runtime::RuntimeConfig;
use ruagent_core::Context;
use ruagent_runtime::session::store::SqliteSessionStore;

use crate::agent::Agent;
use crate::registry::create_toolset_registry;

fn agent_with_terminal(terminal: bool) -> Arc<Agent> {
    let store = Arc::new(SqliteSessionStore::in_memory().unwrap());
    let agent = Arc::new(Agent::new(None, RuntimeConfig::default(), store));
    agent.set_client_terminal(terminal);
    agent
}

fn toolset(typ: &str) -> Toolset {
    Toolset {
        r#type: typ.into(),
        ..Default::default()
    }
}

/// Go registry.go:57 `Has`: ACP always claims "filesystem" (even though the
/// wrapped default registry is empty); every other type defers.
#[tokio::test]
async fn has_claims_filesystem_and_defers_rest() {
    let agent = agent_with_terminal(false);
    let registry = create_toolset_registry(&agent);
    assert!(registry.has("filesystem"));
    assert!(!registry.has("think"));
}

/// Go registry.go:41-54: the filesystem branch builds the ACP-contained
/// toolset; without client fs capabilities it hides the client-backed
/// tools and keeps the local ones.
#[tokio::test]
async fn create_tool_filesystem_is_acp_contained() {
    let agent = agent_with_terminal(false);
    let registry = create_toolset_registry(&agent);
    let dir = tempfile::tempdir().unwrap();
    let mut run_config = RuntimeConfig::default();
    run_config.config.working_dir = dir.path().to_str().unwrap().to_string();
    let ts = registry
        .create_tool(
            &Context::background(),
            &toolset("filesystem"),
            "",
            &run_config,
            "root",
        )
        .await
        .expect("filesystem toolset");
    let names: Vec<String> = ts
        .tools(&Context::background())
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(!names.iter().any(|n| n == "read_file"), "{names:?}");
    assert!(names.iter().any(|n| n == "list_directory"), "{names:?}");
}

/// Go registry.go:34-40: with the client terminal advertised, shell and
/// environment build the client-terminal toolsets; without it they defer
/// to the wrapped registry (empty → unknown type).
#[tokio::test]
async fn create_tool_client_terminal_branches() {
    let agent = agent_with_terminal(true);
    let registry = create_toolset_registry(&agent);
    let dir = tempfile::tempdir().unwrap();
    let mut run_config = RuntimeConfig::default();
    run_config.config.working_dir = dir.path().to_str().unwrap().to_string();
    for (typ, tool, want) in [
        ("shell", "shell", "ACP client's terminal"),
        ("environment", "get_environment_info", "ACP client terminal"),
    ] {
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset(typ),
                "",
                &run_config,
                "root",
            )
            .await
            .unwrap_or_else(|e| panic!("{typ}: {e}"));
        let tools = ts.tools(&Context::background()).await.unwrap();
        let def = tools.iter().find(|t| t.name == tool).expect(tool);
        assert!(def.description.contains(want), "{typ}: {}", def.description);
    }

    let plain = agent_with_terminal(false);
    let registry = create_toolset_registry(&plain);
    let err = registry
        .create_tool(
            &Context::background(),
            &toolset("shell"),
            "",
            &RuntimeConfig::default(),
            "root",
        )
        .await
        .err()
        .expect("expected a toolset error");
    assert!(err.to_string().contains("unknown toolset type"), "{err}");
}

/// Rust-only (weak-handle deviation, registry.rs module docs): a dropped
/// agent errors instead of serving toolsets.
#[tokio::test]
async fn create_tool_after_agent_drop_errors() {
    let agent = agent_with_terminal(false);
    let registry = create_toolset_registry(&agent);
    drop(agent);
    let err = registry
        .create_tool(
            &Context::background(),
            &toolset("think"),
            "",
            &RuntimeConfig::default(),
            "root",
        )
        .await
        .err()
        .expect("expected a toolset error");
    assert!(err.to_string().contains("dropped"), "{err}");
}
