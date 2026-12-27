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

/// Go registry.go:41: the filesystem branch is ACP-contained (unported
/// `FilesystemToolset`), so it must error rather than delegate to the bare
/// default registry.
#[tokio::test]
async fn create_tool_filesystem_is_staged() {
    let agent = agent_with_terminal(false);
    let registry = create_toolset_registry(&agent);
    let err = registry
        .create_tool(
            &Context::background(),
            &toolset("filesystem"),
            "",
            &RuntimeConfig::default(),
            "root",
        )
        .await
        .err()
        .expect("expected a toolset error");
    assert!(err.to_string().contains("not ported"), "{err}");
}

/// Go registry.go:34-40: with the client terminal advertised, shell and
/// environment hit the terminal branches (unported terminal manager);
/// without it they defer to the wrapped registry (empty → unknown type).
#[tokio::test]
async fn create_tool_client_terminal_branches() {
    let agent = agent_with_terminal(true);
    let registry = create_toolset_registry(&agent);
    for typ in ["shell", "environment"] {
        let err = registry
            .create_tool(
                &Context::background(),
                &toolset(typ),
                "",
                &RuntimeConfig::default(),
                "root",
            )
            .await
            .err()
            .expect("expected a toolset error");
        assert!(err.to_string().contains("not ported"), "{typ}: {err}");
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
