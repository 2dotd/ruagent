//! Port of the team-loading half of `cmd/root/debug.go` (`debug config`,
//! `toolsets`, `skills`, `title`) and `cmd/root/debug_tool.go`
//! (`debug tool`).
//!
//! Deviations: telemetry is a no-op; `debug config` renders YAML with
//! serde_yaml (key order follows the Rust structs, Go's goccy encoder
//! follows the Go structs); `debug tool` hooks run on the stock runtime
//! builtins only (Go also registers the `model` hook type, which the Rust
//! runtime does not wire either); `backgroundjobs.WithoutBackgroundJobs` has
//! no Rust context key, so background-job tools are not blocked here.

use std::io::Write;
use std::sync::Arc;

use ruagent_config::latest::{self, HooksConfig};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{load, LoadOptions as ConfigLoadOptions};
use ruagent_core::tools::{
    FunctionCall, NoopRuntime, Tool, ToolAnnotations, ToolCall, ToolCallResult,
};
use ruagent_core::Context;
use ruagent_hooks::{EventType, Executor, HookResult, Input as HookInput, Registry};
use ruagent_model::provider::providers::new_default_registry;
use ruagent_runtime::team::Team;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::{LoadOptions, LoadResult};
use ruagent_teamloader::toolsets::new_default_toolset_registry;
use ruagent_tools::builtin::skills::SkillsToolSet;
use serde::Serialize;

use super::flags::RuntimeConfig;
use super::run_exec::loader_runtime_config;
use crate::error::{CliError, Result};

fn rt() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

fn runtime_err(e: impl std::fmt::Display) -> CliError {
    CliError::Runtime(e.to_string())
}

fn env_provider(rc: &RuntimeConfig) -> Result<ruagent_platform::environment::DynProvider> {
    Ok(Arc::new(super::debug_oauth::EnvBridge(
        rc.env_provider().map_err(CliError::Runtime)?,
    )))
}

/// Go `debugFlags.loadTeamWithConfig`: `loaderdefaults.Opts()` plus `extra`.
async fn load_team_with_config(
    ctx: &Context,
    rc: &RuntimeConfig,
    agent_file: &str,
    model_overrides: Vec<String>,
) -> Result<(LoadResult, Arc<Team>)> {
    let source = resolve(
        agent_file,
        Some(env_provider(rc)?),
        &ResolveOptions::default(),
    )
    .map_err(runtime_err)?;
    let mut run_config = loader_runtime_config(rc)?;
    if rc.env_provider_for_tests.is_some() {
        run_config.env_provider_override = Some(env_provider(rc)?);
    }
    let mut opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(ruagent_config::legacy::register))
        .with_toolset_registry(new_default_toolset_registry())
        .with_deferred_tools(ruagent_teamloader::loader::default_deferred_factory())
        .with_model_overrides(model_overrides);
    if !run_config.config.working_dir.is_empty() {
        opts = opts.with_working_dir(run_config.config.working_dir.clone());
    }
    let loaded = load_with_config(ctx, &source, &run_config, opts)
        .await
        .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
    let team = loaded
        .team
        .clone()
        .ok_or_else(|| CliError::Runtime("agent file produced no team".into()))?;
    Ok((loaded, team))
}

/// Go `stopToolSets`: failures are logged, never returned.
async fn stop_tool_sets(ctx: &Context, team: &Team) {
    if let Err(e) = team.stop_tool_sets(ctx).await {
        tracing::error!(error = %e, "Failed to stop toolsets");
    }
}

/// Go `encodeJSON`: two-space indent plus a trailing newline.
fn encode_json(w: &mut dyn Write, v: &impl Serialize) -> Result<()> {
    let s = serde_json::to_string_pretty(v).map_err(|e| CliError::Other(e.into()))?;
    writeln!(w, "{s}")?;
    Ok(())
}

