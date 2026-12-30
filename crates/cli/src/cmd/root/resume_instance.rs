//! Port of `cmd/root/resume_instance.go`: `run --resume-instance <id>`
//! restores a reported terminal instance — every persisted tab, in order,
//! with its active tab — after the fail-closed preflight of
//! `resume_preflight`.
//!
//! Deviations: the Rust TUI is started without a session spawner (as the
//! plain `run` path is), and the session-coordinator recall opt is not
//! attached to restored tabs (its App-side wiring is deferred, see
//! `run_listen`). Global-permissions merging is not ported (as in `run`).

use std::collections::HashMap;
use std::sync::Arc;

use ruagent_app::app::{App, Opt as AppOpt};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_core::Context;
use ruagent_runtime::runtime::Runtime;
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_runtime::session::SharedSession;
use ruagent_support::programresume::{self as pr, Instance, InstanceStore};
use ruagent_tui::tui::{InstanceTab, TuiApp};

use super::flags::{canonize, RuntimeConfig};
use super::program_resume::{
    build_resume_command, data_dir_explicitly_configured, resume_environment_changes_target,
    resume_instance_flags_supported, resume_tty_check, same_resume_directory, ReporterParams,
    ResumeReporter, ResumeToken,
};
use super::resume_preflight::{
    preflight_instance, resume_hooks, validate_resume_tab_session, verify_resume_agent_file,
};
use super::run::RunCmd;
use super::run_exec::{build_local_runtime, loader_runtime_config, run_full_tui};
use super::run_state::RunFlags;
use super::sandbox::load_agent_config;
use super::{Changed, Ctx};
use crate::error::{CliError, Result};
use crate::runner::RunError;
use crate::userconfig;

/// Go `validateResumeInstanceInvocation`.
pub(super) fn validate_resume_instance_invocation(
    args: &[String],
    changed: &Changed<'_>,
    use_tui: bool,
    instance_id: &str,
) -> Result<()> {
    if !args.is_empty() {
        return Err(CliError::usage(
            "--resume-instance does not accept positional arguments",
        ));
    }
    if !resume_instance_flags_supported(changed) {
        return Err(CliError::usage(
            "--resume-instance cannot be combined with other run flags",
        ));
    }
    if !use_tui {
        return Err(CliError::usage(
            "--resume-instance requires an interactive terminal",
        ));
    }
    if !pr::valid_instance_id(instance_id) {
        return Err(CliError::usage("invalid --resume-instance ID"));
    }
    Ok(())
}

/// One restored tab: its runtime-backed TUI app and session.
struct RestoredTab {
    app: Arc<dyn TuiApp>,
    rt: Arc<dyn Runtime>,
    sess: SharedSession,
    working_dir: String,
}

/// Go `preparedResumeInstance`.
struct PreparedResumeInstance {
    state: Instance,
    instance_store: Arc<InstanceStore>,
    tabs: Vec<RestoredTab>,
}

fn runtime_err(msg: impl Into<String>) -> CliError {
    CliError::Runtime(msg.into())
}

impl RunCmd {
    /// Go `runResumeInstance`.
    pub(super) fn run_resume_instance(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: &RuntimeConfig,
    ) -> Result<()> {
        let explicit_data_dir = data_dir_explicitly_configured(&ctx.changed);
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        let gctx = ctx.context.clone();
        tokio_rt.block_on(async {
            let prepared = self.prepare_resume_instance(&gctx, ctx, rc).await?;
            super::run::apply_theme(&self.flags.theme);

            let token = gctx
                .value::<ResumeToken>()
                .map(|t| t.0.clone())
                .unwrap_or_default();
            let executable = std::env::current_exe()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let (reporter, report) = new_resumed_reporter(
                &gctx,
                &prepared,
                &self.flags.resume_instance,
                &token,
                &executable,
                explicit_data_dir,
            );

            let mut tabs = prepared.tabs.into_iter();
            let initial = tabs
                .next()
                .ok_or_else(|| runtime_err("resume instance has no tabs"))?;
            let extra: Vec<InstanceTab> = tabs
                .map(|t| InstanceTab {
                    app: t.app,
                    session: t.sess,
                    working_dir: t.working_dir,
                    cleanup: None,
                })
                .collect();
            let tui_opts = vec![
                ruagent_tui::tui::with_instance_tabs(extra, prepared.state.active.clone()),
                reporter.tui_option(report),
            ];
            let res = run_full_tui(
                &gctx,
                &self.flags,
                initial.rt,
                initial.sess,
                &initial.working_dir,
                &[],
                &mut std::io::empty(),
                None,
                tui_opts,
            )
            .await;
            reporter.close_store();
            match res {
                Ok(()) => Ok(()),
                Err(RunError::Runtime(e)) => Err(CliError::Runtime(e)),
                Err(RunError::Usage(e)) => Err(CliError::usage(e)),
            }
        })
    }

