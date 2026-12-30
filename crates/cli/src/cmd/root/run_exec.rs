//! Port of the local-runtime path of `cmd/root/run.go` (`runOrExec`,
//! `loadAgentFrom`, `createLocalRuntimeAndSession`, `handleExecMode`,
//! `execCLIConfig`), the session-request payload of `cmd/root/payload.go`,
//! the local backend's session store of `cmd/root/backend.go`
//! (`sessionStore`), the `--fake` cassette proxy of `cmd/root/record.go`
//! and the session-ref resolution of `pkg/session/store.go`.
//!
//! Staged: the TUI is not ported, so an interactive `run` uses the CLI
//! runner's prompt loop. The `--remote` path dispatches to `run_remote`
//! (the remote runtime); `--sandbox` dispatches to `sandbox::run_in_sandbox`
//! (`--cloud` is not ported); `--fake`/`--record` go through `record.rs`.
//! Global-permissions merging and the keep-awake/snapshot
//! builtin opts are not ported, and `applyStoredModelOverrides` is a no-op
//! (model switching is not wired) — see docs/port/cli.md. The `--worktree`
//! family is ported (see `run_worktree`); `--listen` exposes the control
//! plane for the duration of the run (`run_listen.rs`).

use std::io::{BufReader, IsTerminal, Read};
use std::sync::Arc;

use ruagent_app::app::{App, Opt as AppOpt};
use ruagent_config::latest::{ModelConfig, ProviderConfig};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{RunConfig as LoaderConfig, RuntimeConfig as LoaderRuntimeConfig};
use ruagent_core::Context;
use ruagent_runtime::agent::Agent;
use ruagent_runtime::runtime::payload::CreateSessionRequest;
use ruagent_runtime::runtime::{Event, LocalRuntime, LocalRuntimeBuilder, Runtime};
use ruagent_runtime::session::store::{is_not_found, SqliteSessionStore, Store};
use ruagent_runtime::session::{SafetyPolicy, Session};
use ruagent_runtime::team::Team;
use ruagent_sandbox::Options as SandboxOptions;
use ruagent_teamloader::load::load_with_config;

use super::flags::{first_arg, session_db_path, RuntimeConfig};
use super::program_resume::{with_program_resume, ResumeReporter};
use super::run::{parse_on_event_flags, runtime_opts, RunCmd, RunExecFlags};
use super::run_event_hooks::EventHooks;
use super::run_listen::{start_session_coordinator, CoordinatorWiring, LocalRuntimeServer};
use super::run_state::{alias_options, effective_new_session_safety, RunFlags};
use super::run_worktree::{
    cleanup_worktree, dispatch_worktree_create, load_team_in_worktree, print_worktree_status,
    WorktreeFlags,
};
use super::sandbox::{resolve_sandbox_default, run_in_sandbox, RunFlagSet};
use super::sandbox_cloud::validate_sandbox_options;
use super::Ctx;
use crate::error::{CliError, Result};
use crate::runner::printer::Printer;
use crate::runner::{self, Input, RunError};
use crate::userconfig;

pub(super) const APP_NAME: &str = "ruagent";

/// Go `resumeReporterKey`: the reporter of this run plus the strictly read
/// user hooks it requires.
#[derive(Clone)]
struct ResumeSlot {
    reporter: Arc<ResumeReporter>,
    hooks: Option<ruagent_config::latest::HooksConfig>,
}

impl RunCmd {
    /// Go `runOrExec` for a local agent file.
    pub(super) fn exec_local(&self, ctx: &mut Ctx<'_, '_>, rc: &RuntimeConfig) -> Result<()> {
        let f = &self.flags;
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;

        // Go run.go:350-382: --agent-picker chooses the agent up front, so
        // its own sandbox/alias defaults apply as if passed positionally.
        let mut picked_lean = None;
        let picked_args;
        let positional: &[String] = if ctx.changed.get("agent_picker") {
            use super::agent_picker::{parse_agent_picker_refs, select_agent_ref, Selection};
            let refs = parse_agent_picker_refs(&f.agent_picker);
            super::run::apply_theme(&f.theme);
            // Seed the checkbox with the lean state the run would use.
            let initial_lean = f.lean
                || (!ctx.changed.get("lean")
                    && ruagent_platform::userconfig::get().lean
                    && !f.tour);
            let env: ruagent_platform::environment::DynProvider = std::sync::Arc::new(
                super::debug_oauth::EnvBridge(rc.env_provider().map_err(CliError::Runtime)?),
            );
            let selection = tokio_rt
                .block_on(select_agent_ref(
                    &ctx.context,
                    &refs,
                    &env,
                    initial_lean,
                    &rc.flavors,
                ))
                .map_err(CliError::Runtime)?;
            match selection {
                Selection::Cancelled => {
                    let mut printer =
                        Printer::new(&mut *ctx.io.stdout, std::io::stdout().is_terminal());
                    printer.println("Agent selection cancelled.");
                    return Ok(());
                }
                Selection::StartBoard => {
                    drop(tokio_rt);
                    return super::board::BoardCmd {}.run(ctx);
                }
                Selection::Agent { agent_ref, lean } => {
                    // The checkbox is explicit: it wins over --lean and the
                    // user-config default.
                    picked_lean = Some(lean);
                    picked_args = std::iter::once(agent_ref)
                        .chain(self.args.iter().cloned())
                        .collect::<Vec<_>>();
                    &picked_args
                }
            }
        } else {
            &self.args
        };

        // Go runRunCommand (run.go:384-422): with no positional ref,
        // discover the project default config; resolve the alias /
        // runtime-declared sandbox opt-in (an explicit --sandbox always
        // wins), announce the discovered config, then dispatch a sandboxed
        // run before anything else is loaded. An empty ref falls through
        // to the built-in default agent.
        let (args, discovered) = if f.cloud {
            (positional.to_vec(), false)
        } else {
            f.discover_run_agent_args(positional)
        };
        let mut sandbox = f.sandbox;
        if !ctx.changed.get("sandbox") && !f.cloud {
            sandbox = tokio_rt
                .block_on(resolve_sandbox_default(
                    &ctx.context,
                    first_arg(&args),
                    f.sandbox,
                    &rc.flavors,
                ))
                .0;
        }
        if discovered {
            let line = format!("Using project config: {}", first_arg(&args));
            // Go prints via the CLI printer, or to stderr under --last.
            if f.last {
                writeln!(ctx.io.stderr, "{line}")?;
            } else {
                let mut printer =
                    Printer::new(&mut *ctx.io.stdout, std::io::stdout().is_terminal());
                printer.println(&line);
            }
        }
        // `validate` already rejected --cloud with --sandbox=false.
        sandbox |= f.cloud;
        let flag_set = RunFlagSet::new(ctx.changed.0);
        let mut opts = SandboxOptions {
            cloud: f.cloud,
            template: String::new(),
            workload: f.sandbox_kit.clone(),
            kits: f.kit.clone(),
            kit_args: f.kit_arg.clone(),
            ttl: f.sandbox_ttl,
        };
        validate_sandbox_options(&flag_set, sandbox, &opts)?;
        if sandbox {
            if ctx.changed.get("worktree") || ctx.changed.get("worktree_pr") {
                return Err(CliError::usage(
                    "--worktree/--worktree-pr cannot be combined with a sandboxed run",
                ));
            }
            if flag_set.changed("template") || (!opts.cloud && opts.workload.is_empty()) {
                opts.template = f.template.clone();
            }
            let run_config = loader_runtime_config(rc)?;
            let io = &mut *ctx.io;
            return tokio_rt.block_on(run_in_sandbox(
                &ctx.context,
                &flag_set,
                &mut *io.stdout,
                &mut *io.stderr,
                &args,
                &run_config,
                f.no_kit,
                &opts,
            ));
        }

        // Go runOrExec (run.go:469): the user config is loaded once and
        // fails loudly — falling back to defaults here would silently drop
        // the user's settings (safety, permissions, hooks) and alias
        // options, and an invalid settings/alias safety value must surface
        // as a clear validation error, not a quiet reset.
        let user_cfg = userconfig::load()
            .map_err(|e| CliError::Runtime(format!("loading user config: {e}")))?;
        let agent_ref = positional.first().map(String::as_str).unwrap_or("");
        let mut flags = RunFlags::from_cli(f, &ctx.changed, &rc.working_dir);
        if let Some(lean) = picked_lean {
            flags.lean = lean;
            flags.lean_changed = true;
        }
        // Apply global user settings first (lowest priority); alias options
        // next, which outrank them (run.go:474-495).
        flags.apply_user_settings(&user_cfg.get_settings());
        if let Some(alias) = alias_options(&user_cfg, agent_ref) {
            flags.apply_alias_options(&alias);
        }

        // Go runRunCommand (run.go:437) + runOrExec (run.go:479-485): attach
        // the resume reporter; a failed strict hooks read keeps the run but
        // never advertises an unsafe resume.
        let use_tui = !f.exec && (f.force_tui || std::io::stdout().is_terminal());
        if let Some(reporter) = with_program_resume(
            &ctx.context,
            tokio_rt.handle(),
            f,
            &ctx.changed,
            rc,
            &args,
            use_tui,
        ) {
            if let Ok(hooks) = super::resume_preflight::resume_hooks() {
                ctx.context = ctx.context.with_value(ResumeSlot { reporter, hooks });
            }
        }

        let agent_file = first_arg(&args).to_string();
        let messages: Vec<String> = args.iter().skip(1).cloned().collect();

        tokio_rt.block_on(self.exec_async(ctx, rc, flags, &agent_file, &messages))
    }