/// Go `runDebugConfigCommand`: flavors from --flavor then positionals; a
/// resolved config drops its `flavors` section (re-applying would
/// double-apply `+`/`-` patches).
pub fn run_config(
    ctx: &Context,
    w: &mut dyn Write,
    rc: &RuntimeConfig,
    agent_file: &str,
    flavors: &[String],
) -> Result<()> {
    let source = resolve(
        agent_file,
        Some(env_provider(rc)?),
        &ResolveOptions::default(),
    )
    .map_err(runtime_err)?;
    let flavors: Vec<String> = rc.flavors.iter().chain(flavors).cloned().collect();
    let mut cfg: latest::Config = rt()?.block_on(async {
        let opts = ConfigLoadOptions::new()
            .with_flavors(flavors.iter().cloned())
            .with_versions(Some(ruagent_config::legacy::register));
        load(ctx, &*source, opts).await.map_err(runtime_err)
    })?;
    if !flavors.is_empty() {
        cfg.flavors.clear();
    }
    let s = serde_yaml::to_string(&cfg).map_err(|e| CliError::Other(e.into()))?;
    write!(w, "{s}")?;
    Ok(())
}

/// Go `agentToolsInfo` / `toolInfo`: explicit DTOs keep the JSON contract
/// stable.
#[derive(Serialize)]
pub struct AgentToolsInfo {
    pub agent: String,
    pub tools: Vec<ToolInfo>,
}

#[derive(Serialize)]
pub struct ToolInfo {
    pub name: String,
    pub category: String,
    pub description: String,
    pub parameters: serde_json::Value,
    pub annotations: ToolAnnotations,
    #[serde(rename = "outputSchema")]
    pub output_schema: serde_json::Value,
}

impl From<&Tool> for ToolInfo {
    fn from(t: &Tool) -> Self {
        Self {
            name: t.name.clone(),
            category: t.category.clone(),
            description: t.description.clone(),
            parameters: t.parameters.clone(),
            annotations: t.annotations.clone(),
            output_schema: t.output_schema.clone(),
        }
    }
}

/// Go `printAgentTools`.
pub fn print_agent_tools(w: &mut dyn Write, info: &AgentToolsInfo) -> std::io::Result<()> {
    if info.tools.is_empty() {
        return writeln!(w, "No tools for {}", info.agent);
    }
    writeln!(w, "{} tool(s) for {}:", info.tools.len(), info.agent)?;
    for t in &info.tools {
        writeln!(w, " + {} - {}", t.name, t.description)?;
    }
    Ok(())
}

/// Go `runDebugToolsetsCommand`: text mode streams per agent.
pub fn run_toolsets(
    ctx: &Context,
    w: &mut dyn Write,
    rc: &RuntimeConfig,
    agent_file: &str,
    json: bool,
) -> Result<()> {
    rt()?.block_on(async {
        let (_, team) = load_team_with_config(ctx, rc, agent_file, Vec::new()).await?;
        let mut infos = Vec::new();
        let result: Result<()> = async {
            for name in team.agent_names() {
                let agent = match team.agent(&name) {
                    Ok(a) => a,
                    Err(e) => {
                        tracing::error!(name, error = %e, "Failed to get agent");
                        continue;
                    }
                };
                let tools = match agent.tools_with_catalog(ctx).await {
                    Ok(t) => t,
                    Err(e) => {
                        tracing::error!(name = agent.name(), error = %e, "Failed to query tools");
                        continue;
                    }
                };
                let info = AgentToolsInfo {
                    agent: agent.name().to_string(),
                    tools: tools.iter().map(ToolInfo::from).collect(),
                };
                if json {
                    infos.push(info);
                } else {
                    print_agent_tools(w, &info)?;
                }
            }
            if json {
                encode_json(w, &infos)?;
            }
            Ok(())
        }
        .await;
        stop_tool_sets(ctx, &team).await;
        result
    })
}

/// Go `agentSkillsInfo` / `skillInfo`.
#[derive(Serialize)]
pub struct AgentSkillsInfo {
    pub agent: String,
    pub skills: Vec<SkillInfo>,
}

#[derive(Serialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub forked: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// Go `printAgentSkills`.
pub fn print_agent_skills(w: &mut dyn Write, info: &AgentSkillsInfo) -> std::io::Result<()> {
    if info.skills.is_empty() {
        return writeln!(w, "No skills for {}", info.agent);
    }
    writeln!(w, "{} skill(s) for {}:", info.skills.len(), info.agent)?;
    for s in &info.skills {
        let marker = if s.forked { " [forked]" } else { "" };
        writeln!(w, " + {}{marker} - {}", s.name, s.description)?;
    }
    Ok(())
}