    /// Go `prepareResumeInstance`.
    async fn prepare_resume_instance(
        &self,
        gctx: &Context,
        ctx: &Ctx<'_, '_>,
        rc: &RuntimeConfig,
    ) -> Result<PreparedResumeInstance> {
        let abs_data_dir = std::path::absolute(ruagent_support::paths::get_data_dir())
            .map_err(|e| runtime_err(format!("resume data directory: {e}")))?
            .to_string_lossy()
            .into_owned();
        let inst_store = InstanceStore::open_existing(&abs_data_dir)
            .map_err(|e| runtime_err(format!("opening resume instance store: {e:#}")))?;
        let state = inst_store
            .load(&self.flags.resume_instance)
            .map_err(|e| runtime_err(format!("loading resume instance: {e:#}")))?;
        if !same_resume_directory(&state.data_dir, &abs_data_dir) {
            return Err(runtime_err("resume instance data directory mismatch"));
        }
        verify_resume_agent_file(&state.agent, &state.agent_canonical).map_err(runtime_err)?;
        if !std::fs::metadata(&state.config_dir).is_ok_and(|m| m.is_dir()) {
            return Err(runtime_err(format!(
                "resume config directory {:?} is unavailable",
                state.config_dir
            )));
        }

        // Restore the config directory from the verified instance BEFORE
        // loading user config, env providers, hooks, or gateway defaults.
        ruagent_support::paths::set_config_dir(&state.config_dir);
        let mut rc = RuntimeConfig {
            env_provider_for_tests: rc.env_provider_for_tests.clone(),
            ..Default::default()
        };
        if resume_environment_changes_target(&rc) {
            return Err(runtime_err(
                "--resume-instance cannot run with model or models gateway environment overrides",
            ));
        }
        let user_cfg =
            userconfig::load().map_err(|e| runtime_err(format!("loading user config: {e}")))?;
        rc.models_gateway = canonize(&user_cfg.models_gateway);
        rc.default_model = user_cfg.default_model();
        rc.providers = user_cfg.get_providers();

        let mut flags = RunFlags::from_cli(&self.flags, &ctx.changed, "");
        flags.apply_user_settings(&user_cfg.get_settings());
        if flags.lean {
            return Err(runtime_err(
                "--resume-instance is not supported in lean mode",
            ));
        }
        let global_hooks =
            resume_hooks().map_err(|e| runtime_err(format!("resume security preflight: {e}")))?;

        let agent_cfg = load_agent_config(gctx, &state.agent, &[])
            .await
            .ok_or_else(|| runtime_err("loading resume agent config: invalid agent file"))?;
        if agent_cfg.runtime.as_ref().is_some_and(|r| r.sandbox) {
            return Err(runtime_err(
                "--resume-instance cannot resume an agent configured with runtime.sandbox",
            ));
        }
        let source = resolve(&state.agent, None, &ResolveOptions::default())
            .map_err(|e| runtime_err(format!("loading resume agent config: {e}")))?;

        let store: Arc<dyn Store> = Arc::new(
            SqliteSessionStore::open(&state.session_db)
                .map_err(|e| runtime_err(format!("creating session store: {e}")))?,
        );
        preflight_instance(&state, Some(store.as_ref()))
            .await
            .map_err(|e| runtime_err(format!("resume preflight: {e}")))?;

        let mut tabs = Vec::with_capacity(state.tabs.len());
        for (i, tab) in state.tabs.iter().enumerate() {
            let restored = self
                .create_instance_tab(
                    gctx,
                    &rc,
                    &flags,
                    &global_hooks,
                    &source,
                    &store,
                    tab,
                    i > 0,
                )
                .await
                .map_err(|e| {
                    runtime_err(format!("restoring instance tab {:?}: {e}", tab.session_id))
                })?;
            tabs.push(restored);
        }

        Ok(PreparedResumeInstance {
            state,
            instance_store: Arc::new(inst_store),
            tabs,
        })
    }

