//! Port of docker-agent `pkg/teamloader/registry.go`.
//!
//! [`ToolsetRegistry`] manages the registration of toolset creators by
//! type; [`create_tool`](ToolsetRegistry::create_tool) wraps the created
//! toolset with its YAML name (falling back to the type), mirroring Go's
//! `tools.WithName(ts, cmp.Or(toolset.Name, toolset.Type))`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_config::latest::Toolset;
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::context::Context;
use ruagent_core::tools::ToolSet;
use ruagent_core::Result;
use ruagent_tools::named::with_name;

/// Go `ToolsetCreator`: a function that creates a toolset based on the
/// provided configuration. `config_name` identifies the agent config file
/// (e.g. "memory_agent" from "memory_agent.yaml").
///
/// Deviation: Go creators are synchronous; ruagent toolset constructors are
/// async, so the creator returns a boxed future.
pub type ToolsetCreator = Arc<
    dyn Fn(&Context, &Toolset, &str, &RuntimeConfig, &str) -> BoxFuture<'static, Result<Arc<dyn ToolSet>>>
        + Send
        + Sync,
>;

/// Go `ToolsetRegistry` interface.
#[async_trait]
pub trait ToolsetRegistry: Send + Sync {
    /// Go `CreateTool`: creates a toolset using the registered creator for
    /// the given type.
    async fn create_tool(
        &self,
        ctx: &Context,
        toolset: &Toolset,
        parent_dir: &str,
        run_config: &RuntimeConfig,
        agent_name: &str,
    ) -> Result<Arc<dyn ToolSet>>;

    /// Go `Has`: reports whether a creator is registered for
    /// `toolset_type`.
    fn has(&self, toolset_type: &str) -> bool;
}

/// Go `toolsetRegistry`: manages the registration of toolset creators by
/// type.
struct ToolsetRegistryImpl {
    creators: HashMap<String, ToolsetCreator>,
}

