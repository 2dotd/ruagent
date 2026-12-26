//! Port of the worktree handling of `cmd/root/run.go`: `--worktree`,
//! `--worktree-pr` and `--worktree-base` create a throwaway git worktree
//! BEFORE the team is loaded (toolsets capture the working directory when
//! they are built), the team loads with the worktree as its working
//! directory, the `worktree_create` hooks fire, and a worktree created by
//! an interactive run is offered for cleanup when the run ends.
//!
//! Source: `../docker-agent/cmd/root/run.go` (`setupWorktree`,
//! `loadTeamInWorktree`, `printWorktreeStatus`, `cleanupWorktree`,
//! `promptRemoveDirtyWorktree`, `dispatchWorktreeCreate`); tests ported
//! 1:1 from `run_worktree_test.go` and `run_worktree_order_test.go` (see
//! `run_worktree_tests.rs`).
//!
//! Deviations from Go:
//! - `loadTeamInWorktree`'s interactive-login startup check
//!   (`f.interactiveLogin` + `setupOfferAvailable`, run.go :806-810) is not
//!   ported: `--remote`/login flows are unported in this crate.
//! - The load step is a closure seam (Go: the `backend` interface) so the
//!   ordering regression test can record what `LoadTeam` saw without a
//!   full team load.

use std::future::Future;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use ruagent_configload::config::RuntimeConfig as LoaderRuntimeConfig;
use ruagent_core::Context;
use ruagent_hooks::{EventType, Executor, Input as HookInput};
use ruagent_platform_ext::worktree::{
    create, create_pr, CreateOptions, Error as WorktreeError, Status, Worktree,
};
use ruagent_runtime::team::Team;

use super::run::WORKTREE_AUTO_NAME;
use crate::error::{CliError, Result};
use crate::runner::printer::{self, Printer};

/// The worktree fields of Go `runExecFlags` (run.go :104-107).
#[derive(Debug, Clone, Default)]
pub(crate) struct WorktreeFlags {
    /// Go `f.worktree`: `--worktree` was passed on the command line (with
    /// or without a value).
    pub worktree: bool,
    /// Go `f.worktreeName`: the explicit name; the bare `--worktree`
    /// sentinel ("auto") is resolved to "" by [`setup_worktree`].
    pub worktree_name: String,
    /// Go `f.worktreePR`.
    pub worktree_pr: String,
    /// Go `f.worktreeBase`.
    pub worktree_base: String,
}

/// Go `setupWorktree` (run.go :831-872) plus the `--worktree-base`
/// precondition checked in `runOrExec` (run.go :429-432). Returns `None`
/// when neither `--worktree` nor `--worktree-pr` was given.
pub(crate) async fn setup_worktree(
    ctx: &Context,
    wd: &Path,
    flags: &WorktreeFlags,
) -> Result<Option<Worktree>> {
    // Go run.go :429-432: --worktree-base only selects the start-point of
    // the branch --worktree creates.
    if !flags.worktree_base.is_empty() && !flags.worktree {
        return Err(CliError::usage("--worktree-base requires --worktree"));
    }

    if !flags.worktree_pr.is_empty() {
        // Go: worktree.CreatePR + the errors.Is mapping below.
        return create_pr(ctx, wd, &flags.worktree_pr, CreateOptions::new())
            .await
            .map(Some)
            .map_err(|e| match e {
                WorktreeError::NotGitRepository => CliError::Runtime(format!(
                    "--worktree-pr requires {} to be inside a git repository",
                    wd.display()
                )),
                WorktreeError::InvalidPRRef(_) => {
                    CliError::Runtime(format!("invalid --worktree-pr value: {e}"))
                }
                WorktreeError::GHNotFound => {
                    CliError::Runtime(format!("--worktree-pr requires the GitHub CLI: {e}"))
                }
                other => CliError::Runtime(other.to_string()),
            });
    }

    if flags.worktree {
        let mut name = flags.worktree_name.clone();
        // Go run.go :850-853: the bare --worktree sentinel asks for a
        // generated name.
        if name == WORKTREE_AUTO_NAME {
            name.clear();
        }
        // Go: worktree.Create(ctx, wd, name, worktree.WithBase(f.worktreeBase))
        return create(
            ctx,
            wd,
            &name,
            CreateOptions::new().with_base(&flags.worktree_base),
        )
        .await
        .map(Some)
        .map_err(|e| match e {
            WorktreeError::NotGitRepository => CliError::Runtime(format!(
                "--worktree requires {} to be inside a git repository",
                wd.display()
            )),
            WorktreeError::InvalidName(_) => {
                CliError::Runtime(format!("invalid --worktree name: {e}"))
            }
            WorktreeError::InvalidBase(_) => {
                CliError::Runtime(format!("invalid --worktree-base: {e}"))
            }
            other => CliError::Runtime(other.to_string()),
        });
    }

    Ok(None)
}

