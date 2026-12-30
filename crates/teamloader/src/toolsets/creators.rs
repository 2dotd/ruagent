//! Port of `pkg/teamloader/toolsets/toolsets.go`: the default toolset
//! creators and the registry built from them.
//!
//! Staged deviation: Go's [`default_toolset_creators`] maps ~30 toolset
//! types; `ruagent-tools` carries real implementations for `shell`,
//! `filesystem`, `think`, `todo` (ported alongside this registry) plus
//! `calculator`, `environment`, `random`, `plan`, `user_prompt`, `memory`,
//! `scheduler`, `tasks`, `webhook`, `fetch`, `api`, `file`, `model_picker`,
//! `openapi`, `background_agents`, and `a2a` — the rest of the catalog is
//! name-constants only or blocked on unported infrastructure (see
//! `docs/port/teamloader.md`), so this registry registers those twenty plus
//! `mcp_catalog`. An agent YAML declaring any other type still gets the
//! loader's skip-with-warning, as before this port.
//!
//! `mcp` is deliberately absent even though `ruagent-mcp` has a real
//! creator: that creator needs app-layer `CreateOpts` (working dir, env
//! provider, `docker:` gateway resolver), so its production wiring lands
//! with the app layer, not here. `mcp_catalog` only reads the YAML
//! declaration, so it is registered here (Go toolsets.go:61).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::ToolSet;
use ruagent_core::Error;
use ruagent_mcp::creator::CreateOpts as McpCreateOpts;
use ruagent_mcp::gateway::{RemoteSpec, Secret as McpSecret, ServerSpec, ServerSpecResolver};
use ruagent_tools::a2a::{A2aToolset, HeaderExpander as A2aHeaderExpander};
use ruagent_tools::builtin::agent::AgentToolSet;
use ruagent_tools::builtin::api::{ApiExpander, ApiToolSet};
use ruagent_tools::builtin::backgroundjobs::BackgroundJobsToolSet;
use ruagent_tools::builtin::calculator::CalculatorToolSet;
use ruagent_tools::builtin::datetime::DatetimeToolSet;
use ruagent_tools::builtin::environment::EnvironmentToolSet;
use ruagent_tools::builtin::fetch::{FetchToolSet, HeaderExpander as FetchHeaderExpander};
use ruagent_tools::builtin::file::FileToolSet;
use ruagent_tools::builtin::filesystem::FilesystemToolSet;
use ruagent_tools::builtin::git::GitToolSet;
use ruagent_tools::builtin::lsp::LspToolSet;
use ruagent_tools::builtin::memory;
use ruagent_tools::builtin::modelpicker::ModelPickerToolSet;
use ruagent_tools::builtin::openapi::{HeaderExpander, OpenApiToolSet};
use ruagent_tools::builtin::openurl::{OpenUrlToolSet, UrlExpander};
use ruagent_tools::builtin::plan;
use ruagent_tools::builtin::random::RandomToolSet;
use ruagent_tools::builtin::scheduler::SchedulerToolSet;
use ruagent_tools::builtin::sessioncontext::SessionContextToolSet;
use ruagent_tools::builtin::shell::{ScriptToolSet, ShellToolSet};
use ruagent_tools::builtin::tasks::TasksToolSet;
use ruagent_tools::builtin::think::ThinkToolSet;
use ruagent_tools::builtin::todo::TodoToolSet;
use ruagent_tools::builtin::userprompt::UserPromptToolSet;
use ruagent_tools::builtin::webhook::{TemplateExpander, WebhookToolSet};

use crate::expander::{EnvExpander, Expander};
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