#[async_trait]
impl ToolsetRegistry for ToolsetRegistryImpl {
    async fn create_tool(
        &self,
        ctx: &Context,
        toolset: &Toolset,
        parent_dir: &str,
        run_config: &RuntimeConfig,
        agent_name: &str,
    ) -> Result<Arc<dyn ToolSet>> {
        let creator = self
            .creators
            .get(&toolset.r#type)
            .ok_or_else(|| anyhow::anyhow!("unknown toolset type: {}", toolset.r#type))?;
        let ts = creator(ctx, toolset, parent_dir, run_config, agent_name).await?;
        let name = if !toolset.name.is_empty() {
            toolset.name.clone()
        } else {
            toolset.r#type.clone()
        };
        Ok(with_name(ts, &name))
    }

    fn has(&self, toolset_type: &str) -> bool {
        self.creators.contains_key(toolset_type)
    }
}

/// Go `NewToolsetRegistry`: copies `creators` into a new registry.
pub fn new_toolset_registry(
    creators: HashMap<String, ToolsetCreator>,
) -> Arc<dyn ToolsetRegistry> {
    Arc::new(ToolsetRegistryImpl { creators })
}

/// Go `NewDefaultToolsetRegistry`: returns an empty registry. Applications
/// that load built-in toolsets should use the default registry built by the
/// app layer (Go: `pkg/teamloader/toolsets.NewDefaultToolsetRegistry`).
pub fn new_default_toolset_registry() -> Arc<dyn ToolsetRegistry> {
    new_toolset_registry(HashMap::new())
}

/// Go `Creator`: adapts a toolset constructor that needs neither its YAML
/// declaration nor the runtime config into a [`ToolsetCreator`]:
///
/// ```ignore
/// new_toolset_registry(HashMap::from([(
///     "think".into(),
///     creator(|| async { think::create() }),
/// )]));
/// ```
pub fn creator<F, Fut>(create: F) -> ToolsetCreator
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<dyn ToolSet>>> + Send + 'static,
{
    Arc::new(move |_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
        Box::pin(create())
    })
}

/// Go `CreatorFromToolset`: adapts a constructor that only needs the YAML
/// declaration (todo, model_picker, mcp_catalog) into a [`ToolsetCreator`].
pub fn creator_from_toolset<F, Fut>(create: F) -> ToolsetCreator
where
    F: Fn(&Toolset) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<dyn ToolSet>>> + Send + 'static,
{
    Arc::new(move |_ctx, toolset, _parent_dir, _run_config, _agent_name| {
        Box::pin(create(toolset))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockToolSet;
    use ruagent_core::tools::Tool;
    use ruagent_core::Error;
    use ruagent_platform::environment::{OsEnvProvider, Provider};
    use ruagent_tools::builtin::shell::ShellToolSet;
    use ruagent_tools::capabilities::Named;
    use ruagent_tools::graph::as_;
    use ruagent_tools::named::get_name;

    fn fake_creator() -> ToolsetCreator {
        Arc::new(|_ctx, _toolset, _parent_dir, _run_config, _agent_name| {
            Box::pin(async {
                Ok(Arc::new(MockToolSet { tools_func: None }) as Arc<dyn ToolSet>)
            })
        })
    }

    fn toolset(r#type: &str, name: &str) -> Toolset {
        Toolset {
            r#type: r#type.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    fn run_config() -> RuntimeConfig {
        RuntimeConfig::default()
    }

    // `Arc<dyn ToolSet>` is not Debug, so `unwrap_err` cannot be used.
    fn err_string(res: Result<Arc<dyn ToolSet>>) -> String {
        match res {
            Err(e) => e.to_string(),
            Ok(_) => panic!("expected an error, got a toolset"),
        }
    }

    #[tokio::test]
    async fn create_tool_unknown_type() {
        let registry = new_toolset_registry(HashMap::from([("shell".into(), fake_creator())]));
        let err = err_string(
            registry
                .create_tool(
                    &Context::background(),
                    &toolset("missing", ""),
                    ".",
                    &run_config(),
                    "test-agent",
                )
                .await,
        );
        assert_eq!(err, "unknown toolset type: missing");
    }

    #[tokio::test]
    async fn create_tool_wraps_with_name() {
        let registry = new_toolset_registry(HashMap::from([("shell".into(), fake_creator())]));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("shell", "my-shell"),
                ".",
                &run_config(),
                "test-agent",
            )
            .await
            .unwrap();
        assert_eq!(get_name(&ts), "my-shell");
        let named = as_::<dyn Named>(&ts).expect("named");
        assert_eq!(named.name(), "my-shell");
    }

    #[tokio::test]
    async fn create_tool_falls_back_to_type_as_name() {
        // Go `cmp.Or(toolset.Name, toolset.Type)`: unnamed toolsets carry
        // their type as the name.
        let registry = new_toolset_registry(HashMap::from([("shell".into(), fake_creator())]));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("shell", ""),
                ".",
                &run_config(),
                "test-agent",
            )
            .await
            .unwrap();
        assert_eq!(get_name(&ts), "shell");
    }

    #[tokio::test]
    async fn has_reports_registered_types() {
        let registry = new_toolset_registry(HashMap::from([("shell".into(), fake_creator())]));
        assert!(registry.has("shell"));
        assert!(!registry.has("mcp"));
    }

    #[tokio::test]
    async fn default_registry_is_empty() {
        let registry = new_default_toolset_registry();
        assert!(!registry.has("shell"));
        let err = err_string(
            registry
                .create_tool(
                    &Context::background(),
                    &toolset("shell", ""),
                    ".",
                    &run_config(),
                    "test-agent",
                )
                .await,
        );
        assert!(err.contains("unknown toolset type: shell"));
    }

    #[tokio::test]
    async fn creator_adapter_ignores_arguments() {
        let registry = new_toolset_registry(HashMap::from([(
            "think".into(),
            creator(|| async {
                Ok(Arc::new(MockToolSet::with_tools(vec![Tool {
                    name: "think".into(),
                    ..Default::default()
                }])) as Arc<dyn ToolSet>)
            }),
        )]));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("think", ""),
                ".",
                &run_config(),
                "agent",
            )
            .await
            .unwrap();
        let tools = ts.tools(&Context::background()).await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "think");
    }

    #[tokio::test]
    async fn creator_from_toolset_adapter_passes_declaration() {
        let registry = new_toolset_registry(HashMap::from([(
            "todo".into(),
            creator_from_toolset(|ts| {
                let marker = format!("{}:{}", ts.r#type, ts.name);
                async move {
                    Ok(Arc::new(MockToolSet::with_func(move |_| {
                        Ok(vec![Tool {
                            name: marker.clone(),
                            ..Default::default()
                        }])
                    })) as Arc<dyn ToolSet>)
                }
            }),
        )]));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("todo", "tasks"),
                ".",
                &run_config(),
                "agent",
            )
            .await
            .unwrap();
        let tools = ts.tools(&Context::background()).await.unwrap();
        assert_eq!(tools[0].name, "todo:tasks");
    }

    // ---- real shell creator (registry_test.go `TestCreateShellTool`) ----------
    // Go's `testToolsetRegistry` wires the real shell/backgroundjobs/mcp/fetch/
    // lsp creators; only shell is ported in ruagent-tools so far
    // (backgroundjobs is name-constants only, the mcp/fetch/lsp creators are
    // pending their crates), so this test covers shell and the remaining
    // Go-named real-creator tests stay D.

    /// Go `shell.Creator` (builtin/shell/creator.go:15): the YAML declaration
    /// plus the runtime config's working dir and env provider build the set.
    fn shell_creator() -> ToolsetCreator {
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

    #[tokio::test]
    async fn create_tool_shell_real_creator() {
        let registry = new_toolset_registry(HashMap::from([("shell".into(), shell_creator())]));
        let dir = tempfile::tempdir().expect("tempdir");
        let mut rc = RuntimeConfig::default();
        rc.config.working_dir = dir.path().to_string_lossy().into_owned();
        rc.env_provider_for_tests = Some(Arc::new(OsEnvProvider::new()) as Arc<dyn Provider>);
        // Go: `registry.CreateTool` → NoError + NotNil (the Arc is non-null by
        // construction); the name wrap is the same `cmp.Or(name, type)` rule.
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("shell", ""),
                ".",
                &rc,
                "test-agent",
            )
            .await
            .expect("shell toolset creates with the real creator");
        assert_eq!(get_name(&ts), "shell");
    }
}