/// Go `runDebugSkillsCommand`: the loader creates at most one skills
/// toolset per agent.
pub fn run_skills(
    ctx: &Context,
    w: &mut dyn Write,
    rc: &RuntimeConfig,
    agent_file: &str,
    json: bool,
) -> Result<()> {
    rt()?.block_on(async {
        let (_, team) = load_team_with_config(ctx, rc, agent_file, Vec::new()).await?;
        let mut infos = Vec::new();
        let result: Result<()> = (|| {
            for name in team.agent_names() {
                let agent = match team.agent(&name) {
                    Ok(a) => a,
                    Err(e) => {
                        tracing::error!(name, error = %e, "Failed to get agent");
                        continue;
                    }
                };
                let skills = agent
                    .tool_sets()
                    .iter()
                    .find_map(ruagent_tools::graph::as_::<SkillsToolSet>)
                    .map(|st| st.skills())
                    .unwrap_or_default();
                let info = AgentSkillsInfo {
                    agent: agent.name().to_string(),
                    skills: skills
                        .iter()
                        .map(|s| SkillInfo {
                            name: s.name.clone(),
                            description: s.description.clone(),
                            forked: s.is_fork(),
                            path: s.file_path.clone(),
                        })
                        .collect(),
                };
                if json {
                    infos.push(info);
                } else {
                    print_agent_skills(w, &info)?;
                }
            }
            if json {
                encode_json(w, &infos)?;
            }
            Ok(())
        })();
        stop_tool_sets(ctx, &team).await;
        result
    })
}

/// Go `runDebugTitleCommand`: the TUI's title path, including a dedicated
/// `title_model` (Go `Agent.TitleModels`: title model, model, fallbacks).
pub fn run_title(
    ctx: &Context,
    w: &mut dyn Write,
    rc: &RuntimeConfig,
    agent_file: &str,
    question: &str,
    model_overrides: Vec<String>,
) -> Result<()> {
    rt()?.block_on(async {
        let (_, team) = load_team_with_config(ctx, rc, agent_file, model_overrides).await?;
        let result: Result<()> = async {
            let agent = team.default_agent().map_err(runtime_err)?;
            let models: Vec<_> = agent
                .title_model()
                .into_iter()
                .chain(agent.model())
                .chain(agent.fallback_models().iter().cloned())
                .collect();
            if models.is_empty() {
                return Err(CliError::Runtime(format!(
                    "agent {:?} has no model configured",
                    agent.name()
                )));
            }
            let gen = ruagent_runtime::sessiontitle::Generator::new(models).ok_or_else(|| {
                CliError::Runtime(format!(
                    "agent {:?} has no usable title model",
                    agent.name()
                ))
            })?;
            let title = gen
                .generate(ctx, "debug", &[question.to_string()])
                .await
                .map_err(|e| {
                    CliError::Runtime(format!(
                        "generating title with agent {:?}: {e}",
                        agent.name()
                    ))
                })?;
            writeln!(w, "{title}")?;
            Ok(())
        }
        .await;
        stop_tool_sets(ctx, &team).await;
        result
    })
}

/// The `debug tool` flags (Go `debugFlags.tool*`).
pub struct ToolArgs<'a> {
    pub agent_file: &'a str,
    pub tool_name: &'a str,
    pub parameters: Option<&'a str>,
    pub agent: &'a str,
    pub json: bool,
    pub no_hook: bool,
}