/// Go `printWorktreeStatus` (run.go :788-793).
pub(crate) fn print_worktree_status(out: &mut Printer<'_>, wt: &Worktree) {
    out.println(&format!(
        "Using git worktree: {} (branch {})",
        wt.dir.display(),
        wt.branch
    ));
    for warning in &wt.warnings {
        out.println(&format!("Warning: {warning}"));
    }
}

/// The load-seam future: the load closure returns a boxed future so the
/// seam can be higher-ranked over the config borrow (Go: the backend's
/// `LoadTeam` call).
pub(crate) type LoadFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<Arc<Team>>>> + 'a>>;

/// Go `loadTeamInWorktree` (run.go :795-825): creates the requested
/// worktree (if any) and then loads the team with the worktree as its
/// working directory. The ordering matters: toolsets capture
/// `runConfig.WorkingDir` when they are constructed during the load, so
/// the worktree must be settled first for every tool — the shell included
/// — to operate inside the worktree instead of the user's checkout.
///
/// Returns the loaded team (`None` mirrors Go's nil `*teamloader.LoadResult`
/// team), the created worktree (`None` when neither `--worktree` nor
/// `--worktree-pr` was given) and the working directory to run in (the
/// worktree's directory when one was created, otherwise `wd` unchanged).
///
/// On a load failure the worktree is torn down so a load failure doesn't
/// leave an orphaned worktree behind, and the error is returned (Go:
/// `nil, nil, wd, err` — the caller aborts, so `wd` is not surfaced).
pub(crate) async fn load_team_in_worktree<L>(
    ctx: &Context,
    flags: &WorktreeFlags,
    wd: &Path,
    run_config: &mut LoaderRuntimeConfig,
    mut load: L,
) -> Result<(Option<Arc<Team>>, PathBuf, Option<Worktree>)>
where
    L: for<'a> FnMut(&'a Context, &'a LoaderRuntimeConfig) -> LoadFuture<'a>,
{
    let mut wd = wd.to_path_buf();
    let created_worktree = match setup_worktree(ctx, wd.as_path(), flags).await? {
        Some(wt) => {
            wd = wt.dir.clone();
            // Go run.go :801-803.
            run_config.config.working_dir = wt.dir.to_string_lossy().into_owned();
            Some(wt)
        }
        None => None,
    };

    // Go run.go :805: the load sees the settled working directory. The
    // interactive-login startup check (run.go :806-810) is not ported.
    match load(ctx, run_config).await {
        Ok(team) => Ok((team, wd, created_worktree)),
        Err(e) => {
            // Go run.go :811-823: a fresh context is used because the load
            // may have failed on a cancelled ctx (Ctrl-C), which would
            // otherwise kill the git removal subprocess and orphan the
            // worktree. Go logs the removal failure (slog.Warn); the CLI
            // has no logging dependency, so it is swallowed like the
            // selfupdate cleanup.
            if let Some(wt) = &created_worktree {
                let fresh = Context::background();
                let _ = wt.remove(&fresh).await;
            }
            Err(e)
        }
    }
}

/// Go `cleanupWorktree` (run.go :880-900): removes a worktree created for
/// an interactive run once it ends. A clean worktree (no uncommitted
/// changes, untracked files, or new commits) is removed automatically. A
/// dirty one is kept unless the user explicitly asks to remove it, so work
/// is never discarded silently. Failures are reported but never abort the
/// command — the run already succeeded.
pub(crate) async fn cleanup_worktree(
    ctx: &Context,
    out: &mut Printer<'_>,
    wt: &Worktree,
    stdin: &mut dyn BufRead,
) {
    let st = match wt.status(ctx).await {
        Ok(st) => st,
        Err(e) => {
            out.println(&format!(
                "Could not inspect git worktree {}: {e}",
                wt.dir.display()
            ));
            out.println(&format!(
                "Leaving it in place. Remove it manually with: git -C {} worktree remove {}",
                wt.source_dir.display(),
                wt.dir.display()
            ));
            return;
        }
    };

    if st.is_dirty() && !prompt_remove_dirty_worktree(out, wt, &st, stdin) {
        out.println(&format!(
            "Keeping git worktree {} (branch {}).",
            wt.dir.display(),
            wt.branch
        ));
        return;
    }

    if let Err(e) = wt.remove(ctx).await {
        out.println(&format!(
            "Failed to remove git worktree {}: {e}",
            wt.dir.display()
        ));
        return;
    }
    out.println(&format!(
        "Removed git worktree {} (branch {}).",
        wt.dir.display(),
        wt.branch
    ));
}

