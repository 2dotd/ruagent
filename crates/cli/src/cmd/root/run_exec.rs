//! Port of the local-runtime path of `cmd/root/run.go` (`runOrExec`,
//! `loadAgentFrom`, `createLocalRuntimeAndSession`, `handleExecMode`).
//!
//! Staged: the TUI is not ported, so an interactive `run` uses the CLI
//! runner's prompt loop. Remote runtimes, sandboxes, sessions resume
//! (`--session`), `--last` and `--dry-run` fail with a clear error. The
//! `--worktree` family is ported (see `run_worktree`); the session working
//! directory (Go `createSessionRequest(wd)`) is not, so the loaded `wd` is
//! not yet threaded into the session. `--listen` exposes the control plane
//! for the duration of the run (`run_listen.rs`); the run ends with the
//! first response set, so the control plane does not outlive the runner.

use std::io::{BufReader, IsTerminal};
use std::sync::Arc;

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
use super::run_worktree::{
    cleanup_worktree, dispatch_worktree_create, load_team_in_worktree, print_worktree_status,
    WorktreeFlags,
};
use super::run_listen::{start_session_coordinator, CoordinatorWiring, LocalRuntimeServer};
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
                return Err(CliError::not_implemented(
                    &format!("run {name}"),
                    "not ported yet",
                ));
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
        let mut run_config = loader_runtime_config(rc)?;

        // Go run.go :562 — the base directory is the process working
        // directory, which already reflects --working-dir (the gateway
        // pre-run chdirs there). That is what lets --worktree and
        // --working-dir compose: --working-dir selects the repository the
        // worktree is branched from.
        let base_dir = std::env::current_dir().map_err(CliError::Io)?;

        // Go run.go :424-427: --worktree was provided (with or without a
        // value). The clap flag lets users name the worktree
        // (--worktree=my-name); without a value the "auto" sentinel asks
        // for a generated name.
        let wt_flags = WorktreeFlags {
            worktree: ctx.changed.get("worktree") || !f.worktree.is_empty(),
            worktree_name: f.worktree.clone(),
            worktree_pr: f.worktree_pr.clone(),
            worktree_base: f.worktree_base.clone(),
        };

        // Go run.go :553-591 — create the worktree BEFORE loading the team
        // (toolsets capture the working directory when they are built) and
        // load the team with the worktree as its working directory.
        let model_overrides = f.model.clone();
        let prompt_files = f.prompt_file.clone();
        let (team, _wd, created_worktree) = load_team_in_worktree(
            &gctx,
            &wt_flags,
            &base_dir,
            &mut run_config,
            |ctx, run_config| {
                // Clone before the async block: `async move` would move the
                // outer captures, which an FnMut closure may not do.
                let model_overrides = model_overrides.clone();
                let prompt_files = prompt_files.clone();
                let source = source.clone();
                Box::pin(async move {
                    let mut opts = LoadOptions::new()
                        .with_provider_registry(Some(new_default_registry()))
                        .with_model_overrides(model_overrides.clone())
                        .with_prompt_files(prompt_files.clone());
                    // The worktree (if any) rewrote run_config.working_dir;
                    // LoadOptions.working_dir would override it back, so the
                    // settled value is what goes into the loader.
                    if !run_config.config.working_dir.is_empty() {
                        opts = opts.with_working_dir(run_config.config.working_dir.clone());
                    }
                    let loaded = load_with_config(ctx, &source, run_config, opts)
                        .await
                        .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
                    Ok(loaded.team)
                })
            },
        )
        .await?;

        let io = &mut *ctx.io;
        let stdout_tty = std::io::stdout().is_terminal();
        let stdin_tty = std::io::stdin().is_terminal();
        let mut printer = Printer::new(&mut *io.stdout, stdout_tty);

        let Some(team) = team else {
            return Err(CliError::Runtime("agent file produced no team".into()));
        };

        // Go run.go :580-591 — announce the worktree and fire its
        // worktree_create hooks before the session exists.
        if let Some(wt) = &created_worktree {
            print_worktree_status(&mut printer, wt);
            dispatch_worktree_create(&gctx, &mut printer, &team, &f.agent, wt).await?;
        }

        let rt = Arc::new(
            LocalRuntime::builder((*team).clone())
                .with_current_agent(f.agent.clone())
                .build()
                .map_err(|e| CliError::Runtime(format!("creating runtime: {e}")))?,
        );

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
        let mut reader = BufReader::new(&mut *io.stdin);

        // Go run.go: startSessionCoordinator wires the recall path and, with
        // --listen, exposes the control plane before the UI starts. The
        // App-side wiring of the returned opt is deferred (see run_listen).
        let coordinator = start_session_coordinator(
            &gctx,
            Some(&mut printer),
            Arc::new(LocalRuntimeServer::new(Arc::clone(&rt))),
            sess.clone(),
            CoordinatorWiring {
                listen_addr: f.listen.clone(),
                run_config,
                working_dir_root: f.session_workingdir_root.clone(),
                agent_name: f.agent.clone(),
                run_registry: None,
            },
        )
        .await?;

        let res = runner::run(
            &gctx,
            &mut printer,
            &cfg,
            &*rt,
            sess,
            messages,
            Input { reader: &mut reader, is_tty: stdin_tty },
            Some(&observer),
        )
        .await;
        printer.println("");

        // Go run.go :601-606 — non-interactive (--exec) runs never clean up
        // the worktree: there is no safe moment to prompt, and silently
        // discarding work would be surprising. The worktree is left in
        // place for later inspection. The TUI is not ported, so the runner's
        // prompt loop stands in for the interactive path.
        let use_tui = !f.exec && (f.force_tui || stdout_tty);
        if use_tui && res.is_ok() {
            if let Some(wt) = &created_worktree {
                // Go run.go :675-687 — the interactive session is over; a
                // fresh context because the run may have exited via a
                // cancelled ctx (Ctrl-C), which would otherwise abort the
                // prompt and the git commands.
                let fresh = Context::background();
                cleanup_worktree(&fresh, &mut printer, wt, &mut reader).await;
            }
        }
        // Go defers cleanup = detachOnClose(cleanup, detachCoordinator) to
        // the TUI; the runner's run is finite, so the same teardown runs
        // when it ends: detach before registry cleanup (detachOnClose's
        // order), then stop serving.
        coordinator.detach().await;
        coordinator.cleanup_registry();
        coordinator.stop_serving();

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
    let default_model = rc
        .default_model
        .as_ref()
        .map(|(provider, model)| ModelConfig {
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