/// Go `shell.ScriptCreator` (builtin/shell/creator.go:21): fixed shell
/// commands exposed as tools.
pub fn script_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            match ScriptToolSet::create(&ctx, &toolset, &working_dir, env.as_ref()).await {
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

/// Go `teamloader.Creator(agenttool.CreateToolSet)` (toolsets.go:50): the
/// constructor reads nothing from the declaration or runtime config; the
/// tools carry runtime-handler names the dispatcher owns.
pub fn background_agents_creator() -> ToolsetCreator {
    creator(|| async { AgentToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `teamloader.Creator(calculator.CreateToolSet)`: the constructor reads
/// nothing from the declaration or runtime config.
pub fn calculator_creator() -> ToolsetCreator {
    creator(|| async { CalculatorToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `teamloader.Creator(environment.CreateToolSet)`: the constructor reads
/// nothing from the declaration or runtime config.
pub fn environment_creator() -> ToolsetCreator {
    creator(|| async { EnvironmentToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `teamloader.Creator(random.CreateToolSet)`.
pub fn random_creator() -> ToolsetCreator {
    creator(|| async { RandomToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `teamloader.Creator(scheduler.CreateToolSet)`: the constructor reads
/// nothing from the declaration or runtime config. The set is a
/// [`ruagent_tools::capabilities::Runnable`]; the runtime that owns the
/// session spawns it, exactly as Go's `tools.NewStartable`/run loop does.
pub fn scheduler_creator() -> ToolsetCreator {
    creator(|| async { SchedulerToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `plan.Creator` (builtin/plan/creator.go:17): binds file imports and
/// exports to the runtime config's working directory while sharing plans and
/// change notifications with every other agent in the process.
pub fn plan_creator() -> ToolsetCreator {
    Arc::new(|_ctx, _toolset, _parent_dir, run_config, _agent_name| {
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            plan::workspace_tool_set(&working_dir)
                .map_err(|e| Error::Other(anyhow::anyhow!("resolving plan working directory: {e}")))
        })
    })
}

/// Go `memory.Creator` (builtin/memory/creator.go): resolves the database
/// path from the YAML declaration (or a per-config default under the data
/// directory) and opens the SQLite-backed memory toolset. The YAML `path`
/// and the runtime working dir feed `toolsetpath::resolve`.
pub fn memory_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, parent_dir, run_config, agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let parent_dir = parent_dir.to_string();
        let working_dir = run_config.working_dir.clone();
        let agent_name = agent_name.to_string();
        Box::pin(async move {
            memory::create_tool_set(&toolset, &parent_dir, &working_dir, &agent_name)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `webhook.CreateToolSet` builds a `js.NewJsExpander(envProvider)` from
/// the runtime config inside the constructor; the JavaScript engine is not
/// ported, so the webhook creator adapts the engine-less [`EnvExpander`] to
/// the toolset's [`TemplateExpander`] — the same deviation the loader's
/// `WithExpander` documents.
struct WebhookExpander(EnvExpander);

#[async_trait]
impl TemplateExpander for WebhookExpander {
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        self.0.expand(ctx, text, values).await
    }

    /// Go `js.Expander.ExpandMap` binds env (and tools) to a VM and expands
    /// every value; [`Expander`] has no map form, so the adapter expands
    /// value-by-value with no bound names — the same resolution result for
    /// `${env.NAME}` references.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut out = HashMap::with_capacity(values.len());
        for (k, v) in values {
            out.insert(k.clone(), self.0.expand(ctx, v, &HashMap::new()).await);
        }
        out
    }
}

/// Go `teamloader.Creator(webhook.CreateToolSet)` (toolsets.go:77): the
/// declaration's `webhook_config` plus the runtime config's env provider
/// build the set.
pub fn webhook_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander = Arc::new(WebhookExpander(EnvExpander::new(env)));
            WebhookToolSet::create_tool_set(&toolset, expander)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `fetch.CreateToolSet` builds a `js.NewJsExpander(envProvider)` from
/// the runtime config inside the constructor; the JavaScript engine is not
/// ported, so the fetch creator adapts the engine-less [`EnvExpander`] to
/// the toolset's [`FetchHeaderExpander`] — the same deviation the loader's
/// `WithExpander` documents.
struct FetchExpander(EnvExpander);

#[async_trait]
impl FetchHeaderExpander for FetchExpander {
    /// Go `js.Expander.ExpandMap` binds env (and tools) to a VM and expands
    /// every value; [`Expander`] has no map form, so the adapter expands
    /// value-by-value with no bound names — the same resolution result for
    /// `${env.NAME}` references.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        let mut out = HashMap::with_capacity(values.len());
        for (k, v) in values {
            out.insert(k.clone(), self.0.expand(ctx, v, &HashMap::new()).await);
        }
        out
    }
}

/// Go `fetch.Creator` (builtin/fetch/creator.go:17), registered at
/// toolsets.go:55: the declaration's domains/headers plus the runtime
/// config's env provider build the set.
pub fn fetch_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander = Arc::new(FetchExpander(EnvExpander::new(env)));
            FetchToolSet::create_tool_set(&toolset, expander)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `api.CreateToolSet` builds a `js.NewJsExpander(envProvider)` from
/// the runtime config inside the constructor and injects
/// `upstream.ResolveHeaders`; neither the JavaScript engine nor the
/// upstream header plumbing is ported, so the api creator adapts the
/// engine-less [`EnvExpander`] to the toolset's [`ApiExpander`] — the same
/// deviation the fetch creator documents.
struct ApiExpanderAdapter(EnvExpander);

#[async_trait]
impl ApiExpander for ApiExpanderAdapter {
    /// Go `js.Expander.Expand`.
    async fn expand(
        &self,
        ctx: &Context,
        text: &str,
        values: &std::collections::HashMap<String, String>,
    ) -> String {
        self.0.expand(ctx, text, values).await
    }

    /// Go `js.Expander.ExpandMap` binds env (and tools) to a VM and expands
    /// every value; [`Expander`] has no map form, so the adapter expands
    /// value-by-value with no bound names — the same resolution result for
    /// `${env.NAME}` references.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &std::collections::HashMap<String, String>,
    ) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::with_capacity(values.len());
        for (k, v) in values {
            out.insert(
                k.clone(),
                self.0
                    .expand(ctx, v, &std::collections::HashMap::new())
                    .await,
            );
        }
        out
    }
}

/// Go `api.Creator` (toolsets.go:49): the declaration's `api_config` plus
/// the runtime config's env provider build the set.
pub fn api_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander = Arc::new(ApiExpanderAdapter(EnvExpander::new(env)));
            ApiToolSet::create_tool_set(&toolset, expander)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `openapi.CreateToolSet` builds a `js.NewJsExpander(runConfig.EnvProvider)`
/// inside the constructor and expands the spec URL plus header templates
/// through it; the JavaScript engine is not ported, so the openapi creator
/// adapts the engine-less [`EnvExpander`] to the toolset's [`HeaderExpander`]
/// — the same deviation the fetch creator documents.
struct OpenApiExpanderAdapter(EnvExpander);

#[async_trait]
impl HeaderExpander for OpenApiExpanderAdapter {
    /// Go `js.Expander.Expand`.
    async fn expand(
        &self,
        ctx: &Context,
        text: &str,
        values: &std::collections::HashMap<String, String>,
    ) -> String {
        self.0.expand(ctx, text, values).await
    }

    /// Go `js.Expander.ExpandMap` binds env (and tools) to a VM and expands
    /// every value; [`Expander`] has no map form, so the adapter expands
    /// value-by-value with no bound names — the same resolution result for
    /// `${env.NAME}` references.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: &std::collections::HashMap<String, String>,
    ) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::with_capacity(values.len());
        for (k, v) in values {
            out.insert(
                k.clone(),
                self.0
                    .expand(ctx, v, &std::collections::HashMap::new())
                    .await,
            );
        }
        out
    }
}

/// Go `openapi.Creator` (registered as `openapi`, toolsets.go:65): the
/// declaration's `url`/`headers` plus the runtime config's env provider
/// build the set; the spec fetch itself happens lazily at `tools()` time,
/// so creation never touches the network.
pub fn openapi_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander = Arc::new(OpenApiExpanderAdapter(EnvExpander::new(env)));
            OpenApiToolSet::create_tool_set(&ctx, &toolset, expander)
                .await
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `a2a.CreateToolSet` builds a `js.NewJsExpander(runConfig.EnvProvider)`;
/// the JavaScript engine is not ported, so the a2a creator adapts the
/// engine-less [`EnvExpander`], as the openapi creator does.
struct A2aExpanderAdapter(EnvExpander);

#[async_trait]
impl A2aHeaderExpander for A2aExpanderAdapter {
    /// Go `js.Expander.ExpandMap`: nil stays nil; each value is expanded.
    async fn expand_map(
        &self,
        ctx: &Context,
        values: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Option<std::collections::BTreeMap<String, String>> {
        let values = values?;
        let mut out = std::collections::BTreeMap::new();
        for (k, v) in values {
            out.insert(
                k.clone(),
                self.0
                    .expand(ctx, v, &std::collections::HashMap::new())
                    .await,
            );
        }
        Some(out)
    }
}

/// Go `a2a.Creator` (registered as `a2a`, toolsets.go): the declaration's
/// `name`/`url`/`headers`/`timeout`/`allow_private_ips` plus the runtime
/// config's env provider build the set; the card is fetched at start.
pub fn a2a_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander = Arc::new(A2aExpanderAdapter(EnvExpander::new(env)));
            Ok(A2aToolset::create_tool_set(&toolset, expander) as Arc<dyn ToolSet>)
        })
    })
}

/// Go `file.CreateToolSet` (registered as `file`, toolsets.go:56): builds
/// the filesystem set from the declaration rooted at the runtime config's
/// working directory, then wraps it in the single-file view.
pub fn file_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            match FileToolSet::create_tool_set(&toolset, &working_dir) {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

/// Go `tasks.Creator` (builtin/tasks/creator.go:16): resolves the store
/// path from the YAML declaration (default `tasks.json`) through
/// `toolsetpath::resolve` and creates the storage directory, mirroring
/// [`memory_creator`]'s path handling.
pub fn tasks_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, parent_dir, run_config, _agent_name| {
        // The boxed future is 'static, so it owns clones of the borrowed
        // inputs instead of referencing them.
        let toolset = toolset.clone();
        let parent_dir = parent_dir.to_string();
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            TasksToolSet::create_tool_set(&toolset, &parent_dir, &working_dir)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `mcp_catalog` creator (`toolsets.go:61`):
/// `teamloader.CreatorFromToolset(mcpcatalog.CreateToolSet)` — the
/// constructor only reads the YAML declaration (`allowed_servers` /
/// `blocked_servers`), so the declaration is everything it needs.
pub fn mcp_catalog_creator() -> ToolsetCreator {
    creator_from_toolset(|toolset| {
        // The boxed future is 'static, so it owns a clone of the
        // borrowed declaration.
        let toolset = toolset.clone();
        async move { ruagent_mcp::mcpcatalog::create_tool_set(&toolset) }
    })
}

/// Go `teamloader.Creator(datetime.CreateToolSet)`: reads nothing from the
/// declaration or runtime config.
pub fn datetime_creator() -> ToolsetCreator {
    creator(|| async { DatetimeToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `teamloader.Creator(sessioncontext.CreateToolSet)`: the tools carry
/// runtime-handler names the dispatcher owns.
pub fn session_context_creator() -> ToolsetCreator {
    creator(|| async { SessionContextToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) })
}

/// Go `git.Creator` (builtin/git/creator.go:15): rooted at the runtime
/// config's working dir, else the process working dir.
pub fn git_creator() -> ToolsetCreator {
    Arc::new(|_ctx, _toolset, _parent_dir, run_config, _agent_name| {
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            GitToolSet::create(&working_dir)
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `openurl.CreateToolSet` builds a `js.NewJsExpander(envProvider)`; the
/// JavaScript engine is not ported, so the engine-less [`EnvExpander`] is
/// adapted like the fetch/webhook creators do.
struct OpenUrlExpander(EnvExpander);

#[async_trait]
impl UrlExpander for OpenUrlExpander {
    async fn expand(&self, ctx: &Context, text: &str, values: &HashMap<String, String>) -> String {
        self.0.expand(ctx, text, values).await
    }
}

/// Go `openurl.Creator` (builtin/openurl/creator.go:15).
pub fn open_url_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        let toolset = toolset.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            let expander: Arc<dyn UrlExpander> = Arc::new(OpenUrlExpander(EnvExpander::new(env)));
            OpenUrlToolSet::create(&toolset, Some(expander))
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `backgroundjobs.Creator`: host env plus the expanded toolset env,
/// rooted at the runtime config's working dir; `recall` opts in.
pub fn background_jobs_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            BackgroundJobsToolSet::create(&ctx, &toolset, &working_dir, env.as_ref())
                .await
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `lsp.Creator` (builtin/lsp/creator.go:15): resolves (and if needed
/// installs) the server command, layers env and checks the working dir.
pub fn lsp_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        let env = run_config.env_provider();
        Box::pin(async move {
            LspToolSet::create(&ctx, &toolset, &working_dir, env.as_ref())
                .await
                .map(|ts| ts as Arc<dyn ToolSet>)
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `rag.Creator` (builtin/rag/creator.go): the RAG crate takes its own
/// view of the runtime config, built from the loader's.
pub fn rag_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, parent_dir, run_config, agent_name| {
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let parent_dir = parent_dir.to_string();
        let agent_name = agent_name.to_string();
        let rag_config = Arc::new(ruagent_rag::seams::RuntimeConfig::from_configload(
            run_config,
        ));
        Box::pin(async move {
            ruagent_rag::tools::creator(&ctx, &toolset, &parent_dir, &rag_config, &agent_name).await
        })
    })
}

/// Bridges `ruagent-platform-ext`'s Docker MCP catalog (Go `gateway.ServerSpec`)
/// to the MCP creator's resolver seam.
struct CatalogSpecResolver;

#[async_trait]
impl ServerSpecResolver for CatalogSpecResolver {
    async fn server_spec(&self, ctx: &Context, name: &str) -> ruagent_core::Result<ServerSpec> {
        let server = ruagent_platform_ext::gateway::server_spec(ctx, name)
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))?;
        Ok(ServerSpec {
            kind: server.kind,
            remote: RemoteSpec {
                url: server.remote.url,
                transport_type: server.remote.transport_type,
            },
            secrets: server
                .secrets
                .into_iter()
                .map(|s| McpSecret {
                    name: s.name,
                    env: s.env,
                    example: s.example,
                })
                .collect(),
        })
    }
}

/// Go `mcp.Creator` (tools/mcp/creator.go:15): stdio, remote and `docker:`
/// catalog refs, with the runtime config's working dir and env provider.
/// Not part of [`default_toolset_creators`] (see the module docs); the full
/// Go registry is [`crate::defaults::default_toolset_registry`].
pub fn mcp_creator() -> ToolsetCreator {
    Arc::new(|ctx, toolset, _parent_dir, run_config, _agent_name| {
        let ctx = ctx.clone();
        let toolset = toolset.clone();
        let opts = McpCreateOpts {
            working_dir: run_config.working_dir.clone(),
            env: run_config.env_provider(),
            gateway: Some(Arc::new(CatalogSpecResolver) as Arc<dyn ServerSpecResolver>),
        };
        Box::pin(async move {
            ruagent_mcp::creator::create_tool_set(&ctx, &toolset, &opts)
                .await
                .map_err(|e| Error::Other(anyhow::anyhow!(e)))
        })
    })
}

/// Go `DefaultToolsetCreators`: maps every built-in toolset type to its
/// creator. Callers may copy and trim it before building a registry. See the
/// module docs for the staged subset.
pub fn default_toolset_creators() -> HashMap<String, ToolsetCreator> {
    HashMap::from([
        // Go `a2a.Creator`.
        ("a2a".to_string(), a2a_creator()),
        ("api".to_string(), api_creator()),
        // Go `teamloader.Creator(agenttool.CreateToolSet)`.
        ("background_agents".to_string(), background_agents_creator()),
        ("background_jobs".to_string(), background_jobs_creator()),
        ("calculator".to_string(), calculator_creator()),
        ("datetime".to_string(), datetime_creator()),
        ("environment".to_string(), environment_creator()),
        // Go `teamloader.Creator(fetch.CreateToolSet)`.
        ("fetch".to_string(), fetch_creator()),
        ("file".to_string(), file_creator()),
        ("filesystem".to_string(), filesystem_creator()),
        ("git".to_string(), git_creator()),
        ("lsp".to_string(), lsp_creator()),
        // Go `teamloader.CreatorFromToolset(mcpcatalog.CreateToolSet)`.
        ("mcp_catalog".to_string(), mcp_catalog_creator()),
        ("memory".to_string(), memory_creator()),
        ("open_url".to_string(), open_url_creator()),
        // Go `openapi.Creator` (toolsets.go:65).
        ("openapi".to_string(), openapi_creator()),
        ("plan".to_string(), plan_creator()),
        ("rag".to_string(), rag_creator()),
        ("random".to_string(), random_creator()),
        ("script".to_string(), script_creator()),
        ("shell".to_string(), shell_creator()),
        ("scheduler".to_string(), scheduler_creator()),
        ("session_context".to_string(), session_context_creator()),
        // Go `teamloader.Creator(tasks.Creator)`.
        ("tasks".to_string(), tasks_creator()),
        // Go `teamloader.Creator(userprompt.CreateToolSet)`: the elicitation
        // handler is injected by the UI layer (Go: the TUI, unported), so an
        // unwired set answers with the availability error until then.
        (
            "user_prompt".to_string(),
            creator(|| async { UserPromptToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) }),
        ),
        // Go `teamloader.Creator(think.CreateToolSet)`.
        (
            "think".to_string(),
            creator(|| async { ThinkToolSet::create().map(|ts| ts as Arc<dyn ToolSet>) }),
        ),
        // Go `teamloader.CreatorFromToolset(modelpicker.CreateToolSet)`
        // (toolsets.go:63, registered as `model_picker`): the constructor
        // only reads the YAML declaration (`models`), and the tools carry
        // runtime-handler names the dispatcher owns.
        (
            "model_picker".to_string(),
            creator_from_toolset(|toolset| {
                let toolset = toolset.clone();
                async move {
                    ModelPickerToolSet::create_tool_set(&toolset)
                        .map(|ts| ts as Arc<dyn ToolSet>)
                        .map_err(|e| Error::Other(anyhow::anyhow!(e)))
                }
            }),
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
        // Go `teamloader.Creator(webhook.CreateToolSet)`.
        ("webhook".to_string(), webhook_creator()),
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
        assert!(registry.has("a2a"));
        assert!(registry.has("background_agents"));
        assert!(registry.has("calculator"));
        assert!(registry.has("environment"));
        assert!(registry.has("fetch"));
        assert!(registry.has("filesystem"));
        assert!(registry.has("mcp_catalog"));
        assert!(registry.has("memory"));
        assert!(registry.has("plan"));
        assert!(registry.has("random"));
        assert!(registry.has("scheduler"));
        assert!(registry.has("script"));
        assert!(registry.has("shell"));
        assert!(registry.has("think"));
        assert!(registry.has("todo"));
        assert!(registry.has("user_prompt"));
        assert!(registry.has("webhook"));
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

    /// The `mcp_catalog` creator through the default registry (Go has no
    /// registry test for it; this is the wiring smoke test): the created
    /// set exposes the discover/activate meta-tools, with disable and
    /// reset_auth still hidden until a server is enabled.
    #[tokio::test]
    async fn default_registry_creates_mcp_catalog() {
        let registry = new_default_toolset_registry();
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("mcp_catalog"),
                ".",
                &run_config(&dir.path().to_string_lossy()),
                "test-agent",
            )
            .await
            .expect("mcp_catalog toolset creates with the default registry");

        let tools = ts
            .tools(&Context::background())
            .await
            .expect("mcp_catalog tools");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&ruagent_mcp::mcpcatalog::TOOL_NAME_SEARCH));
        assert!(names.contains(&ruagent_mcp::mcpcatalog::TOOL_NAME_LIST));
        assert!(names.contains(&ruagent_mcp::mcpcatalog::TOOL_NAME_ENABLE));
        assert!(
            !names.contains(&ruagent_mcp::mcpcatalog::TOOL_NAME_DISABLE),
            "disable stays hidden until a server is enabled"
        );
        assert!(
            !names.contains(&ruagent_mcp::mcpcatalog::TOOL_NAME_RESET_AUTH),
            "reset_auth stays hidden until a server is enabled"
        );
    }

    /// Go `scheduler_test.go` `TestToolSetImplementsInterfaces` through the
    /// registry: the creator yields the three scheduler tools and the set is
    /// Runnable (the runtime owns the run loop).
    #[tokio::test]
    async fn scheduler_creator_yields_runnable_toolset() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("scheduler"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("scheduler"),
                ".",
                &run_config("."),
                "test-agent",
            )
            .await
            .expect("scheduler toolset creates with the default registry");
        assert_eq!(ruagent_tools::named::get_name(&ts), "scheduler");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Runnable>(&ts).is_some()
        );

        let all_tools = ts.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = all_tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            ["create_schedule", "list_schedules", "cancel_schedule"]
        );
    }

    /// Port addition (Go's `registry_test.go` has no webhook-specific case):
    /// the creator yields the `send_webhook` tool and the set is Startable +
    /// Instructable, which the runtime wires through `provide`.
    #[tokio::test]
    async fn webhook_creator_yields_startable_toolset() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("webhook"));
        let toolset = Toolset {
            r#type: "webhook".into(),
            webhook_config: ruagent_config::latest::WebhookToolConfig {
                url: "https://example.com/hook".into(),
                provider: "slack".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset,
                ".",
                &run_config("."),
                "test-agent",
            )
            .await
            .expect("webhook toolset creates with the default registry");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Startable>(&ts).is_some()
        );
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Instructable>(&ts)
                .is_some()
        );

        let all_tools = ts.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = all_tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["send_webhook"]);
    }

    /// Port addition (Go's `registry_test.go` has no fetch-specific case):
    /// the creator yields the `fetch` tool and the set is Instructable but
    /// not Startable (Go `TestFetchTool_StartStop`).
    #[tokio::test]
    async fn fetch_creator_yields_instructable_toolset() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("fetch"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("fetch"),
                ".",
                &run_config("."),
                "test-agent",
            )
            .await
            .expect("fetch toolset creates with the default registry");
        assert_eq!(ruagent_tools::named::get_name(&ts), "fetch");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Instructable>(&ts)
                .is_some()
        );
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Startable>(&ts).is_none()
        );

        let all_tools = ts.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = all_tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["fetch"]);
    }

    /// Port addition (Go's `registry_test.go` has no tasks-specific case):
    /// the creator yields the eight task tools in Go's `Tools()` order and
    /// the set is Instructable but not Startable. Go's tasks `ToolSet` has
    /// no `Name` method, so no name assertion here. The store file is only
    /// written on the first mutation, so nothing appears in the working dir
    /// yet.
    #[tokio::test]
    async fn tasks_creator_yields_instructable_toolset() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("tasks"));
        let dir = tempfile::tempdir().unwrap();
        let working_dir = dir.path().to_string_lossy().into_owned();
        let ts = registry
            .create_tool(
                &Context::background(),
                &toolset("tasks"),
                ".",
                &run_config(&working_dir),
                "test-agent",
            )
            .await
            .expect("tasks toolset creates with the default registry");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Instructable>(&ts)
                .is_some()
        );
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Startable>(&ts).is_none()
        );

        let all_tools = ts.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = all_tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "create_task",
                "get_task",
                "update_task",
                "delete_task",
                "list_tasks",
                "next_task",
                "add_dependency",
                "remove_dependency",
            ]
        );
        assert!(!dir.path().join("tasks.json").exists());
    }

    /// Port addition (Go's `registry_test.go` has no model_picker case):
    /// the creator yields the two runtime-handler tools in Go's `Tools()`
    /// order, is Instructable but not Startable, and rejects a declaration
    /// without models.
    #[tokio::test]
    async fn model_picker_creator_yields_runtime_handler_toolset() {
        let registry = new_default_toolset_registry();
        assert!(registry.has("model_picker"));

        let ts = registry
            .create_tool(
                &Context::background(),
                &Toolset {
                    r#type: "model_picker".into(),
                    models: vec!["openai/gpt-4o".into(), "anthropic/claude-sonnet-4-0".into()],
                    ..Default::default()
                },
                ".",
                &run_config("."),
                "test-agent",
            )
            .await
            .expect("model_picker toolset creates with the default registry");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Instructable>(&ts)
                .is_some()
        );
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Startable>(&ts).is_none()
        );

        let all_tools = ts.tools(&Context::background()).await.unwrap();
        let names: Vec<&str> = all_tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["change_model", "revert_model"]);
        // The runtime owns execution: no Go-style Handler, only the
        // RuntimeHandler names.
        for t in &all_tools {
            assert!(t.handler.is_none());
            assert!(!t.runtime_handler.is_empty());
        }

        // A declaration without models fails at creation.
        let err = registry
            .create_tool(
                &Context::background(),
                &toolset("model_picker"),
                ".",
                &run_config("."),
                "test-agent",
            )
            .await
            .err()
            .expect("declaration without models must fail");
        assert!(
            format!("{err}").contains("requires at least one model"),
            "{err}"
        );
    }

    /// Port of Go `client/creator_test.go` `TestCreatorWithoutJavaScript`:
    /// the registered `api` creator resolves endpoint and header templates
    /// at request time through the real `EnvExpander`, so a token refreshed
    /// after creation is honoured. (Go drives `client.Creator(teamloader.
    /// NewEnvExpander)` directly; the port goes through the default
    /// registry, which is the same wiring `api.Creator` provides.)
    #[tokio::test]
    async fn api_creator_resolves_env_at_request_time() {
        use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};
        use ruagent_platform::environment::{DynProvider, Provider};
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        /// Mutable env stand-in for Go's `envValues` map.
        struct MutableEnv(std::sync::Mutex<std::collections::HashMap<String, String>>);

        #[async_trait]
        impl Provider for MutableEnv {
            async fn get(&self, _ctx: &Context, name: &str) -> Option<String> {
                self.0.lock().unwrap().get(name).cloned()
            }
        }

        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"ok":true}"#))
            .mount(&srv)
            .await;

        let env = Arc::new(MutableEnv(std::sync::Mutex::new(
            [("TOKEN".to_string(), "initial".to_string())]
                .into_iter()
                .collect(),
        )));
        let mut rc = run_config(".");
        let provider: DynProvider = env.clone();
        rc.env_provider_for_tests = Some(provider);

        let registry = new_default_toolset_registry();
        assert!(registry.has("api"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &Toolset {
                    r#type: "api".into(),
                    allow_private_ips: Some(true),
                    timeout: 1,
                    api_config: ruagent_config::latest::APIToolConfig {
                        name: "lookup".into(),
                        method: "GET".into(),
                        endpoint: format!("{}/lookup?q=${{query}}", srv.uri()),
                        headers: [("Authorization".into(), "Bearer ${env.TOKEN}".into())]
                            .into_iter()
                            .collect(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ".",
                &rc,
                "test-agent",
            )
            .await
            .expect("api toolset creates with the default registry");

        // Refresh the TOKEN after tool creation.
        env.0
            .lock()
            .unwrap()
            .insert("TOKEN".into(), "refreshed".into());

        let definitions = ts.tools(&Context::background()).await.unwrap();
        assert_eq!(definitions.len(), 1);
        let result = definitions[0]
            .handler
            .as_ref()
            .expect("handler")
            .call(
                &Context::background(),
                &ToolCall {
                    id: "1".into(),
                    function: FunctionCall {
                        name: "lookup".into(),
                        arguments: r#"{"query":"hello"}"#.into(),
                    },
                    ..Default::default()
                },
                &NoopRuntime,
            )
            .await
            .expect("call");
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result.output).unwrap(),
            serde_json::json!({"ok":true})
        );

        let reqs = srv.received_requests().await.expect("recording enabled");
        let req = reqs.last().expect("recorded");
        assert_eq!(req.url.path(), "/lookup");
        assert_eq!(req.url.query(), Some("q=hello"));
        assert_eq!(
            req.headers
                .get("Authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer refreshed")
        );
    }

    /// Port addition (Go has no registry-level openapi case; the creator is
    /// `openapi.Creator` at toolsets.go:65): the default registry resolves
    /// `openapi` through the real creator, the spec URL and header templates
    /// expand through `EnvExpander`, and both the spec fetch (at `tools()`
    /// time) and the API call hit wiremock. Mirrors
    /// `api_creator_resolves_env_at_request_time`'s mutable-env shape.
    #[tokio::test]
    async fn openapi_creator_yields_tools_and_resolves_env_at_request_time() {
        use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};
        use ruagent_platform::environment::{DynProvider, Provider};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        /// Mutable env stand-in, same as the api creator test.
        struct MutableEnv(std::sync::Mutex<std::collections::HashMap<String, String>>);

        #[async_trait]
        impl Provider for MutableEnv {
            async fn get(&self, _ctx: &Context, name: &str) -> Option<String> {
                self.0.lock().unwrap().get(name).cloned()
            }
        }

        let srv = MockServer::start().await;
        let spec = format!(
            r##"{{"openapi":"3.0.0","info":{{"title":"t","version":"1"}},"servers":[{{"url":"{srv}"}}],"paths":{{"/pets":{{"get":{{"responses":{{"200":{{"description":"ok"}}}}}}}}}}}}"##,
            srv = srv.uri()
        );
        // Specific mocks first: wiremock serves the first match.
        Mock::given(method("GET"))
            .and(path("/openapi.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(spec))
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path("/pets"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"ok":true}"#))
            .mount(&srv)
            .await;

        let env = Arc::new(MutableEnv(std::sync::Mutex::new(
            [("TOKEN".to_string(), "initial".to_string())]
                .into_iter()
                .collect(),
        )));
        let mut rc = run_config(".");
        let provider: DynProvider = env.clone();
        rc.env_provider_for_tests = Some(provider);

        let registry = new_default_toolset_registry();
        assert!(registry.has("openapi"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &Toolset {
                    r#type: "openapi".into(),
                    url: format!("{}/openapi.json", srv.uri()),
                    headers: [(
                        "Authorization".to_string(),
                        "Bearer ${env.TOKEN}".to_string(),
                    )]
                    .into_iter()
                    .collect(),
                    allow_private_ips: Some(true),
                    timeout: 5,
                    ..Default::default()
                },
                ".",
                &rc,
                "test-agent",
            )
            .await
            .expect("openapi toolset creates with the default registry");

        // Refresh the TOKEN after tool creation; headers expand per call.
        env.0
            .lock()
            .unwrap()
            .insert("TOKEN".into(), "refreshed".into());

        let definitions = ts.tools(&Context::background()).await.unwrap();
        assert_eq!(definitions.len(), 1);
        let result = definitions[0]
            .handler
            .as_ref()
            .expect("handler")
            .call(
                &Context::background(),
                &ToolCall {
                    id: "1".into(),
                    function: FunctionCall {
                        name: definitions[0].name.clone(),
                        arguments: "{}".into(),
                    },
                    ..Default::default()
                },
                &NoopRuntime,
            )
            .await
            .expect("call");
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&result.output).unwrap(),
            serde_json::json!({"ok":true})
        );

        let reqs = srv.received_requests().await.expect("recording enabled");
        let pet_req = reqs
            .iter()
            .find(|r| r.url.path() == "/pets")
            .expect("pets request recorded");
        assert_eq!(
            pet_req
                .headers
                .get("Authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer refreshed")
        );
    }

    /// Port addition (Go has no `file`-specific registry case): the
    /// creator yields exactly the three file tools and unwraps to the
    /// inner filesystem set rooted at the working directory.
    #[tokio::test]
    async fn file_creator_yields_single_file_view() {
        let dir = tempfile::tempdir().unwrap();
        let rc = run_config(dir.path().to_str().unwrap());

        let registry = new_default_toolset_registry();
        assert!(registry.has("file"));
        let ts = registry
            .create_tool(
                &Context::background(),
                &Toolset {
                    r#type: "file".into(),
                    ..Default::default()
                },
                ".",
                &rc,
                "test-agent",
            )
            .await
            .expect("file toolset creates with the default registry");

        let mut names: Vec<String> = ts
            .tools(&Context::background())
            .await
            .unwrap()
            .iter()
            .map(|t| t.name.clone())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "edit_file".to_string(),
                "read_file".to_string(),
                "write_file".to_string()
            ]
        );

        // Unwraps to the filesystem set (Go `tools.Unwrapper`); the inner
        // set carries the filesystem's own instructions (Go's
        // `filesystem.ToolSet.Instructions`), unlike the file view's.
        let unwrapped = ts.unwrap_toolset().expect("file unwraps");
        assert!(
            ruagent_tools::graph::as_::<dyn ruagent_tools::capabilities::Instructable>(&unwrapped)
                .is_some()
        );
    }

    /// Go `toolsets/random_test.go` `TestRandomToolsetFromConfig`: an agent
    /// YAML (inline or reusable toolset) resolves `random` through the
    /// default registry and the tool works end to end.
    #[tokio::test]
    async fn random_toolset_from_config() {
        use ruagent_configload::config::{
            load as load_manifest, new_bytes_source, LoadOptions as ManifestLoadOptions,
        };
        use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};

        let yaml_cases = [
            (
                "inline",
                r#"
agents:
  root:
    model: openai/gpt-5-mini
    toolsets:
      - type: random
"#,
            ),
            (
                "reusable",
                r#"
toolsets:
  dice:
    type: random
agents:
  root:
    model: openai/gpt-5-mini
    use_toolsets: [dice]
"#,
            ),
        ];

        for (name, yaml) in yaml_cases {
            let source = new_bytes_source("random.yaml", yaml.as_bytes().to_vec());
            let cfg = load_manifest(&Context::background(), &*source, ManifestLoadOptions::new())
                .await
                .expect("config loads");
            assert_eq!(cfg.agents.0.len(), 1, "{name}");
            assert_eq!(cfg.agents.0[0].toolsets.len(), 1, "{name}");

            let registry = new_default_toolset_registry();
            assert!(registry.has("random"), "{name}");
            let ts = registry
                .create_tool(
                    &Context::background(),
                    &cfg.agents.0[0].toolsets[0],
                    "",
                    &RuntimeConfig::default(),
                    "root",
                )
                .await
                .expect("random toolset creates");
            assert_eq!(ruagent_tools::named::get_name(&ts), "random", "{name}");
            let all_tools = ts.tools(&Context::background()).await.unwrap();
            assert_eq!(all_tools.len(), 1, "{name}");
            assert_eq!(all_tools[0].name, "random_int", "{name}");

            let call = ToolCall {
                function: FunctionCall {
                    name: "random_int".into(),
                    arguments: r#"{"min":4,"max":4}"#.into(),
                },
                ..Default::default()
            };
            let result = all_tools[0]
                .handler
                .as_ref()
                .unwrap()
                .call(&Context::background(), &call, &NoopRuntime)
                .await
                .unwrap();
            assert!(!result.is_error, "{name}");
            assert_eq!(result.output, "4", "{name}");
        }
    }

    /// Go `plan` creator via the registry: the workspace binds to the runtime
    /// config's working directory (the creator-level identity tests live in
    /// `ruagent-tools` `plan_tests.rs`).
    #[tokio::test]
    async fn plan_creator_binds_working_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ts = plan_creator()(
            &Context::background(),
            &toolset("plan"),
            ".",
            &run_config(&dir.path().to_string_lossy()),
            "test-agent",
        )
        .await
        .expect("creates");
        let ws = ruagent_tools::graph::as_::<plan::WorkspaceToolSet>(&ts)
            .expect("concrete WorkspaceToolSet");
        assert_eq!(ws.working_dir(), dir.path());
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
