//! Port of `pkg/hooks/builtins`: the stock in-process hooks. Reference them
//! from YAML as `{type: builtin, command: "<name>"}`. See the Go package doc
//! for the catalogue; [`apply_agent_defaults`] auto-injects the flag-driven ones.

mod add_context;
mod add_date;
mod add_directory_listing;
mod add_environment_info;
mod add_git;
mod add_prompt_files;
mod add_user_info;
mod bound_tool_messages;
mod http_post;
mod keep_awake;
mod limit_large_tool_results;
mod max_iterations;
mod redact_secrets;
mod safer_shell;
mod snapshot;
mod transform_json;
mod unload;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::Arc;

use ruagent_core::context::Context;

use crate::config::{builtin_hook, Config, Hook, MatcherConfig, HOOK_TYPE_BUILTIN};
use crate::handler::{builtin_fn, Registry};
use crate::types::{Input, Output};

pub use add_context::ADD_CONTEXT;
pub use add_date::ADD_DATE;
pub use add_directory_listing::ADD_DIRECTORY_LISTING;
pub use add_environment_info::ADD_ENVIRONMENT_INFO;
pub use add_git::{ADD_GIT_DIFF, ADD_GIT_STATUS, ADD_RECENT_COMMITS};
pub use add_prompt_files::{
    guard_prompt_files, PromptFiles, ADD_PROMPT_FILES, PROMPT_FILES_INSTRUCTION_GROUP,
};
pub use add_user_info::ADD_USER_INFO;
pub use bound_tool_messages::bound_tool_messages;
pub use http_post::{HttpDoer, HTTP_POST};
pub use keep_awake::{register_keep_awake, Acquire, Release, KEEP_AWAKE};
pub use limit_large_tool_results::{bound_tool_result, LIMIT_LARGE_TOOL_RESULTS};
pub use max_iterations::MAX_ITERATIONS;
pub use redact_secrets::{redact_json, REDACT_SECRETS};
pub use safer_shell::{warn_if_safer_shell_configured, SAFER_SHELL};
pub use snapshot::{
    register_snapshot, SnapshotController, SnapshotInfo, SnapshotManager, SnapshotPatch,
    SnapshotRepo, SNAPSHOT,
};
pub use transform_json::TRANSFORM_JSON;
pub use unload::UNLOAD;

type BuiltinResult = anyhow::Result<Option<Output>>;

fn sync_builtin(
    f: fn(&Context, &Input, &[String]) -> BuiltinResult,
) -> crate::handler::BuiltinFunc {
    builtin_fn(move |ctx, input, args| async move { f(&ctx, &input, &args) })
}

fn async_builtin<F, Fut>(f: F) -> crate::handler::BuiltinFunc
where
    F: Fn(Context, Input, Vec<String>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = BuiltinResult> + Send + 'static,
{
    builtin_fn(f)
}

/// Go `Option`s for [`register`]. The defaults are the production wiring.
#[derive(Clone, Default)]
pub struct Options {
    http_post_client: Option<Arc<dyn HttpDoer>>,
    prompt_files: Option<Arc<dyn PromptFiles>>,
}

impl Options {
    /// Go `WithHTTPPostClient`: tests pass a client that may reach loopback.
    pub fn with_http_post_client(mut self, client: Arc<dyn HttpDoer>) -> Self {
        self.http_post_client = Some(client);
        self
    }

    /// Prompt-file discovery used by add_prompt_files (`pkg/promptfiles`).
    pub fn with_prompt_files(mut self, p: Arc<dyn PromptFiles>) -> Self {
        self.prompt_files = Some(p);
        self
    }
}

/// The builtins the small browser runtime keeps (Go `portableHooks`).
fn register_portable(r: &Registry) -> anyhow::Result<()> {
    r.register_builtin(ADD_DATE, sync_builtin(add_date::add_date))?;
    r.register_builtin(
        ADD_ENVIRONMENT_INFO,
        sync_builtin(add_environment_info::add_environment_info),
    )?;
    r.register_builtin(
        LIMIT_LARGE_TOOL_RESULTS,
        sync_builtin(limit_large_tool_results::limit_large_tool_results),
    )?;
    r.register_builtin(MAX_ITERATIONS, sync_builtin(max_iterations::max_iterations))?;
    r.register_builtin(REDACT_SECRETS, sync_builtin(redact_secrets::redact_secrets))?;
    Ok(())
}

/// Go `Register`: installs the stock builtins (snapshot and keep_awake have
/// their own entry points).
pub fn register(r: &Registry, opts: Options) -> anyhow::Result<()> {
    register_portable(r)?;
    let http = opts
        .http_post_client
        .unwrap_or_else(http_post::default_http_post_client);
    let prompt_files = opts
        .prompt_files
        .unwrap_or_else(add_prompt_files::unconfigured);
    r.register_builtin(ADD_CONTEXT, sync_builtin(add_context::add_context))?;
    r.register_builtin(TRANSFORM_JSON, sync_builtin(transform_json::transform_json))?;
    r.register_builtin(
        ADD_PROMPT_FILES,
        sync_builtin_with(prompt_files, add_prompt_files::add_prompt_files),
    )?;
    r.register_builtin(ADD_GIT_STATUS, async_builtin(add_git::add_git_status))?;
    r.register_builtin(ADD_GIT_DIFF, async_builtin(add_git::add_git_diff))?;
    r.register_builtin(
        ADD_DIRECTORY_LISTING,
        sync_builtin(add_directory_listing::add_directory_listing),
    )?;
    r.register_builtin(ADD_USER_INFO, sync_builtin(add_user_info::add_user_info))?;
    r.register_builtin(ADD_RECENT_COMMITS, async_builtin(add_git::add_recent_commits))?;
    r.register_builtin(SAFER_SHELL, sync_builtin(safer_shell::safer_shell))?;
    r.register_builtin(HTTP_POST, http_post::new_http_post(http))?;
    r.register_builtin(UNLOAD, async_builtin(unload::unload))?;
    Ok(())
}

fn sync_builtin_with<T: ?Sized + Send + Sync + 'static>(
    dep: Arc<T>,
    f: fn(&T, &Context, &Input, &[String]) -> BuiltinResult,
) -> crate::handler::BuiltinFunc {
    builtin_fn(move |ctx, input, args| {
        let dep = dep.clone();
        async move { f(&dep, &ctx, &input, &args) }
    })
}