    /// Go `createInstanceTabRuntimeAndSession`, `buildInstanceTabRuntime`
    /// and `instanceTabAppOpts`. The session is loaded by exact ID, never as
    /// a relative ref, so an ID like "-1" stays literal.
    #[allow(clippy::too_many_arguments)]
    async fn create_instance_tab(
        &self,
        gctx: &Context,
        rc: &RuntimeConfig,
        flags: &RunFlags,
        global_hooks: &Option<ruagent_config::latest::HooksConfig>,
        source: &ruagent_configload::config::source::DynSource,
        store: &Arc<dyn Store>,
        tab: &pr::Tab,
        include_title_gen: bool,
    ) -> std::result::Result<RestoredTab, String> {
        let mut sess = store
            .get_session(&tab.session_id)
            .await
            .map_err(|e| e.to_string())?;
        validate_resume_tab_session(&sess, tab).await?;

        let mut tab_rc = rc.clone();
        tab_rc.working_dir = tab.working_dir.clone();
        let mut run_config = loader_runtime_config(&tab_rc).map_err(|e| e.to_string())?;
        run_config.config.global_hooks = global_hooks.clone();
        let opts = ruagent_teamloader::defaults::opts()
            .with_model_overrides(flags.model_overrides.clone())
            .with_prompt_files(self.flags.prompt_file.clone())
            .with_working_dir(tab.working_dir.clone());
        let loaded = ruagent_teamloader::load::load_with_config(gctx, source, &run_config, opts)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let team = loaded
            .team
            .clone()
            .ok_or_else(|| "agent file produced no team".to_string())?;
        let agt = if self.flags.agent.is_empty() {
            team.default_agent()
        } else {
            team.agent(&self.flags.agent)
        }
        .map_err(|e| format!("{e:#}"))?;
        let rt = build_local_runtime(&team, agt.name(), store.clone(), &tab.working_dir, |b| {
            ruagent_teamloader::bootstrap::runtime_opts(&loaded, b)
        })
        .map_err(|e| e.to_string())?;
        let rt: Arc<dyn Runtime> = Arc::new(rt);

        sess.hide_tool_results = flags.hide_tool_results;
        let sess = sess.shared();
        let mut app_opts = Vec::new();
        if include_title_gen {
            if let Some(gen) = rt.title_generator(gctx) {
                app_opts.push(AppOpt::with_title_generator(Arc::new(gen)));
            }
        }
        let app = App::new(gctx, rt.clone(), sess.clone(), app_opts);
        Ok(RestoredTab {
            app: ruagent_app::tui_adapter::AppTuiAdapter::into_tui_app(app),
            rt,
            sess,
            working_dir: tab.working_dir.clone(),
        })
    }
}

/// Go `newResumedReporter`: keeps reporting when the terminal handed over a
/// token; otherwise only intentional-exit cleanup (so `/exit` still removes
/// the instance file). Returns the reporter and whether it reports.
fn new_resumed_reporter(
    ctx: &Context,
    prepared: &PreparedResumeInstance,
    instance_id: &str,
    token: &str,
    executable: &str,
    explicit_data_dir: bool,
) -> (Arc<ResumeReporter>, bool) {
    let pinned_cwds: HashMap<String, String> = prepared
        .state
        .tabs
        .iter()
        .map(|t| {
            (
                format!("{}\x00{}", t.session_id, t.working_dir),
                t.canonical.clone(),
            )
        })
        .collect();
    let report = pr::valid_token(token)
        && resume_tty_check()
        && std::path::Path::new(executable).is_absolute();
    let state = &prepared.state;
    let reporter = ResumeReporter::new(ReporterParams {
        ctx: ctx.clone(),
        handle: tokio::runtime::Handle::current(),
        token: if report {
            token.to_string()
        } else {
            String::new()
        },
        instance_id: instance_id.to_string(),
        command: if report {
            build_resume_command(executable, &state.data_dir, explicit_data_dir, instance_id)
        } else {
            Vec::new()
        },
        agent: state.agent.clone(),
        agent_canonical: state.agent_canonical.clone(),
        config_dir: state.config_dir.clone(),
        data_dir: state.data_dir.clone(),
        session_db: state.session_db.clone(),
        store: Some(prepared.instance_store.clone()),
        has_persisted_state: true,
        has_terminal_report: report,
        pinned_cwds,
    });
    (reporter, report)
}
