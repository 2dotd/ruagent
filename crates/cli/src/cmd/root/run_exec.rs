//! Port of the local-runtime path of `cmd/root/run.go` (`runOrExec`,
//! `loadAgentFrom`, `createLocalRuntimeAndSession`, `handleExecMode`).
//!
//! Staged: the TUI is not ported, so an interactive `run` uses the CLI
//! runner's prompt loop. Remote runtimes, sandboxes, worktrees, sessions
//! resume (`--session`), `--last` and `--dry-run` fail with a clear error.

use std::io::{BufReader, IsTerminal};

use ruagent_config::latest::{ModelConfig, ProviderConfig};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{RunConfig as LoaderConfig, RuntimeConfig as LoaderRuntimeConfig};
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_runtime::runtime::{Event, LocalRuntime};
use ruagent_runtime::session::{SafetyPolicy, Session};
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;

use super::flags::RuntimeConfig;
use super::run::{parse_on_event_flags, RunCmd};
use super::run_event_hooks::EventHooks;
use super::Ctx;
use crate::error::{CliError, Result};
use crate::runner::printer::Printer;
use crate::runner::{self, Input, RunError};

const APP_NAME: &str = "ruagent";

impl RunCmd {
    /// Go `runOrExec` for a local agent file.
    pub(super) fn exec_local(&self, ctx: &mut Ctx<'_, '_>, rc: &RuntimeConfig) -> Result<()> {
        let f = &self.flags;
        for (set, name) in [
            (!f.remote.is_empty(), "--remote"),
            (f.sandbox || f.cloud, "--sandbox/--cloud"),
            (!f.session.is_empty(), "--session"),
            (f.last, "--last"),
            (f.dry_run, "--dry-run"),
        ] {
            if set {
                return Err(CliError::not_implemented(&format!("run {name}"), "not ported yet"));
            }
        }
        let Some(agent_file) = self.args.first() else {
            return Err(CliError::usage(
                "missing agent file: ruagent run <agent-file> [message]...",
            ));
        };
        let messages: Vec<String> = self.args.iter().skip(1).cloned().collect();

        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        tokio_rt.block_on(self.exec_async(ctx, rc, agent_file, &messages))
    }

    async fn exec_async(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: &RuntimeConfig,
        agent_file: &str,
        messages: &[String],
    ) -> Result<()> {
        let f = &self.flags;
        let gctx = Context::background();

        let source = resolve(agent_file, None, &ResolveOptions::default())
            .map_err(|e| CliError::Runtime(e.to_string()))?;
        let run_config = loader_runtime_config(rc)?;
        let mut opts = LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_model_overrides(f.model.clone())
            .with_prompt_files(f.prompt_file.clone());
        if !rc.working_dir.is_empty() {
            opts = opts.with_working_dir(rc.working_dir.clone());
        }
        let loaded = load_with_config(&gctx, &source, &run_config, opts)
            .await
            .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
        let team = loaded
            .team
            .ok_or_else(|| CliError::Runtime("agent file produced no team".into()))?;

        let rt = LocalRuntime::builder((*team).clone())
            .with_current_agent(f.agent.clone())
            .build()
            .map_err(|e| CliError::Runtime(format!("creating runtime: {e}")))?;

        let mut sess = Session::new();
        let policy = session_safety(f.yolo, &f.safety);
        if let Some(p) = policy {
            sess.set_safety_policy(p);
        }
        let sess = sess.shared();

        // Go: `withEventHooks(parseOnEventFlags(f.onEventSpecs))` appended to
        // the App opts (run.go); the runner's loop is the fan-out this
        // staged port's hooks observe.
        let event_hooks = EventHooks::new(parse_on_event_flags(&f.on_event)?);
        let observer = |event: &Event| {
            if let Some(hooks) = &event_hooks {
                hooks.dispatch(event);
            }
        };

        let cfg = runner::Config {
            app_name: APP_NAME.into(),
            auto_approve: policy == Some(SafetyPolicy::Autonomous),
            hide_tool_calls: f.hide_tool_results,
            output_json: f.json,
        };
        let stdout_tty = std::io::stdout().is_terminal();
        let stdin_tty = std::io::stdin().is_terminal();
        let io = &mut *ctx.io;
        let mut printer = Printer::new(&mut *io.stdout, stdout_tty);
        let mut reader = BufReader::new(&mut *io.stdin);
        let res = runner::run(
            &gctx,
            &mut printer,
            &cfg,
            &rt,
            sess,
            messages,
            Input { reader: &mut reader, is_tty: stdin_tty },
            Some(&observer),
        )
        .await;
        printer.println("");
        match res {
            Ok(()) => Ok(()),
            Err(RunError::Runtime(e)) => Err(CliError::Runtime(e)),
            Err(RunError::Usage(e)) => Err(CliError::usage(e)),
        }
    }
}

/// `--safety` wins over `--yolo` (Go resolves both into `SafetyPolicy`).
fn session_safety(yolo: bool, safety: &str) -> Option<SafetyPolicy> {
    match safety {
        "strict" => Some(SafetyPolicy::Strict),
        "balanced" => Some(SafetyPolicy::Balanced),
        "restricted" => Some(SafetyPolicy::Restricted),
        "autonomous" => Some(SafetyPolicy::Autonomous),
        _ if yolo => Some(SafetyPolicy::Autonomous),
        _ => None,
    }
}

/// Maps the CLI's runtime flags onto the loader's `config.RuntimeConfig`.
fn loader_runtime_config(rc: &RuntimeConfig) -> Result<LoaderRuntimeConfig> {
    let providers = match &rc.providers {
        None => None,
        Some(m) => Some(
            m.iter()
                .map(|(k, v)| {
                    serde_yaml::from_value::<ProviderConfig>(v.clone())
                        .map(|p| (k.clone(), p))
                        .map_err(|e| CliError::Runtime(format!("provider {k:?}: {e}")))
                })
                .collect::<Result<_>>()?,
        ),
    };
    let default_model = rc.default_model.as_ref().map(|(provider, model)| ModelConfig {
        provider: provider.clone(),
        model: model.clone(),
        ..Default::default()
    });
    Ok(LoaderConfig {
        env_files: rc.env_files.clone(),
        models_gateway: rc.models_gateway.clone(),
        default_model,
        global_code_mode: rc.global_code_mode,
        working_dir: rc.working_dir.clone(),
        providers,
        flavors: rc.flavors.clone(),
        hook_pre_tool_use: rc.hooks.pre_tool_use.clone(),
        hook_post_tool_use: rc.hooks.post_tool_use.clone(),
        hook_session_start: rc.hooks.session_start.clone(),
        hook_session_end: rc.hooks.session_end.clone(),
        mcp_oauth_redirect_uri: rc.mcp_oauth_redirect_uri.clone(),
        ..Default::default()
    }
    .into())
}
