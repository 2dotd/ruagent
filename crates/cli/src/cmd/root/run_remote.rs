//! Port of the remote-backend path of `cmd/root/backend.go`
//! (`remoteBackend`) and its dispatch in `cmd/root/run.go` (`runOrExec`):
//! `--remote` runs the agent on a docker-agent server instead of in-process.
//!
//! The server owns the team, so the local load (team, session store,
//! worktree, fake proxy — all mutually exclusive with `--remote`) does not
//! run; the run drives the same staged UI dispatch as the local path
//! (lean TUI / CLI runner) with a [`RemoteRuntime`] over the HTTP
//! [`Backend`] client.

use std::io::{BufReader, IsTerminal};
use std::sync::Arc;

use ruagent_core::Context;
use ruagent_runtime::runtime::payload::CreateSessionRequest;
use ruagent_runtime::runtime::{Event, Runtime};
use ruagent_runtime::session::Session;
use ruagent_server::remote::client::{new_client, with_auth_token};
use ruagent_server::remote::{Backend, RemoteRuntime};
use tracing::debug;

use super::flags::RuntimeConfig;
use super::run::{parse_on_event_flags, RunCmd};
use super::run_event_hooks::EventHooks;
use super::run_exec::{exec_cli_config, loader_runtime_config, run_full_tui, run_lean_tui};
use super::run_listen::{start_session_coordinator, CoordinatorWiring};
use super::run_state::RunFlags;
use super::Ctx;
use crate::error::{CliError, Result};
use crate::runner::printer::Printer;
use crate::runner::{self, Input, RunError};

/// Go `remoteBackend.CreateSession` (backend.go:201): the bearer token is
/// the `--remote-auth-token` flag, else `DOCKER_AGENT_REMOTE_AUTH_TOKEN`
/// (Go `cmp.Or`); the client is built against the server address, the
/// session template carries only the user-owned safety state (WorkingDir is
/// intentionally not sent — the server establishes its own workspace), and
/// the runtime pins the requested agent and the agent filename.
pub(super) async fn create_remote_runtime_and_session(
    ctx: &Context,
    address: &str,
    auth_token_flag: &str,
    agent_file: &str,
    req: &CreateSessionRequest,
) -> Result<(Arc<RemoteRuntime>, Session)> {
    // Go: cmp.Or(b.flags.remoteAuthToken, os.Getenv("DOCKER_AGENT_REMOTE_AUTH_TOKEN"))
    let auth_token = if !auth_token_flag.is_empty() {
        auth_token_flag.to_string()
    } else {
        std::env::var("DOCKER_AGENT_REMOTE_AUTH_TOKEN").unwrap_or_default()
    };

    let client: Arc<dyn Backend> = Arc::new(
        new_client(address, [with_auth_token(auth_token)])
            .map_err(|e| CliError::Runtime(format!("failed to create remote client: {e}")))?,
    );

    // Go backend.go:208: WorkingDir is intentionally not sent — the client
    // checkout is not the remote server's workspace.
    let sess_template = Session::new()
        .with_tools_approved(req.tools_approved)
        .with_safety_policy(req.safety_policy);

    let sess = client
        .create_session(ctx, &sess_template)
        .await
        .map_err(|e| CliError::Runtime(format!("creating remote session: {e}")))?;

    // Go's NewRuntime is fallible (nil client); the Rust constructor takes
    // an `Arc`, so the error path is unreachable (documented deviation).
    let rt = RemoteRuntime::new(client)
        .with_current_agent(&req.agent_name)
        .with_agent_filename(agent_file);

    debug!(address, agent = %req.agent_name, "Using remote runtime");

    Ok((Arc::new(rt), sess))
}