/// Go `runDebugToolCommand`.
pub fn run_tool(
    ctx: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
    rc: &RuntimeConfig,
    a: ToolArgs<'_>,
) -> Result<()> {
    let params = super::debug::parse_tool_parameters(a.parameters)?;
    let arguments = a.parameters.unwrap_or("{}").to_string();
    rt()?.block_on(async {
        let (_, team) = load_team_with_config(ctx, rc, a.agent_file, Vec::new()).await?;
        let result = run_tool_on_team(ctx, out, err, rc, &team, &a, params, arguments).await;
        stop_tool_sets(ctx, &team).await;
        result
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_tool_on_team(
    ctx: &Context,
    out: &mut dyn Write,
    err: &mut dyn Write,
    rc: &RuntimeConfig,
    team: &Team,
    a: &ToolArgs<'_>,
    params: serde_json::Map<String, serde_json::Value>,
    mut arguments: String,
) -> Result<()> {
    let agent = team.agent_or_default(a.agent).map_err(runtime_err)?;
    // Deferred tools are included: activation would be lost between calls.
    let available = agent.tools_with_catalog(ctx).await;
    for warning in agent.drain_warnings() {
        writeln!(err, "Warning: {warning}")?;
    }
    let available = available.map_err(|e| {
        CliError::Runtime(format!("listing tools for agent {:?}: {e}", agent.name()))
    })?;
    let Some(tool) = available.iter().find(|t| t.name == a.tool_name) else {
        return Err(CliError::Runtime(format!(
            "tool {:?} not found for agent {:?}; use 'debug toolsets --json' to list tools",
            a.tool_name,
            agent.name()
        )));
    };
    if !tool.runtime_handler.is_empty() || tool.handler.is_none() {
        return Err(requires_runtime(tool));
    }

    let mut hooks = None;
    if !a.no_hook {
        let executor = debug_tool_hooks_executor(rc, agent.hooks(), agent.redact_secrets())?;
        let mut input = HookInput {
            session_id: format!("debug_{}", uuid::Uuid::new_v4()),
            agent_name: agent.name().to_string(),
            tool_category: tool.category.clone(),
            tool_name: tool.name.clone(),
            tool_use_id: format!("debug_{}", tool.name),
            tool_input: params,
            ..Default::default()
        };
        arguments = transform_tool_input(ctx, err, &executor, &mut input, arguments).await?;
        hooks = Some((executor, input));
    }

    let (mut result, call_err) = match call_debug_tool(ctx, tool, &arguments).await {
        Ok(r) => (r, None),
        Err(e) => {
            if hooks.is_none() || ctx.is_cancelled() {
                return Err(e);
            }
            (ToolCallResult::error(e.to_string()), Some(e))
        }
    };
    let mut post_err = None;
    if let Some((executor, mut input)) = hooks {
        input.tool_response = Some(serde_json::Value::String(result.output.clone()));
        input.tool_error = result.is_error;
        let transformed = dispatch_hook(
            ctx,
            err,
            &executor,
            &EventType::TOOL_RESPONSE_TRANSFORM,
            &mut input,
        )
        .await?;
        if let Some(updated) = transformed.updated_tool_response {
            result.output = updated;
        }
        input.tool_response = Some(serde_json::Value::String(result.output.clone()));
        post_err = dispatch_hook(ctx, err, &executor, &EventType::POST_TOOL_USE, &mut input)
            .await
            .err();
        if ctx.is_cancelled() {
            return Err(CliError::Runtime("context canceled".into()));
        }
    }
    if let Some(e) = call_err {
        return Err(join(e, post_err));
    }

    if a.json {
        encode_json(out, &result)?;
    } else {
        writeln!(out, "{}", result.output)?;
    }
    if result.is_error {
        return Err(join(
            CliError::Runtime(format!(
                "tool {:?} returned an error for agent {:?}",
                a.tool_name,
                agent.name()
            )),
            post_err,
        ));
    }
    post_err.map_or(Ok(()), Err)
}

/// Go `errors.Join(err, other)`: newline-separated messages.
fn join(e: CliError, other: Option<CliError>) -> CliError {
    match other {
        None => e,
        Some(o) => CliError::Runtime(format!("{e}\n{o}")),
    }
}

fn requires_runtime(tool: &Tool) -> CliError {
    CliError::Runtime(format!(
        "tool {:?} requires an agent runtime and cannot be called directly",
        tool.name
    ))
}

/// Go `debugToolHooksExecutor`: only the tool-input/response/post-tool-use
/// hooks of the agent, plus the agent-flag builtin defaults.
pub fn debug_tool_hooks_executor(
    rc: &RuntimeConfig,
    configured: Option<&HooksConfig>,
    redact_secrets: bool,
) -> Result<Executor> {
    let working_dir = if rc.working_dir.is_empty() {
        std::env::current_dir()
            .map_err(|e| CliError::Runtime(format!("resolving hook working directory: {e}")))?
            .to_string_lossy()
            .into_owned()
    } else {
        rc.working_dir.clone()
    };
    let mut cfg = HooksConfig::default();
    if let Some(c) = configured {
        cfg.tool_input_transform = c.tool_input_transform.clone();
        cfg.tool_response_transform = c.tool_response_transform.clone();
        cfg.post_tool_use = c.post_tool_use.clone();
    }
    let cfg = ruagent_hooks::builtins::apply_agent_defaults(
        Some(cfg),
        &ruagent_hooks::builtins::AgentDefaults {
            redact_secrets,
            ..Default::default()
        },
    );
    let registry = Arc::new(Registry::new());
    ruagent_hooks::builtins::register_runtime(&registry)
        .map_err(|e| CliError::Runtime(format!("registering builtin hooks: {e}")))?;
    Ok(Executor::with_registry(
        cfg.as_ref(),
        &working_dir,
        None,
        Some(registry),
    ))
}

/// Go `transformDebugToolInput`.
async fn transform_tool_input(
    ctx: &Context,
    err: &mut dyn Write,
    executor: &Executor,
    input: &mut HookInput,
    arguments: String,
) -> Result<String> {
    let transformed =
        dispatch_hook(ctx, err, executor, &EventType::TOOL_INPUT_TRANSFORM, input).await?;
    let Some(modified) = transformed.modified_input else {
        return Ok(arguments);
    };
    let updated = serde_json::to_string(&modified)
        .map_err(|e| CliError::Runtime(format!("encoding transformed tool input: {e}")))?;
    input.tool_input = modified;
    Ok(updated)
}

/// Go `dispatchDebugToolHook`: a denial becomes an error naming the event.
async fn dispatch_hook(
    ctx: &Context,
    err: &mut dyn Write,
    executor: &Executor,
    event: &EventType,
    input: &mut HookInput,
) -> Result<HookResult> {
    if ctx.is_cancelled() {
        return Err(CliError::Runtime("context canceled".into()));
    }
    let result = executor.dispatch(ctx, event, input).await;
    if ctx.is_cancelled() {
        return Err(CliError::Runtime("context canceled".into()));
    }
    let result = result.map_err(|e| {
        CliError::Runtime(format!(
            "executing {} hook for tool {:?}: {e}",
            event.as_str(),
            input.tool_name
        ))
    })?;
    if !result.system_message.is_empty() {
        writeln!(err, "Warning: {}", result.system_message)?;
    }
    if !result.allowed {
        let mut message = format!(
            "tool {:?} blocked by a {} hook",
            input.tool_name,
            event.as_str()
        );
        let reason = result.message.trim();
        if !reason.is_empty() {
            message.push_str(": ");
            message.push_str(reason);
        }
        return Err(CliError::Runtime(message));
    }
    Ok(result)
}

/// Go `callDebugTool`.
async fn call_debug_tool(ctx: &Context, tool: &Tool, arguments: &str) -> Result<ToolCallResult> {
    let Some(handler) = tool
        .handler
        .as_ref()
        .filter(|_| tool.runtime_handler.is_empty())
    else {
        return Err(requires_runtime(tool));
    };
    let call = ToolCall {
        id: format!("debug_{}", tool.name),
        kind: "function".into(),
        function: FunctionCall {
            name: tool.name.clone(),
            arguments: arguments.to_string(),
        },
        ..Default::default()
    };
    if ctx.is_cancelled() {
        return Err(CliError::Runtime("context canceled".into()));
    }
    let result = handler
        .call(ctx, &call, &NoopRuntime)
        .await
        .map_err(|e| CliError::Runtime(format!("calling tool {:?}: {e}", tool.name)))?;
    if ctx.is_cancelled() {
        return Err(CliError::Runtime("context canceled".into()));
    }
    Ok(result)
}

#[cfg(test)]
#[path = "debug_team_tests.rs"]
mod tests;
