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
    use crate::testutil::{background_jobs_creator, mcp_creator, shell_creator, MockToolSet};
    use async_trait::async_trait;
    use ruagent_core::tools::Tool;
    use ruagent_core::Error;
    use ruagent_mcp::gateway::{RemoteSpec, ServerSpec, ServerSpecResolver};
    use ruagent_platform::environment::{OsEnvProvider, Provider};
    use ruagent_tools::capabilities::Named;
    use ruagent_tools::graph::as_;
    use ruagent_tools::named::{describe_toolset, get_name};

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

    // ---- real creators (registry_test.go `TestCreateShellTool`,
    //      `TestCreateBackgroundJobsTool`, `TestCreateMCPTool_*`) -----------
    // Go's `testToolsetRegistry` wires the real shell/backgroundjobs/mcp/fetch/
    // lsp creators. shell, background_jobs and mcp are wired for real here
    // (`ruagent-mcp`'s creator API has stabilised — `testutil::mcp_creator`
    // wraps `creator::create_tool_set`; shell and background_jobs wrap
    // `ShellToolSet::create` / `BackgroundJobsToolSet::create`, shared with the
    // loader's readonly tests); fetch/lsp are name-constants only in
    // `ruagent-tools`, so the Go-named tests needing those creators stay
    // blocked (ledger rows) and registry semantics stay covered by the
    // fake-creator tests above.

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

    /// Go `TestCreateBackgroundJobsTool` (registry_test.go:61): the YAML
    /// declaration plus the runtime config create the real toolset. Beyond
    /// Go's NoError + NotNil: the five Go tool names come out of it.
    #[tokio::test]
    async fn create_tool_background_jobs_real_creator() {
        let registry = new_toolset_registry(HashMap::from([(
            "background_jobs".into(),
            background_jobs_creator(),
        )]));
        let dir = tempfile::tempdir().expect("tempdir");
        let rc = os_env_run_config(dir.path().to_str().expect("utf8 path"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("background_jobs", ""),
                ".",
                &rc,
                "test-agent",
            )
            .await
            .expect("background_jobs toolset creates with the real creator");
        assert_eq!(get_name(&ts), "background_jobs");

        let mut names: Vec<String> = ts
            .tools(&Context::background())
            .await
            .expect("lists tools")
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "list_background_jobs",
                "run_background_job",
                "stop_background_job",
                "view_background_job",
                "wait_background_job"
            ]
        );
    }

    // ---- real MCP creators (registry_test.go `TestCreateMCPTool_*`) --------
    // Deviations from the Go tests (all seven rows):
    // - Go's `t.Setenv("DOCKER_AGENT_TOOLS_DIR", …)` / `DOCKER_AGENT_AUTO_INSTALL`
    //   toolinstall knobs have no counterpart — ruagent-mcp wires no
    //   auto-install (creator.rs header), so `version` is inert; the values
    //   are kept for YAML-shape fidelity.
    // - Go's `catalogContext(t)` (a static gateway loader carried in the
    //   context) becomes the adapter's explicit `CreateOpts.gateway`
    //   (`testutil::mcp_creator`).
    // - No subprocess is ever spawned and no network is contacted: the stdio
    //   and remote clients are lazy, and creation only resolves the catalog.

    /// Go `testCatalog` (main_test.go:18): seeds a fake MCP catalog so
    /// ref-based toolsets resolve without a live network call.
    struct TestCatalog;

    #[async_trait]
    impl ServerSpecResolver for TestCatalog {
        async fn server_spec(&self, _: &Context, name: &str) -> Result<ServerSpec> {
            match name {
                "local-server" => Ok(ServerSpec {
                    kind: "server".into(),
                    ..Default::default()
                }),
                "remote-server" => Ok(ServerSpec {
                    kind: "remote".into(),
                    remote: RemoteSpec {
                        url: "https://mcp.example.com/sse".into(),
                        transport_type: "sse".into(),
                    },
                    ..Default::default()
                }),
                other => Err(Error::Other(anyhow::anyhow!(
                    "unknown catalog server: {other}"
                ))),
            }
        }
    }

    /// Go `config.RuntimeConfig{Config: config.Config{WorkingDir: …},
    /// EnvProviderForTests: environment.NewOsEnvProvider()}`
    /// (registry_test.go:51).
    fn os_env_run_config(working_dir: &str) -> RuntimeConfig {
        let mut rc = RuntimeConfig::default();
        rc.config.working_dir = working_dir.to_string();
        rc.env_provider_for_tests = Some(Arc::new(OsEnvProvider::new()) as Arc<dyn Provider>);
        rc
    }

    /// Go `testToolsetRegistry()` limited to the `mcp` entry.
    fn mcp_registry(gateway: Option<Arc<dyn ServerSpecResolver>>) -> Arc<dyn ToolsetRegistry> {
        new_toolset_registry(HashMap::from([("mcp".into(), mcp_creator(gateway))]))
    }

    /// Go `TestCreateMCPTool_CommandNotFound_CreatesToolsetAnyway`
    /// (registry_test.go:79): a command that resolves to nothing still
    /// creates a toolset — the stdio client spawns lazily.
    #[tokio::test]
    async fn create_mcp_tool_command_not_found_creates_toolset_anyway() {
        let toolset = Toolset {
            r#type: "mcp".into(),
            // Go: fail auto-install without a registry request; inert in
            // ruagent (no auto-install wired).
            version: "invalid-ref".into(),
            command: "./bin/nonexistent-mcp-server".into(),
            ..Default::default()
        };
        let registry = mcp_registry(None);
        let dir = tempfile::tempdir().expect("tempdir");
        // Go: NoError + NotNil; the describe pins the identity.
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &os_env_run_config(&dir.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("creates the toolset anyway");
        assert_eq!(
            describe_toolset(&ts),
            "mcp(stdio cmd=./bin/nonexistent-mcp-server)"
        );
    }

    /// Go `TestCreateMCPTool_BareCommandNotFound_CreatesToolsetAnyway`
    /// (registry_test.go:102): a bare (non-relative) command that resolves
    /// to nothing behaves the same.
    #[tokio::test]
    async fn create_mcp_tool_bare_command_not_found_creates_toolset_anyway() {
        let toolset = Toolset {
            r#type: "mcp".into(),
            version: "invalid-ref".into(),
            command: "some-nonexistent-mcp-binary".into(),
            ..Default::default()
        };
        let registry = mcp_registry(None);
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &os_env_run_config(&dir.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("creates the toolset anyway");
        assert_eq!(
            describe_toolset(&ts),
            "mcp(stdio cmd=some-nonexistent-mcp-binary)"
        );
    }

    /// Go `TestCreateMCPTool_WorkingDir_ReachesSubprocess`
    /// (registry_test.go:126): working_dir is wired all the way through
    /// createMCPTool to the underlying stdio command (N5).
    #[tokio::test]
    async fn create_mcp_tool_working_dir_reaches_subprocess() {
        // Create a real temporary directory so the existence check passes.
        let custom = tempfile::tempdir().expect("tempdir");
        let agent = tempfile::tempdir().expect("tempdir");
        let custom_dir = custom.path().to_string_lossy().into_owned();
        let toolset = Toolset {
            r#type: "mcp".into(),
            version: "false".into(), // this test only inspects the working directory
            command: "some-nonexistent-mcp-binary".into(),
            working_dir: custom_dir.clone(),
            ..Default::default()
        };
        let registry = mcp_registry(None);
        let raw = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &os_env_run_config(&agent.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("creates");
        // Go: `tools.As[*mcptool.Toolset]`; the concrete type rides the
        // `provide(Self)` cap through the WithName wrapper.
        let ts = as_::<ruagent_mcp::Toolset>(&raw).expect("expected mcp Toolset");
        assert_eq!(ts.working_dir(), custom_dir);
    }

    /// Go `TestCreateMCPTool_RelativeWorkingDir_ResolvedAgainstAgentDir`
    /// (registry_test.go:158): a relative working_dir is resolved against
    /// the agent's working directory.
    #[tokio::test]
    async fn create_mcp_tool_relative_working_dir_resolved_against_agent_dir() {
        let agent = tempfile::tempdir().expect("tempdir");
        // Create the subdirectory so the existence check passes.
        let sub_dir = agent.path().join("tools").join("mcp");
        std::fs::create_dir_all(&sub_dir).expect("mkdir tools/mcp");
        let toolset = Toolset {
            r#type: "mcp".into(),
            version: "false".into(), // this test only inspects the working directory
            command: "some-nonexistent-mcp-binary".into(),
            working_dir: "tools/mcp".into(),
            ..Default::default()
        };
        let registry = mcp_registry(None);
        let raw = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &os_env_run_config(&agent.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("creates");
        let ts = as_::<ruagent_mcp::Toolset>(&raw).expect("expected mcp Toolset");
        assert_eq!(ts.working_dir(), sub_dir.to_string_lossy());
    }

    /// Go `TestCreateMCPTool_NonexistentWorkingDir_ReturnsError`
    /// (registry_test.go:190): a non-existent working_dir surfaces a clear
    /// error at tool-creation time (S1).
    #[tokio::test]
    async fn create_mcp_tool_nonexistent_working_dir_returns_error() {
        // Use a path that is guaranteed not to exist by creating a tempdir
        // and appending a non-existent subdir (avoids flakes on hosts where
        // a hard-coded path might coincidentally exist).
        let parent = tempfile::tempdir().expect("tempdir");
        let missing = parent.path().join("missing");
        let toolset = Toolset {
            r#type: "mcp".into(),
            command: "some-nonexistent-mcp-binary".into(),
            working_dir: missing.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let registry = mcp_registry(None);
        let dir = tempfile::tempdir().expect("tempdir");
        let err = err_string(
            registry
                .create_tool(
                    &Context::background(),
                    &toolset,
                    ".",
                    &os_env_run_config(&dir.path().to_string_lossy()),
                    "test-agent",
                )
                .await,
        );
        assert!(err.contains("working_dir"), "{err}");
        assert!(err.contains("does not exist"), "{err}");
    }

    /// Go `TestCreateMCPTool_RefRemote_WorkingDir_ReturnsError`
    /// (registry_test.go:249): when a ref-based MCP resolves to a remote
    /// server at runtime, setting working_dir returns a clear error rather
    /// than silently discarding the field.
    #[tokio::test]
    async fn create_mcp_tool_ref_remote_working_dir_returns_error() {
        // Go: `catalogContext(t)` — the "docker:remote-server" ref is seeded
        // as type "remote" in the test catalog.
        let registry = mcp_registry(Some(Arc::new(TestCatalog) as Arc<dyn ServerSpecResolver>));
        let toolset = Toolset {
            r#type: "mcp".into(),
            r#ref: "docker:remote-server".into(),
            working_dir: "./workspace".into(),
            ..Default::default()
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let err = err_string(
            registry
                .create_tool(
                    &Context::background(),
                    &toolset,
                    ".",
                    &os_env_run_config(&dir.path().to_string_lossy()),
                    "test-agent",
                )
                .await,
        );
        assert!(err.contains("working_dir is not supported"), "{err}");
        assert!(err.contains("remote server"), "{err}");
    }

    /// Go `TestCreateMCPTool_RefRemote_NoWorkingDir_Succeeds`
    /// (registry_test.go:273): a ref-based MCP that resolves to a remote
    /// server still works fine when working_dir is not set (the common
    /// case — regression guard).
    #[tokio::test]
    async fn create_mcp_tool_ref_remote_no_working_dir_succeeds() {
        let registry = mcp_registry(Some(Arc::new(TestCatalog) as Arc<dyn ServerSpecResolver>));
        let toolset = Toolset {
            r#type: "mcp".into(),
            r#ref: "docker:remote-server".into(),
            ..Default::default()
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &os_env_run_config(&dir.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("remote ref toolset creates");
        // Go asserts NotNil; the describe pins the identity — the remote
        // client is lazy, so no network is contacted at creation.
        assert_eq!(
            describe_toolset(&ts),
            "mcp(remote host=mcp.example.com transport=sse)"
        );
    }
}
