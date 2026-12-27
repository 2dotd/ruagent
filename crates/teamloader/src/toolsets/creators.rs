//! Port of `pkg/teamloader/toolsets/toolsets.go`: the default toolset
//! creators and the registry built from them.
//!
//! Staged deviation: Go's [`default_toolset_creators`] maps ~30 toolset
//! types; `ruagent-tools` carries real implementations for only `shell` and
//! `filesystem` of the Go-builtin set today, plus `think` and `todo` (ported
//! alongside this registry — the rest of the catalog is name-constants only,
//! see `docs/port/teamloader.md`), so this registry registers exactly those
//! four. An agent YAML declaring any other type still gets the loader's
//! skip-with-warning, as before this port.
//!
//! `mcp` is deliberately absent even though `ruagent-mcp` has a real
//! creator: it is a dev-dependency of this crate (its tests wire the creator
//! through `testutil::mcp_creator`), and promoting it to a production
//! dependency is a coordinator call, not a test-unblocking one.

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_core::tools::ToolSet;
use ruagent_core::Error;
use ruagent_tools::builtin::filesystem::FilesystemToolSet;
use ruagent_tools::builtin::shell::ShellToolSet;
use ruagent_tools::builtin::think::ThinkToolSet;
use ruagent_tools::builtin::todo::TodoToolSet;

use crate::registry::{
    creator, creator_from_toolset, new_toolset_registry, ToolsetCreator, ToolsetRegistry,
};

/// Go `shell.Creator` (builtin/shell/creator.go:15): the YAML declaration
/// plus the runtime config's working dir and env provider build the set.
/// Same adapter as `testutil::shell_creator` (test-only there).
pub fn shell_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            match ShellToolSet::create(&ctx, &toolset, &working_dir, env.as_ref()).await {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `filesystem.Creator` (builtin/filesystem/creator.go): ignores the
/// context and parent dir; `CreateToolSet(toolset, runConfig)` roots the set
/// at the runtime config's working directory (falling back to the process
/// working directory when empty — Go `os.Getwd`).
pub fn filesystem_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            match FilesystemToolSet::new_from_config(&toolset, &working_dir) {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `DefaultToolsetCreators`: maps every built-in toolset type to its
/// creator. Callers may copy and trim it before building a registry. See the
/// module docs for the staged subset.
pub fn default_toolset_creators() -> HashMap<String, ToolsetCreator> {
    HashMap::from([
        ("filesystem".to_string(), filesystem_creator()),
        ("shell".to_string(), shell_creator()),
        // Go `teamloader.Creator(think.CreateToolSet)`.
        (
            "think".to_string(),
            creator(|| async { ThinkToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) }),
        ),
        // Go `teamloader.CreatorFromToolset(todo.CreateToolSet)`: the
        // constructor only reads the YAML declaration (`shared`).
        (
            "todo".to_string(),
            creator_from_toolset(|toolset| {
                let toolset = toolset.clone();
                async move { TodoToolSet::create(&toolset).map(|ts| ts as Arc<dyn ToolSet>) }
            }),
        ),
    ])
}

/// Go `toolsets.NewDefaultToolsetRegistry`: the default registry built from
/// [`default_toolset_creators`]. Distinct from
/// [`crate::registry::new_default_toolset_registry`], the loader's empty
/// fallback for `LoadOptions` that carry no registry of their own.
pub fn new_default_toolset_registry() -> Arc<dyn ToolsetRegistry> {
    new_toolset_registry(default_toolset_creators())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::latest::Toolset;
    use ruagent_configload::config::RuntimeConfig;
    use ruagent_core::Context;
    use ruagent_tools::graph::as_;

    fn toolset(r#type: &str) -> Toolset {
        Toolset {
            r#type: r#type.into(),
            ..Default::default()
        }
    }

    fn run_config(working_dir: &str) -> RuntimeConfig {
        let mut rc = RuntimeConfig::default();
        rc.working_dir = working_dir.to_string();
        rc
    }

    /// Go `registry_test.go` `TestCreateShellTool` shape against the default
    /// registry: the registered types resolve through the real creators.
    #[tokio::test]
    async fn default_registry_resolves_registered_types() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("filesystem"));
        assert!(registry.has("shell"));
        assert!(registry.has("think"));
        assert!(registry.has("todo"));
        assert!(!registry.has("mcp"));
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("filesystem"),
                ".",
                &run_config(&dir.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("filesystem toolset creates with the default registry");
        assert_eq!(ruagent_tools::named::get_name(&ts), "filesystem");
    }

    /// Go `filesystem.NewFromConfig`: the toolset roots at the runtime
    /// config's working directory (the e2e tool-call tests depend on this —
    /// the CLI process cwd is the harness tests dir).
    #[tokio::test]
    async fn filesystem_creator_roots_at_run_config_working_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = filesystem_creator()(
            &Context::background(),
            &toolset("filesystem"),
            ".",
            &run_config(&dir.path().to_string_lossy()),
            "test-agent",
        )
        .await
        .expect("creates");
        // The creator returns the bare set (no WithName wrap — that is the
        // registry's job), so the concrete type is reachable.
        let fs = as_::<FilesystemToolSet>(&ts).expect("concrete FilesystemToolSet");
        assert_eq!(fs.working_dir(), dir.path());
    }

    /// An unregistered type still fails with the registry's unknown-type
    /// error (Go `registry.go` `CreateTool`).
    #[tokio::test]
    async fn default_registry_rejects_unregistered_types() {
        let registry = new_default_toolset_registry();
        let result = registry
            .create_tool(
                &Context::background(),
                &toolset("mcp"),
                ".",
                &run_config("."),
                "test-agent",
            )
            .await;
        let err = match result {
            Err(e) => e,
            Ok(_) => panic!("mcp is not registered"),
        };
        assert!(err.to_string().contains("unknown toolset type: mcp"));
    }
}