impl RunCmd {
    /// Go `runOrExec` after `selectBackend` picked the remote backend:
    /// dry-run notice, session creation over HTTP, then the same staged UI
    /// dispatch as the local path (lean TUI / CLI runner) with the
    /// coordinator wired like [`super::run_exec`]'s local branch.
    pub(super) async fn exec_remote(
        &self,
        ctx: &mut Ctx<'_, '_>,
        rc: &RuntimeConfig,
        flags: RunFlags,
        agent_file: &str,
        messages: &[String],
    ) -> Result<()> {
        let f = &self.flags;
        let gctx = ctx.context.clone();

        if f.dry_run {
            // Go run.go:539: a dry run initializes the team but runs
            // nothing. The remote backend's LoadTeam is a no-op (the server
            // owns the team), so only the notice prints. statusOut is the
            // stdout printer, or the stderr diagnostics printer when --last
            // keeps stdout machine-readable.
            let stdout_tty = std::io::stdout().is_terminal();
            let mut status = if f.last {
                Printer::new(&mut *ctx.io.stderr, stdout_tty)
            } else {
                Printer::new(&mut *ctx.io.stdout, stdout_tty)
            };
            status.println("Dry run mode enabled. Agent initialized but will not execute.");
            return Ok(());
        }

        // Go payload.go createSessionRequest: the remote session template
        // reads ToolsApproved/SafetyPolicy and the agent name; the session
        // DB, resume ref and working dir are local-backend concerns
        // (--session/--session-db/--worktree conflict with --remote).
        let req = CreateSessionRequest {
            agent_name: f.agent.clone(),
            tools_approved: flags.auto_approve,
            safety_policy: flags.user_safety_policy(),
            ..Default::default()
        };

        let (rt, sess) = create_remote_runtime_and_session(
            &gctx,
            &f.remote,
            &f.remote_auth_token,
            agent_file,
            &req,
        )
        .await?;

        let io = &mut *ctx.io;
        let stdin_tty = std::io::stdin().is_terminal();
        let stdout_tty = std::io::stdout().is_terminal();
        let mut printer = Printer::new(&mut *io.stdout, stdout_tty);

        let use_tui = !f.exec && (f.force_tui || stdout_tty);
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

        // Go run.go: `withEventHooks(parseOnEventFlags(f.onEventSpecs))`;
        // the runner's loop is the fan-out the staged hooks observe.
        let event_hooks = EventHooks::new(parse_on_event_flags(&f.on_event)?);
        let observer = |event: &Event| {
            if let Some(hooks) = &event_hooks {
                hooks.dispatch(event);
            }
        };

        let mut reader = BufReader::new(&mut *io.stdin);

        // Go run.go: startSessionCoordinator runs for the remote backend
        // too — the manager attaches the remote runtime and its
        // remote-backed session store (attach never writes through the
        // store, so the unsupported remote writes stay unreachable).
        let coordinator = start_session_coordinator(
            &gctx,
            Some(&mut printer),
            rt.clone(),
            sess.clone(),
            CoordinatorWiring {
                listen_addr: f.listen.clone(),
                run_config: loader_runtime_config(rc)?,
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
            run_full_tui(
                &gctx,
                f,
                rt.clone(),
                sess.clone(),
                &sess_wd,
                messages,
                &mut reader,
                // The remote server owns model traffic; --record's local
                // proxy never runs here.
                None,
                Vec::new(),
            )
            .await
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
            // Go run.go handleExecMode prints nothing after cli.Run; the
            // newline only terminates the interactive prompt loop's last
            // "> " line.
            if !f.exec {
                printer.println("");
            }
            r
        };

        coordinator.detach().await;
        coordinator.cleanup_registry();
        coordinator.stop_serving();

        // Go defers `cleanup()` (rt.Close) for the whole run; the runner's
        // run is finite, so the same teardown runs when it ends.
        if let Err(e) = rt.close() {
            tracing::error!(error = %e, "Failed to close remote runtime");
        }

        match res {
            Ok(()) => Ok(()),
            Err(RunError::Runtime(e)) => Err(CliError::Runtime(e)),
            Err(RunError::Usage(e)) => Err(CliError::usage(e)),
        }
    }
}

#[cfg(test)]
#[path = "run_remote_tests.rs"]
mod tests;