    #[allow(clippy::too_many_arguments)]
    async fn exec_async(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: &RuntimeConfig,
        flags: RunFlags,
        agent_file: &str,
        messages: &[String],
    ) -> Result<()> {
        // Go run.go:529 (`selectBackend`): --remote swaps the local backend
        // for the remote one — the server owns the team, so none of the
        // local load (fake proxy, team load, session store, worktree) runs.
        if !self.flags.remote.is_empty() {
            return self.exec_remote(ctx, rc, flags, agent_file, messages).await;
        }

        // Go runOrExec (run.go:502-512): --fake replays AI responses from a
        // cassette through a local proxy; making it the models gateway routes
        // model traffic through it. Deviation: Go's evaluator transport
        // wrapper (record.go:22-24) has no Rust counterpart — the gateway
        // override sends evaluator traffic to the proxy as well.
        let mut gateway = rc.models_gateway.clone();
        let fake = super::record::setup_fake_proxy(
            &self.flags.fake,
            self.flags.fake_stream.max(0) as u64,
            &mut gateway,
        )
        .await?;
        // Go run.go:513-525: --record captures AI traffic through a proxy
        // whose upstream is the configured gateway.
        let (cassette, record) =
            super::record::setup_recording_proxy(&self.flags.record, &mut gateway).await?;
        if record.is_some() {
            // statusOut: stdout, or stderr under --last.
            let status_out = if self.flags.last {
                ctx.err()
            } else {
                ctx.out()
            };
            writeln!(status_out, "Recording mode enabled, cassette: {cassette}")?;
        }
        let gateway = (gateway != rc.models_gateway).then_some(gateway);
        let res = self
            .exec_backend(ctx, rc, flags, agent_file, messages, gateway, &cassette)
            .await;
        if let Some(proxy) = &record {
            if let Err(e) = proxy.cleanup().await {
                tracing::error!(error = %e, "Failed to cleanup recording proxy");
            }
        }
        if let Some(proxy) = &fake {
            if let Err(e) = proxy.cleanup().await {
                // Go logs cleanup failures and continues.
                tracing::error!(error = %e, "Failed to cleanup fake proxy");
            }
        }
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn exec_backend(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: &RuntimeConfig,
        flags: RunFlags,
        agent_file: &str,
        messages: &[String],
        gateway_override: Option<String>,
        cassette_path: &str,
    ) -> Result<()> {
        let f = &self.flags;
        let gctx = ctx.context.clone();

        let source = resolve(agent_file, None, &ResolveOptions::default())
            .map_err(|e| CliError::Runtime(e.to_string()))?;
        let mut run_config = loader_runtime_config(rc)?;
        // Go runOrExec (run.go:479-485): an advertised resume must re-run
        // with the strictly read user hooks.
        let resume = gctx.value::<ResumeSlot>().cloned();
        let mut resume_opened = false;
        if let Some(slot) = &resume {
            run_config.config.global_hooks = slot.hooks.clone();
        }
        let resume = resume.map(|s| s.reporter);
        if let Some(url) = gateway_override {
            // Go record.go: the fake/recording proxy becomes the models gateway.
            run_config.models_gateway = url;
        }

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
        let model_overrides = flags.model_overrides.clone();
        let prompt_files = f.prompt_file.clone();
        // The rest of the LoadResult feeds Go bootstrap.RuntimeOpts.
        let loaded_slot: Arc<std::sync::Mutex<Option<ruagent_teamloader::loader::LoadResult>>> =
            Arc::default();
        let (team, wd, created_worktree) = load_team_in_worktree(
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
                let loaded_slot = loaded_slot.clone();
                Box::pin(async move {
                    // Go run.go:1000 `append(loaderdefaults.Opts(), ...)`.
                    let mut opts = ruagent_teamloader::defaults::opts()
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
                    let team = loaded.team.clone();
                    *loaded_slot.lock().unwrap() = Some(loaded);
                    Ok(team)
                })
            },
        )
        .await?;

        let stdout_tty = std::io::stdout().is_terminal();

        let Some(team) = team else {
            return Err(CliError::Runtime("agent file produced no team".into()));
        };

        // Go backend.go sessionStore: the local backend opens the sqlite
        // store from the resolved --session-db path when the backend is
        // selected — before the dry-run check — so even a dry run
        // initializes the database. --session resume and relative refs
        // resolve against this store.
        let session_db = session_db_path(&f.session_db)
            .to_string_lossy()
            .into_owned();
        let store: Arc<dyn Store> = Arc::new(
            SqliteSessionStore::open(&session_db)
                .map_err(|e| CliError::Runtime(format!("creating session store: {e}")))?,
        );

        if f.dry_run {
            // Go runOrExec (run.go:539): a dry run initializes the team but
            // runs nothing — no session, no worktree hooks, no runner. Go's
            // stopToolSets has no Rust toolsets to stop yet. statusOut is
            // the stdout printer, or the stderr diagnostics printer when
            // --last keeps stdout machine-readable.
            let mut status = if f.last {
                Printer::new(&mut *ctx.io.stderr, stdout_tty)
            } else {
                Printer::new(&mut *ctx.io.stdout, stdout_tty)
            };
            status.println("Dry run mode enabled. Agent initialized but will not execute.");
            return Ok(());
        }

        let io = &mut *ctx.io;
        let stdin_tty = std::io::stdin().is_terminal();
        let mut printer = Printer::new(&mut *io.stdout, stdout_tty);

        // Go run.go :580-591 — announce the worktree and fire its
        // worktree_create hooks before the session exists.
        if let Some(wt) = &created_worktree {
            print_worktree_status(&mut printer, wt);
            dispatch_worktree_create(&gctx, &mut printer, &team, &f.agent, wt).await?;
        }

        // Go createSessionRequest(wd): the worktree directory when one was
        // created, otherwise the configured --working-dir.
        let session_working_dir = if created_worktree.is_some() {
            wd.to_string_lossy().into_owned()
        } else {
            rc.working_dir.clone()
        };

        // Go createSessionRequest (payload.go:24): SafetyPolicy carries the
        // user-owned mode only; author-declared YAML defaults are resolved
        // when the fresh session is built. SessionDB/ResumeSessionID carry
        // the resolved --session-db path and the --session ref.
        let req = CreateSessionRequest {
            agent_name: f.agent.clone(),
            tools_approved: flags.auto_approve,
            safety_policy: flags.user_safety_policy(),
            hide_tool_results: flags.hide_tool_results,
            session_db,
            resume_session_id: f.session.clone(),
            working_dir: session_working_dir,
            ..Default::default()
        };
        // Go payload.go SafetyExplicit (json:"-", so it stays CLI-side):
        // resuming a stored session only honours explicitly passed flags.
        let safety_explicit = !flags.explicit_cli_safety().is_legacy();
        let loaded = loaded_slot.lock().unwrap().take();
        let (rt, sess) =
            create_local_runtime_and_session_with(&team, &req, store, safety_explicit, |builder| {
                match &loaded {
                    // Go run.go createLocalRuntimeAndSession: bootstrap.RuntimeOpts.
                    Some(loaded) => ruagent_teamloader::bootstrap::runtime_opts(loaded, builder),
                    None => builder,
                }
            })
            .await?;
        let rt = Arc::new(rt);

        // Go handleExecMode (run.go:1145): a read-only session needs the TUI
        // to display anything.
        let use_tui = !f.exec && (f.force_tui || stdout_tty);
        // Go reads f.lean after applyUserSettings/alias options and the
        // picker; RunFlags carries that resolved value.
        let use_lean_tui = flags.lean;
        let use_any_tui = use_tui || use_lean_tui;
        if f.session_read_only && !use_any_tui {
            return Err(CliError::usage(
                "--session-read-only cannot be used with --exec: there is nothing to display without a TUI",
            ));
        }
        let cfg = exec_cli_config(f, &sess);
        let sess_wd = sess.working_dir.clone();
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

        let res = if use_lean_tui {
            // Go cmd/root/run.go:640-665 & :1257-1295 (`runLeanTUI`).
            run_lean_tui(
                &gctx,
                f,
                rt.clone(),
                sess.clone(),
                &sess_wd,
                messages,
                &mut reader,
            )
            .await
        } else if use_tui {
            // Go run.go:662: --record wraps the TUI in the test recorder.
            let record = (!cassette_path.is_empty()).then(|| super::record_tui::RecordTui {
                cassette_path: cassette_path.to_string(),
                agent_file: agent_file.to_string(),
            });
            // Go run.go:648: wire the resume reporter once its store opens.
            let mut extra = Vec::new();
            if let Some(r) = &resume {
                if !flags.lean
                    && cassette_path.is_empty()
                    && f.fake.is_empty()
                    && r.open_store().is_ok()
                {
                    extra.push(r.tui_option(true));
                    resume_opened = true;
                }
            }
            let res = run_full_tui(
                &gctx,
                f,
                rt.clone(),
                sess.clone(),
                &sess_wd,
                messages,
                &mut reader,
                record.as_ref(),
                extra,
            )
            .await;
            if resume_opened {
                if let Some(r) = &resume {
                    r.close_store();
                }
            }
            res
        } else {
            let r = runner::run(
                &gctx,
                &mut printer,
                &cfg,
                &*rt,
                sess,
                messages,
                Input {
                    reader: &mut reader,
                    is_tty: stdin_tty,
                },
                Some(&observer),
            )
            .await;
            // Go run.go handleExecMode prints nothing after cli.Run; the newline
            // only terminates the interactive prompt loop's last "> " line.
            if !f.exec {
                printer.println("");
            }
            r
        };

        // Go run.go :601-606 — non-interactive (--exec) runs never clean up
        // the worktree: there is no safe moment to prompt, and silently
        // discarding work would be surprising. The worktree is left in
        // place for later inspection.
        if use_any_tui && res.is_ok() {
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

/// Go `(*runExecFlags).createLocalRuntimeAndSession` with `buildSessionOpts`
/// (run.go:1334) and `effectiveNewSessionSafety` (run.go:1358). Deviations:
/// the global-permissions merge and the builtin keep-awake/snapshot opts are
/// not ported, and `applyStoredModelOverrides` is a no-op because model
/// switching is not wired (docs/port/cli.md).
///
/// `safety_explicit` carries Go's `CreateSessionRequest.SafetyExplicit`
/// (json:"-", so the runtime payload omits it): only an explicit CLI
/// --safety/--yolo may override a resumed session's stored mode.
#[cfg(test)]
pub(super) async fn create_local_runtime_and_session(
    team: &Team,
    req: &CreateSessionRequest,
    store: Arc<dyn Store>,
    safety_explicit: bool,
) -> Result<(LocalRuntime, Session)> {
    create_local_runtime_and_session_with(team, req, store, safety_explicit, |b| b).await
}

/// [`create_local_runtime_and_session`] with extra runtime options (Go: the
/// `bootstrap.RuntimeOpts` appended to the runtime opts).
pub(super) async fn create_local_runtime_and_session_with(
    team: &Team,
    req: &CreateSessionRequest,
    store: Arc<dyn Store>,
    safety_explicit: bool,
    configure: impl FnOnce(LocalRuntimeBuilder) -> LocalRuntimeBuilder,
) -> Result<(LocalRuntime, Session)> {
    // Go t.AgentOrDefault(req.AgentName).
    let agt = if req.agent_name.is_empty() {
        team.default_agent()
    } else {
        team.agent(&req.agent_name)
    }
    .map_err(|e| CliError::Runtime(format!("{e:#}")))?;
    let rt = build_local_runtime(team, agt.name(), store.clone(), &req.working_dir, configure)?;

    let sess = if !req.resume_session_id.is_empty() {
        // Resolve relative session references (e.g., "-1" for the last
        // session), then load.
        let resolved_id = resolve_session_id(store.as_ref(), &req.resume_session_id)
            .await
            .map_err(|e| {
                CliError::Runtime(format!(
                    "resolving session {:?}: {e}",
                    req.resume_session_id
                ))
            })?;
        match store.get_session(&resolved_id).await {
            Ok(mut sess) => {
                // Only an explicit CLI flag (--safety / --yolo, both resolved
                // into req.SafetyPolicy with --safety winning) may override
                // the mode a resumed session carries: alias options, user
                // settings and author-declared YAML defaults are defaults
                // for NEW sessions and must never replace persisted state.
                // Without an explicit flag the stored state is left
                // untouched — a plain resume must not reset ToolsApproved
                // out from under a stored autonomous policy.
                if safety_explicit && !req.safety_policy.is_legacy() {
                    sess.set_safety_policy(req.safety_policy);
                }
                sess.hide_tool_results = req.hide_tool_results;
                // Go applyStoredModelOverrides: model switching is not wired.
                sess
            }
            // An explicit, caller-chosen ID that doesn't exist yet: create
            // the session with that ID rather than failing. A relative ref
            // (-1, -2, ...) never lands here: it must resolve against
            // existing sessions.
            Err(e) if is_not_found(&e) && !is_relative_session_ref(&req.resume_session_id) => {
                build_session_opts(agt.as_ref(), team, req).with_id(resolved_id)
            }
            Err(e) => {
                return Err(CliError::Runtime(format!(
                    "loading session {:?}: {e}",
                    resolved_id
                )));
            }
        }
    } else {
        // Session is stored lazily on first UpdateSession call (when content
        // is added); this avoids creating empty sessions in the database.
        build_session_opts(agt.as_ref(), team, req)
    };
    Ok((rt, sess))
}

/// The runtime half of [`create_local_runtime_and_session_with`]: hook
/// executors plus the runtime options, shared with the `--resume-instance`
/// tab restore (Go `buildInstanceTabRuntime`).
pub(super) fn build_local_runtime(
    team: &Team,
    agent_name: &str,
    store: Arc<dyn Store>,
    working_dir: &str,
    configure: impl FnOnce(LocalRuntimeBuilder) -> LocalRuntimeBuilder,
) -> Result<LocalRuntime> {
    // Go NewLocalRuntime → buildHooksExecutors: one hook executor per agent
    // over the runtime working dir, with the stock builtin registry. The
    // Rust builder takes hooks from the outside instead, so the CLI wires
    // them here.
    let hook_registry = Arc::new(ruagent_hooks::Registry::new());
    ruagent_hooks::builtins::register_runtime(&hook_registry)
        .map_err(|e| CliError::Runtime(format!("registering hook builtins: {e}")))?;
    // Go NewLocalRuntime registers the evaluator hook factory on the
    // runtime registry (runtime.go:853); the CLI builds the registry here,
    // so the registration moves with it.
    ruagent_runtime::runtime::evaluator_usage::register_evaluator_hook(&hook_registry, team);
    let hooks = Arc::new(
        ruagent_runtime::runtime::hooks_executor::HooksExecutors::new(
            team,
            working_dir,
            None,
            Some(hook_registry),
        ),
    );

    let rt = configure(runtime_opts(team, store.clone(), agent_name, working_dir))
        .with_hooks(hooks)
        .build()
        .map_err(|e| CliError::Runtime(format!("creating runtime: {e}")))?;
    Ok(rt)
}

/// Go `(*runExecFlags).buildSessionOpts` (run.go:1334). WithToolsApproved
/// before the safety policy so a resolved safety policy wins over the legacy
/// yolo boolean; an empty (Legacy) policy is a no-op and leaves the
/// yolo-derived state alone.
fn build_session_opts(agt: &Agent, team: &Team, req: &CreateSessionRequest) -> Session {
    let mut sess = Session::new()
        .with_max_iterations(agt.max_iterations())
        .with_max_consecutive_tool_calls(agt.max_consecutive_tool_calls())
        .with_max_old_tool_call_tokens(agt.max_old_tool_call_tokens())
        .with_max_tool_result_tokens(agt.max_tool_result_tokens())
        .with_tools_approved(req.tools_approved)
        .with_hide_tool_results(req.hide_tool_results)
        .with_working_dir(req.working_dir.clone());
    let policy = effective_new_session_safety(req, Some(agt), Some(team));
    if !policy.is_legacy() {
        sess.set_safety_policy(policy);
    }
    sess
}

/// Go `(*runExecFlags).execCLIConfig` (run.go:1167). AutoApprove is derived
/// from the session's resolved safety mode rather than the raw --yolo flag:
/// when a legacy yolo boolean and a typed safety default coexist
/// (settings/alias), the typed mode wins for the session, and
/// max-iteration auto-extension must match that resolved mode.
pub(super) fn exec_cli_config(f: &RunExecFlags, sess: &Session) -> runner::Config {
    runner::Config {
        app_name: APP_NAME.into(),
        attachment_path: f.attach.clone(),
        auto_approve: sess.get_safety_policy() == SafetyPolicy::Autonomous,
        hide_tool_calls: f.hide_tool_calls,
        output_json: f.json,
        last: f.last,
    }
}

/// Go `cmd/root/run.go` `readInitialMessage`: returns the first positional
/// message (reading stdin when it is `"-"`), or `None` when none was passed.
fn read_initial_message(
    messages: &[String],
    stdin: &mut impl Read,
) -> std::result::Result<Option<String>, RunError> {
    let Some(first) = messages.first() else {
        return Ok(None);
    };
    if first == "-" {
        let mut buf = String::new();
        stdin
            .read_to_string(&mut buf)
            .map_err(|e| RunError::Runtime(format!("failed to read from stdin: {e}")))?;
        return Ok(Some(buf));
    }
    Ok(Some(first.clone()))
}

/// Go `cmd/root/run.go` `runLeanTUI` (`run.go:1257-1295`): builds `App` and
/// drives `ruagent_leantui::run`. Takes any [`Runtime`] so the `--remote`
/// path ([`super::run_remote`]) shares the dispatch.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_lean_tui(
    ctx: &Context,
    f: &RunExecFlags,
    rt: Arc<dyn Runtime>,
    sess: ruagent_runtime::session::SharedSession,
    sess_working_dir: &str,
    messages: &[String],
    stdin: &mut impl Read,
) -> std::result::Result<(), RunError> {
    let mut opts = Vec::new();
    if let Some(gen) = rt.title_generator(ctx) {
        opts.push(AppOpt::with_title_generator(Arc::new(gen)));
    }
    let app = App::new(ctx, rt, sess, opts);

    let first_message = read_initial_message(messages, stdin)?;
    let queued_messages = if messages.len() > 1 {
        messages[1..].to_vec()
    } else {
        Vec::new()
    };

    let wd = if sess_working_dir.is_empty() {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        sess_working_dir.to_string()
    };

    let settings = ruagent_platform::userconfig::get();
    let render_images = settings.get_render_images();
    let show_banner = settings.get_show_banner();

    ruagent_leantui::run(
        ctx,
        ruagent_leantui::Config {
            app,
            working_dir: wd,
            cleanup: None,
            history: None,
            first_message,
            first_message_attachment: f.attach.clone(),
            queued_messages,
            app_name: f.app_name.clone(),
            disabled_commands: f.disable_commands.clone(),
            render_images: Some(render_images),
            show_banner: Some(show_banner),
            banner: None,
        },
    )
    .await
    .map_err(|e| RunError::Runtime(format!("{e:#}")))
}

/// Go `cmd/root/run.go` full TUI path: builds `App` + `AppTuiAdapter` and
/// drives `ruagent_tui::tui::run`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_full_tui(
    ctx: &Context,
    f: &RunExecFlags,
    rt: Arc<dyn Runtime>,
    sess: ruagent_runtime::session::SharedSession,
    sess_working_dir: &str,
    messages: &[String],
    stdin: &mut impl Read,
    record: Option<&super::record_tui::RecordTui>,
    extra_tui_opts: Vec<ruagent_tui::tui::TuiOption>,
) -> std::result::Result<(), RunError> {
    let mut opts = Vec::new();
    if let Some(gen) = rt.title_generator(ctx) {
        opts.push(AppOpt::with_title_generator(Arc::new(gen)));
    }
    if let Some(first) = read_initial_message(messages, stdin)? {
        opts.push(AppOpt::first_message(first));
    }
    if !f.attach.is_empty() {
        opts.push(AppOpt::first_message_attachment(f.attach.clone()));
    }
    if messages.len() > 1 {
        opts.push(AppOpt::queued_messages(messages[1..].to_vec()));
    }
    let app = App::new(ctx, rt, sess, opts);
    let tui_app = ruagent_app::tui_adapter::AppTuiAdapter::into_tui_app(app);

    let wd = if sess_working_dir.is_empty() {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        sess_working_dir.to_string()
    };

    let settings = ruagent_platform::userconfig::get();
    let show_banner = settings.get_show_banner();
    let mut tui_opts = vec![
        ruagent_tui::tui::with_app_name(f.app_name.clone()),
        ruagent_tui::tui::with_disabled_commands(f.disable_commands.clone()),
        ruagent_tui::tui::with_show_banner_opt(show_banner),
    ];
    // Go run.go:645.
    if record.is_some() || !f.fake.is_empty() {
        tui_opts.push(ruagent_tui::tui::with_cassette_mode());
    }
    tui_opts.extend(extra_tui_opts);

    let Some(record) = record else {
        return ruagent_tui::tui::run(ctx, None, tui_app, wd, None, tui_opts)
            .await
            .map_err(|e| RunError::Runtime(format!("{e:#}")));
    };
    let mut rec = ruagent_tui::tui::run_wrapped(
        ctx,
        None,
        tui_app,
        wd,
        None,
        tui_opts,
        super::record_tui::wrap,
    )
    .await
    .map_err(|e| RunError::Runtime(format!("{e:#}")))?;
    super::record_tui::finish(&mut std::io::stdout(), &mut rec, record);
    Ok(())
}

/// Go `session.parseRelativeSessionRef` (pkg/session/store.go:44-58):
/// `Some(offset)` for "-1", "-2", ... Ported into the CLI because the
/// runtime crate's session store has no ref resolution; move it down when
/// the runtime crate claims it.
fn parse_relative_session_ref(ref_: &str) -> Option<i64> {
    let rest = ref_.strip_prefix('-')?;
    let n: i64 = rest.parse().ok()?;
    // Go: `n >= 0` is not a relative ref, so "-0" is an explicit ID.
    (n > 0).then_some(n)
}

/// Go `session.IsRelativeSessionRef`.
fn is_relative_session_ref(ref_: &str) -> bool {
    parse_relative_session_ref(ref_).is_some()
}

/// Go `session.ResolveSessionID` (pkg/session/store.go:65-83): resolves a
/// session reference to an actual session ID. Relative refs ("-1" = last
/// session) resolve against the store's summaries; anything else passes
/// through unchanged.
pub(super) async fn resolve_session_id(
    store: &dyn Store,
    ref_: &str,
) -> std::result::Result<String, String> {
    let Some(offset) = parse_relative_session_ref(ref_) else {
        return Ok(ref_.to_string());
    };
    let summaries = store
        .get_session_summaries()
        .await
        .map_err(|e| format!("getting session summaries: {e}"))?;
    let index = offset as usize - 1;
    if index >= summaries.len() {
        return Err(format!(
            "session offset {offset} out of range (have {} sessions)",
            summaries.len()
        ));
    }
    Ok(summaries[index].id.clone())
}

/// Maps the CLI's runtime flags onto the loader's `config.RuntimeConfig`.
/// Shared with `serve` (a2a; api, where Go's runAPICommand maps the same flags
/// through `config.RuntimeConfig`; mcp, which adds its own MCP overrides).
pub(crate) fn loader_runtime_config(rc: &RuntimeConfig) -> Result<LoaderRuntimeConfig> {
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
    let mut loader_config: LoaderRuntimeConfig = LoaderConfig {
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
    .into();
    // Go addRuntimeConfigFlags installs the checked-in models.dev snapshot as
    // the final fallback, so a cold cache and failed fetch still leave the CLI
    // with a usable offline catalog.
    loader_config.models_dev_fallback = Some(Arc::new(|| {
        Some(ruagent_platform::modelsdev::embedded::snapshot().to_store())
    }));
    Ok(loader_config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::FromArgMatches;

    use ruagent_config::latest::SafetyMode;
    use ruagent_runtime::session::store::InMemorySessionStore;
    use ruagent_runtime::testutil::FakeProvider;

    /// The team of Go `newSessionTestLoadResult`: a single "root" agent.
    fn test_team() -> Team {
        let agt = Agent::builder("root", "instructions")
            .with_model(FakeProvider::new("p/base"))
            .build();
        Team::new(vec![agt])
    }

    /// Go `newSafetyTestLoadResult`: a two-agent team carrying
    /// author-declared safety defaults — "root" gets `root_safety`,
    /// "other" declares none, and the team carries the config-wide
    /// `runtime.safety` default.
    fn safety_test_team(root_safety: SafetyMode, runtime_safety: SafetyMode) -> Team {
        let root = Agent::builder("root", "instructions")
            .with_model(FakeProvider::new("p/base"))
            .with_safety(root_safety)
            .build();
        let other = Agent::builder("other", "instructions")
            .with_model(FakeProvider::new("p/base"))
            .build();
        Team::new(vec![root, other]).with_runtime_safety(runtime_safety)
    }

    fn mem_store() -> Arc<InMemorySessionStore> {
        Arc::new(InMemorySessionStore::new())
    }

    /// A `RunExecFlags` with default flag values plus `args`, parsed through
    /// the real CLI (the struct has no `Default` derive).
    fn run_flags(args: &[&str]) -> RunExecFlags {
        let m = crate::cmd::root::build_command()
            .try_get_matches_from(
                std::iter::once("ruagent")
                    .chain(std::iter::once("run"))
                    .chain(args.iter().copied()),
            )
            .unwrap();
        let sub = m.subcommand_matches("run").unwrap().clone();
        RunCmd::from_arg_matches(&sub).unwrap().flags
    }

    /// Go `TestCreateLocalRuntimeAndSession_ExplicitUnknownIDCreatesWithThatID`:
    /// an explicit --session ID that doesn't exist yet creates a session
    /// with that exact ID instead of failing, so a caller can own the ID
    /// across runs.
    #[tokio::test]
    async fn explicit_unknown_id_creates_with_that_id() {
        let store = mem_store();
        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "board-card-42".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store.clone(), false)
            .await
            .unwrap();
        assert_eq!(sess.id, "board-card-42");

        // Not persisted yet: creation stays lazy until first content.
        let err = store.get_session("board-card-42").await.unwrap_err();
        assert!(is_not_found(&err), "{err}");
    }

    /// Go `TestCreateLocalRuntimeAndSession_ExplicitExistingIDResumes`.
    #[tokio::test]
    async fn explicit_existing_id_resumes() {
        let store = mem_store();
        store
            .add_session(&Session::new().with_id("existing"))
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, false)
            .await
            .unwrap();
        assert_eq!(sess.id, "existing");
    }

    /// Go `TestCreateLocalRuntimeAndSession_FreshSessionSafetyResolution`:
    /// a fresh session resolves its safety mode from the user-owned request
    /// value first, then the selected agent's author default, then the
    /// config-wide runtime.safety default.
    #[tokio::test]
    async fn fresh_session_safety_resolution() {
        struct Row {
            name: &'static str,
            root_safety: SafetyMode,
            runtime_safety: SafetyMode,
            req: CreateSessionRequest,
            want_stored: SafetyPolicy,
            want_effective: SafetyPolicy,
        }
        let rows = vec![
            Row {
                name: "unset everywhere keeps the historical empty default",
                root_safety: SafetyMode::default(),
                runtime_safety: SafetyMode::default(),
                req: CreateSessionRequest::default(),
                want_stored: SafetyPolicy::Legacy,
                want_effective: SafetyPolicy::Legacy,
            },
            Row {
                name: "runtime safety applies when nothing else is set",
                root_safety: SafetyMode::default(),
                runtime_safety: SafetyMode::new("balanced"),
                req: CreateSessionRequest::default(),
                want_stored: SafetyPolicy::Balanced,
                want_effective: SafetyPolicy::Balanced,
            },
            Row {
                name: "selected agent safety wins over runtime safety",
                root_safety: SafetyMode::new("strict"),
                runtime_safety: SafetyMode::new("autonomous"),
                req: CreateSessionRequest::default(),
                want_stored: SafetyPolicy::Strict,
                want_effective: SafetyPolicy::Strict,
            },
            Row {
                name: "agent without safety falls back to runtime safety",
                root_safety: SafetyMode::new("strict"),
                runtime_safety: SafetyMode::new("balanced"),
                req: CreateSessionRequest {
                    agent_name: "other".into(),
                    ..Default::default()
                },
                want_stored: SafetyPolicy::Balanced,
                want_effective: SafetyPolicy::Balanced,
            },
            Row {
                name: "author autonomous applies when the user is silent",
                root_safety: SafetyMode::new("autonomous"),
                runtime_safety: SafetyMode::default(),
                req: CreateSessionRequest::default(),
                want_stored: SafetyPolicy::Autonomous,
                want_effective: SafetyPolicy::Autonomous,
            },
            Row {
                name: "user-owned safety wins over author defaults",
                root_safety: SafetyMode::new("autonomous"),
                runtime_safety: SafetyMode::new("autonomous"),
                req: CreateSessionRequest {
                    safety_policy: SafetyPolicy::Strict,
                    ..Default::default()
                },
                want_stored: SafetyPolicy::Strict,
                want_effective: SafetyPolicy::Strict,
            },
            Row {
                name: "user-owned restricted wins over author defaults",
                root_safety: SafetyMode::new("autonomous"),
                runtime_safety: SafetyMode::new("autonomous"),
                req: CreateSessionRequest {
                    safety_policy: SafetyPolicy::Restricted,
                    ..Default::default()
                },
                want_stored: SafetyPolicy::Restricted,
                want_effective: SafetyPolicy::Restricted,
            },
            Row {
                name: "legacy user yolo wins over author defaults",
                root_safety: SafetyMode::new("strict"),
                runtime_safety: SafetyMode::default(),
                req: CreateSessionRequest {
                    tools_approved: true,
                    ..Default::default()
                },
                want_stored: SafetyPolicy::Autonomous,
                want_effective: SafetyPolicy::Autonomous,
            },
        ];

        for row in rows {
            let mut req = row.req;
            if req.agent_name.is_empty() {
                req.agent_name = "root".into();
            }
            let team = safety_test_team(row.root_safety, row.runtime_safety);

            let (_, sess) = create_local_runtime_and_session(&team, &req, mem_store(), false)
                .await
                .unwrap();
            assert_eq!(sess.safety_policy, row.want_stored, "{}", row.name);
            assert_eq!(sess.get_safety_policy(), row.want_effective, "{}", row.name);
        }
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeWithYoloBackfillsSafetyPolicy`:
    /// resuming with --yolo a session created without it backfills
    /// SafetyPolicy=autonomous (issue #3479), matching fresh --yolo
    /// sessions. Go's flag resolution puts the autonomous mode and the
    /// explicit signal into the request (`userSafetyPolicy` +
    /// `SafetyExplicit`).
    #[tokio::test]
    async fn resume_with_yolo_backfills_safety_policy() {
        let store = mem_store();
        store
            .add_session(&Session::new().with_id("existing"))
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: true,
            safety_policy: SafetyPolicy::Autonomous,
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, true)
            .await
            .unwrap();
        assert!(sess.tools_approved);
        assert_eq!(sess.safety_policy, SafetyPolicy::Autonomous);
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeKeepsExplicitSafetyPolicy`:
    /// an explicit stored SafetyPolicy survives a plain resume (no flags).
    #[tokio::test]
    async fn resume_keeps_explicit_safety_policy() {
        let store = mem_store();
        store
            .add_session(
                &Session::new()
                    .with_id("existing")
                    .with_safety_policy(SafetyPolicy::Balanced),
            )
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, false)
            .await
            .unwrap();
        assert_eq!(sess.safety_policy, SafetyPolicy::Balanced);
    }

    /// Go `TestCreateLocalRuntimeAndSession_PlainResumeKeepsAutonomousInSync`:
    /// a plain resume (no --yolo, no --safety) of a session stored as
    /// autonomous must leave the stored state untouched.
    #[tokio::test]
    async fn plain_resume_keeps_autonomous_in_sync() {
        let store = mem_store();
        store
            .add_session(
                &Session::new()
                    .with_id("existing")
                    .with_safety_policy(SafetyPolicy::Autonomous),
            )
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, false)
            .await
            .unwrap();
        assert_eq!(sess.safety_policy, SafetyPolicy::Autonomous);
        assert!(
            sess.tools_approved,
            "plain resume must not reset the legacy flag out from under an autonomous policy"
        );
    }