/// Go `promptRemoveDirtyWorktree` (run.go :905-928): asks the user whether
/// to discard a worktree that still holds work. Defaults to keeping
/// (returns false) on any non-yes answer or read error, so uncommitted work
/// is never lost by accident.
fn prompt_remove_dirty_worktree(
    out: &mut Printer<'_>,
    wt: &Worktree,
    st: &Status,
    stdin: &mut dyn BufRead,
) -> bool {
    let mut held: Vec<&str> = Vec::new();
    if st.modified {
        held.push("uncommitted changes");
    }
    if st.untracked {
        held.push("untracked files");
    }
    if st.new_commits {
        held.push("new commits");
    }

    out.println(&format!(
        "\nThe git worktree {} (branch {}) still has {}.",
        wt.dir.display(),
        wt.branch,
        held.join(", ")
    ));
    out.println("  y: delete the worktree, its branch, and all of this work");
    out.println("  N: keep them so you can return later");
    out.print("Delete this worktree and discard the work? (y/N) ");

    // Go: input.ReadLine(ctx, os.Stdin) — cancellation cannot interrupt the
    // read itself; a read error keeps the worktree.
    let response = match printer::read_line(stdin) {
        Some(response) => response,
        None => return false,
    };
    let response = response.trim().to_lowercase();
    response == "y" || response == "yes"
}

/// Go `dispatchWorktreeCreate` (run.go :937-976): fires the
/// `worktree_create` hooks of the agent the run targets, just after the
/// worktree is created and before the session exists. Unlike every other
/// event, this is dispatched from the CLI rather than the run loop: the
/// worktree (and the working directory the runtime, session, tools and
/// snapshot machinery all capture) must be settled first. Hooks run inside
/// the new worktree so setup commands (copy .env, install deps) operate on
/// the fresh checkout. A blocking verdict aborts the run.
pub(crate) async fn dispatch_worktree_create(
    ctx: &Context,
    out: &mut Printer<'_>,
    team: &Team,
    agent_name: &str,
    wt: &Worktree,
) -> Result<()> {
    let agt = team
        .agent_or_default(agent_name)
        .map_err(|e| CliError::Runtime(e.to_string()))?;
    let Some(hooks_cfg) = agt.hooks() else {
        // Go run.go :942-945: no hooks configured, nothing to fire.
        return Ok(());
    };

    // Go: hooks.NewExecutor(hooksCfg, wt.Dir, os.Environ()); the executor
    // inherits the process environment when env is None (same as
    // os.Environ() at dispatch time).
    let executor = Executor::new(Some(hooks_cfg), &wt.dir.to_string_lossy(), None);
    if !executor.has(&EventType::WORKTREE_CREATE) {
        return Ok(());
    }

    let mut input = HookInput::default();
    input.agent_name = agt.name().to_string();
    input.cwd = wt.dir.to_string_lossy().into_owned();
    input.worktree_path = input.cwd.clone();
    input.worktree_branch = wt.branch.clone();
    input.worktree_source_dir = wt.source_dir.to_string_lossy().into_owned();

    let result = executor
        .dispatch(ctx, &EventType::WORKTREE_CREATE, &mut input)
        .await
        // Go run.go :960: fmt.Errorf("running worktree_create hooks: %w", err)
        .map_err(|e| CliError::Runtime(format!("running worktree_create hooks: {e}")))?;

    if !result.system_message.is_empty() {
        out.println(&result.system_message);
    }
    if !result.additional_context.is_empty() {
        out.println(&result.additional_context);
    }
    if !result.allowed {
        let msg = if result.message.is_empty() {
            "a worktree_create hook blocked the run"
        } else {
            result.message.as_str()
        };
        // Go run.go :973: fmt.Errorf("worktree_create hook aborted the run: %s", msg)
        return Err(CliError::Runtime(format!(
            "worktree_create hook aborted the run: {msg}"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "run_worktree_tests.rs"]
mod tests;