/// Go `RegisterRuntime` (full build profile).
pub fn register_runtime(r: &Registry) -> anyhow::Result<()> {
    register(r, Options::default())
}

/// Go `RuntimeBuiltinNames` of the small wasm profile.
pub fn portable_builtin_names() -> Vec<&'static str> {
    vec![
        ADD_DATE,
        ADD_ENVIRONMENT_INFO,
        LIMIT_LARGE_TOOL_RESULTS,
        MAX_ITERATIONS,
        REDACT_SECRETS,
    ]
}

/// Go `AgentDefaults`: agent flags that map onto stock builtin entries.
#[derive(Debug, Clone, Default)]
pub struct AgentDefaults {
    pub add_date: bool,
    pub add_environment_info: bool,
    pub add_prompt_files: Vec<String>,
    /// Nested-scan depth forwarded as `--depth=N` (0 = no scan).
    pub add_prompt_files_depth: i64,
    pub redact_secrets: bool,
}

/// Go `AutoInjector`: adds default hooks to an agent's configuration.
pub trait AutoInjector: Send + Sync {
    fn auto_inject(&self, cfg: &mut Config);
}

const REDACT_SECRETS_LEADING_PASS_NAME: &str = "redact_secrets (before configured hooks)";
const REDACT_SECRETS_FINAL_PASS_NAME: &str = "redact_secrets (final pass)";

fn wildcard(hook: Hook) -> MatcherConfig {
    MatcherConfig {
        matcher: "*".into(),
        hooks: vec![hook].into(),
        ..Default::default()
    }
}

/// Go `ApplyAgentDefaults`: appends the builtin entries implied by `d`.
/// With redact_secrets and configured tool_response_transform hooks, two
/// auto-injected redaction passes bracket them. `None` iff no hook remains.
pub fn apply_agent_defaults(cfg: Option<Config>, d: &AgentDefaults) -> Option<Config> {
    let mut cfg = cfg.unwrap_or_default();
    cfg.session_end.push(builtin_hook(LIMIT_LARGE_TOOL_RESULTS, &[]));
    if d.add_date {
        cfg.turn_start.push(builtin_hook(ADD_DATE, &[]));
    }
    if !d.add_prompt_files.is_empty() {
        let mut args = d.add_prompt_files.clone();
        if d.add_prompt_files_depth > 0 {
            args.insert(
                0,
                format!("{}{}", add_prompt_files::DEPTH_ARG_PREFIX, d.add_prompt_files_depth),
            );
        }
        cfg.turn_start.push(builtin_hook(ADD_PROMPT_FILES, &args));
    }
    if d.add_environment_info {
        cfg.session_start.push(builtin_hook(ADD_ENVIRONMENT_INFO, &[]));
    }
    if d.redact_secrets {
        cfg.tool_input_transform
            .push(wildcard(builtin_hook(REDACT_SECRETS, &[])));
        cfg.before_llm_call.push(builtin_hook(REDACT_SECRETS, &[]));
        let mut response_redactor = builtin_hook(REDACT_SECRETS, &[]);
        if !cfg.tool_response_transform.is_empty() {
            // auto_injected keeps both passes out of hook dedup: no YAML
            // entry can reproduce that identity.
            let preamble = wildcard(Hook {
                name: REDACT_SECRETS_LEADING_PASS_NAME.into(),
                r#type: HOOK_TYPE_BUILTIN.into(),
                command: REDACT_SECRETS.into(),
                auto_injected: true,
                ..Default::default()
            });
            response_redactor.name = REDACT_SECRETS_FINAL_PASS_NAME.into();
            response_redactor.auto_injected = true;
            cfg.tool_response_transform.insert(0, preamble);
        }
        cfg.tool_response_transform.push(wildcard(response_redactor));
    }
    // Redact before the limiter writes oversized responses to disk.
    cfg.tool_response_transform
        .push(wildcard(builtin_hook(LIMIT_LARGE_TOOL_RESULTS, &[])));
    if Config::is_empty(Some(&cfg)) {
        return None;
    }
    Some(cfg)
}