    /// Go `TestCreateLocalRuntimeAndSession_PlainResumeKeepsLegacyToolsApprovedShape`:
    /// a plain resume of a legacy stored session — raw ToolsApproved=true
    /// with no SafetyPolicy — must leave that raw shape untouched.
    #[tokio::test]
    async fn plain_resume_keeps_legacy_tools_approved_shape() {
        let store = mem_store();
        // WithToolsApproved(true) backfills SafetyPolicy=autonomous, so
        // build the legacy deserialized shape via raw field writes instead.
        let mut legacy = Session::new().with_id("existing");
        legacy.tools_approved = true;
        legacy.safety_policy = SafetyPolicy::Legacy;
        store.add_session(&legacy).await.unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, false)
            .await
            .unwrap();
        assert!(
            sess.tools_approved,
            "plain resume must keep the legacy blanket approval"
        );
        assert_eq!(
            sess.safety_policy,
            SafetyPolicy::Legacy,
            "plain resume must not invent an explicit policy on a legacy session"
        );
        assert_eq!(
            sess.get_safety_policy(),
            SafetyPolicy::Autonomous,
            "the legacy flag alone must stay effective as autonomous"
        );
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeWithYoloEscalatesStoredPolicy`:
    /// --yolo on resume escalates even a session stored with an explicit
    /// non-autonomous mode.
    #[tokio::test]
    async fn resume_with_yolo_escalates_stored_policy() {
        let store = mem_store();
        store
            .add_session(
                &Session::new()
                    .with_id("existing")
                    .with_safety_policy(SafetyPolicy::Balanced),
            )
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: true,
            safety_policy: SafetyPolicy::Autonomous,
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, true)
            .await
            .unwrap();
        assert_eq!(sess.safety_policy, SafetyPolicy::Autonomous);
        assert!(sess.tools_approved);
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeSafetyFlagWinsOverYolo`:
    /// when both --safety and --yolo are given, the more explicit --safety
    /// wins (Go resolves both into req.SafetyPolicy with --safety winning).
    #[tokio::test]
    async fn resume_safety_flag_wins_over_yolo() {
        let store = mem_store();
        store
            .add_session(&Session::new().with_id("existing"))
            .await
            .unwrap();

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: true,
            safety_policy: SafetyPolicy::Strict,
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, true)
            .await
            .unwrap();
        assert_eq!(sess.safety_policy, SafetyPolicy::Strict);
        assert!(
            !sess.tools_approved,
            "explicit strict must revoke the blanket approval"
        );
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeUserDefaultDoesNotOverride`:
    /// a safety default from user settings or an alias is not an explicit
    /// CLI flag: it seeds NEW sessions only.
    #[tokio::test]
    async fn resume_user_default_does_not_override() {
        let store = mem_store();
        store
            .add_session(
                &Session::new()
                    .with_id("existing")
                    .with_safety_policy(SafetyPolicy::Balanced),
            )
            .await
            .unwrap();

        // The settings/alias shape after applyUserSettings: auto_approve and
        // the resolved default are set, but no CLI flag was passed, so the
        // request carries the default policy without the explicit signal.
        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: true,
            safety_policy: SafetyPolicy::Autonomous,
            resume_session_id: "existing".into(),
            ..Default::default()
        };

        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, store, false)
            .await
            .unwrap();
        assert_eq!(
            sess.safety_policy,
            SafetyPolicy::Balanced,
            "settings/alias defaults must not escalate a resumed session"
        );
        assert!(!sess.tools_approved);
    }

    /// Go `TestCreateLocalRuntimeAndSession_ResumeAuthorDefaultDoesNotOverride`:
    /// author-declared YAML defaults seed NEW sessions only: a resumed
    /// session keeps its stored mode.
    #[tokio::test]
    async fn resume_author_default_does_not_override() {
        let store = mem_store();
        let stored = Session::new()
            .with_id("existing")
            .with_safety_policy(SafetyPolicy::Strict);
        let empty = Session::new().with_id("empty");
        store.add_session(&stored).await.unwrap();
        store.add_session(&empty).await.unwrap();

        let team = safety_test_team(SafetyMode::new("autonomous"), SafetyMode::new("autonomous"));

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "existing".into(),
            ..Default::default()
        };
        let (_, sess) = create_local_runtime_and_session(&team, &req, store.clone(), false)
            .await
            .unwrap();
        assert_eq!(sess.safety_policy, SafetyPolicy::Strict);
        assert!(!sess.tools_approved);

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "empty".into(),
            ..Default::default()
        };
        let (_, sess) = create_local_runtime_and_session(&team, &req, store, false)
            .await
            .unwrap();
        assert_eq!(
            sess.safety_policy,
            SafetyPolicy::Legacy,
            "author defaults must not be written onto a resumed session"
        );
    }

    /// Go `TestCreateLocalRuntimeAndSession_RelativeRefDoesNotCreate`: a
    /// relative ref (e.g. -1) is resume-only: it must resolve against
    /// existing sessions and never creates one.
    #[tokio::test]
    async fn relative_ref_does_not_create() {
        let req = CreateSessionRequest {
            agent_name: "root".into(),
            resume_session_id: "-1".into(),
            ..Default::default()
        };

        let err = create_local_runtime_and_session(&test_team(), &req, mem_store(), false)
            .await
            .err()
            .expect("a relative ref against an empty store must fail")
            .to_string();
        assert!(
            err.contains("session offset 1 out of range (have 0 sessions)"),
            "{err}"
        );
    }

    /// Go `TestExecCLIConfig_TypedSafetyWinsOverLegacyYolo`: --exec derives
    /// its auto-approve behaviour from the session's resolved safety mode,
    /// not the raw legacy yolo boolean.
    #[tokio::test]
    async fn exec_cli_config_typed_safety_wins_over_legacy_yolo() {
        let mut flags = RunFlags::default();
        flags.apply_user_settings(&userconfig::Settings {
            yolo: true,
            safety: SafetyMode::new("balanced"),
            ..Default::default()
        });
        assert!(
            flags.auto_approve,
            "the legacy boolean still applies for compatibility"
        );

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: flags.auto_approve,
            safety_policy: flags.user_safety_policy(),
            ..Default::default()
        };
        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, mem_store(), false)
            .await
            .unwrap();
        assert_eq!(sess.get_safety_policy(), SafetyPolicy::Balanced);

        let f = run_flags(&["--exec"]);
        assert!(
            !exec_cli_config(&f, &sess).auto_approve,
            "exec auto-approve must follow the resolved session mode, not the raw --yolo flag"
        );
    }

    /// Go `TestExecCLIConfig_AutonomousSessionAutoApproves`.
    #[tokio::test]
    async fn exec_cli_config_autonomous_session_auto_approves() {
        let flags = RunFlags {
            auto_approve: true,
            yolo_changed: true,
            ..Default::default()
        };

        let req = CreateSessionRequest {
            agent_name: "root".into(),
            tools_approved: flags.auto_approve,
            safety_policy: flags.user_safety_policy(),
            ..Default::default()
        };
        let (_, sess) = create_local_runtime_and_session(&test_team(), &req, mem_store(), false)
            .await
            .unwrap();

        let f = run_flags(&["--exec"]);
        assert!(exec_cli_config(&f, &sess).auto_approve);
    }

    /// Go `TestRunLastFlagConfig` (cmd/root/run_last_test.go): the
    /// --last/--json flags reach the runner config (the
    /// `--last requires --exec` validation half lives in `run::tests`).
    #[test]
    fn last_flag_config_exec_cli() {
        let f = run_flags(&["--exec", "--last", "--json"]);
        let cfg = exec_cli_config(&f, &Session::new());
        assert!(cfg.last);
        assert!(cfg.output_json);
    }

    /// Go `session.IsRelativeSessionRef` / `parseRelativeSessionRef`
    /// (pkg/session/store.go) edge rows Go's own tests do not cover.
    #[test]
    fn relative_session_ref_rows() {
        for (s, want) in [
            ("-1", Some(1)),
            ("-2", Some(2)),
            ("-10", Some(10)),
            // "-0" parses to 0: Go treats n >= 0 as not relative.
            ("-0", None),
            ("", None),
            ("abc", None),
            ("1", None),
            ("--1", None),
            ("- 1", None),
            ("-1.5", None),
            // i64 overflow: Go's Atoi errors too, so both reject.
            ("-99999999999999999999", None),
        ] {
            assert_eq!(parse_relative_session_ref(s), want, "{s}");
            assert_eq!(is_relative_session_ref(s), want.is_some(), "{s}");
        }
    }

    /// Go `session.ResolveSessionID`: non-relative refs pass through;
    /// relative refs index the summaries (offset-1).
    #[tokio::test]
    async fn resolve_session_id_rows() {
        let store = InMemorySessionStore::new();
        // Explicit IDs pass through unchanged, even when unknown.
        assert_eq!(
            resolve_session_id(&store, "board-card-42").await.unwrap(),
            "board-card-42"
        );
        assert_eq!(resolve_session_id(&store, "").await.unwrap(), "");

        // Out of range against an empty store.
        let err = resolve_session_id(&store, "-1").await.unwrap_err();
        assert_eq!(err, "session offset 1 out of range (have 0 sessions)");

        for id in ["s1", "s2", "s3"] {
            store
                .add_session(&Session::new().with_id(id))
                .await
                .unwrap();
        }
        assert_eq!(resolve_session_id(&store, "-1").await.unwrap(), "s3");
        assert_eq!(resolve_session_id(&store, "-2").await.unwrap(), "s2");
        assert_eq!(resolve_session_id(&store, "-3").await.unwrap(), "s1");
        let err = resolve_session_id(&store, "-4").await.unwrap_err();
        assert_eq!(err, "session offset 4 out of range (have 3 sessions)");
    }

    /// `build_session_opts` carries the agent's iteration/tool-call limits
    /// and the request's working dir (Go's option set).
    #[test]
    fn build_session_opts_carries_agent_limits() {
        let agt = Agent::builder("root", "instructions")
            .with_model(FakeProvider::new("p/base"))
            .build();
        let team = Team::new(vec![agt.clone()]);
        let req = CreateSessionRequest {
            tools_approved: true,
            hide_tool_results: true,
            working_dir: "/wd".into(),
            ..Default::default()
        };
        let sess = build_session_opts(agt.as_ref(), &team, &req);
        assert_eq!(sess.max_iterations, agt.max_iterations());
        assert!(sess.tools_approved);
        assert!(sess.hide_tool_results);
        assert_eq!(sess.working_dir, "/wd");
        // Legacy yolo with no resolved policy keeps the autonomous
        // backfill (Go's WithToolsApproved-before-WithSafetyPolicy order).
        assert_eq!(sess.get_safety_policy(), SafetyPolicy::Autonomous);
    }
}
