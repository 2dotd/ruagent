//! Port of `cmd/root/sandbox_cloud.go`: cloud sandbox launch validation,
//! guest argv construction, and the create/exec/stop lifecycle.
//!
//! The Go telemetry span is omitted because sandbox telemetry is not ported.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use ruagent_configload::config::sources::{
    builtin_agent_names, resolve_with_config, Alias as SourceAlias, AliasStore,
};
use ruagent_core::Context;
use ruagent_sandbox::runner::{CommandRunner, Output, TokioRunner};
use ruagent_sandbox::{Backend, Options};

use super::sandbox::{
    docker_agent_args, sandbox_command_error, sandbox_tty, ExecFailure, RunFlagSet,
};
use crate::error::{CliError, Result};
use crate::userconfig;

/// Go `validateSandboxOptions`.
pub(super) fn validate_sandbox_options(
    flags: &RunFlagSet<'_>,
    enabled: bool,
    opts: &Options,
) -> Result<()> {
    let err = |msg: String| Err(CliError::usage(msg));
    for name in ["sandbox-kit", "template"] {
        if flags.changed(name) && flags.value(name).trim().is_empty() {
            return err(format!("--{name} must not be empty"));
        }
    }
    if opts.kits.iter().any(|r| r.trim().is_empty()) {
        return err("--kit must not be empty".into());
    }
    for name in ["sandbox-kit", "kit", "kit-arg", "sandbox-ttl"] {
        if flags.changed(name) && !enabled {
            return err(format!("--{name} requires --sandbox"));
        }
    }
    if flags.changed("sandbox-ttl") && !opts.cloud {
        return err("--sandbox-ttl requires --cloud".into());
    }
    if opts.cloud && (opts.ttl.is_zero() || opts.ttl > Duration::from_secs(24 * 3600)) {
        return err("--sandbox-ttl must be greater than zero and at most 24h".into());
    }
    if !opts.kit_args.is_empty() && opts.workload.is_empty() && opts.kits.is_empty() {
        return err("--kit-arg requires --sandbox-kit or --kit".into());
    }
    if opts.cloud && flags.changed("template") && !opts.kits.is_empty() {
        return err(
            "--cloud --template cannot be combined with --kit; use --sandbox-kit for a composed workload"
                .into(),
        );
    }
    Ok(())
}

/// Go `cloudAgentArgs`. Cloud runs never forward host paths, state, or
/// credentials. The remote sandbox owns those through its kits.
pub(super) fn cloud_agent_args(flags: &RunFlagSet<'_>, args: &[String]) -> Result<Vec<String>> {
    for name in [
        "working-dir",
        "config-dir",
        "cache-dir",
        "data-dir",
        "env-from-file",
        "attach",
        "prompt-file",
        "session-db",
        "session",
        "record",
        "fake",
        "cpuprofile",
        "memprofile",
        "agent-picker",
        "models-gateway",
        "listen",
        "session-workingdir-root",
    ] {
        if flags.changed(name) {
            return Err(CliError::usage(format!(
                "--{name} is not supported with --cloud; configure remote paths and credentials in a sandbox kit"
            )));
        }
    }

    let agent_ref = args.first().map(String::as_str).unwrap_or("default");
    let user_cfg =
        userconfig::load().map_err(|e| CliError::Runtime(format!("loading user config: {e}")))?;
    let (source, alias) = resolve_with_config(agent_ref, &UserAliases(&user_cfg), None)
        .map_err(|e| CliError::Runtime(format!("resolving cloud agent: {e}")))?;
    if !source.parent_dir().is_empty() {
        return Err(CliError::Runtime(format!(
            "cloud sandboxes cannot read local agent {agent_ref:?}; publish it with `docker agent share push` and pass its OCI reference, or use a built-in agent"
        )));
    }

    let alias = alias.and_then(|a| a.as_any().downcast_ref::<userconfig::Alias>().cloned());
    if builtin_agent_names().contains(&source.name())
        && flags.get_strings("model").is_empty()
        && alias.as_ref().is_none_or(|a| a.model.is_empty())
    {
        return Err(CliError::Runtime(
            "built-in cloud agents require --model (for example --model openai/gpt-5.6); proxy sentinels do not indicate which cloud provider secrets are configured"
                .into(),
        ));
    }

    let mut forward = vec![source.name()];
    forward.extend(args.iter().skip(1).cloned());
    Ok(docker_agent_args(flags, &forward, "", alias.as_ref(), &[]))
}

/// Go `runInCloudSandbox`: creates a uniquely owned cloud sandbox, runs the
/// agent, and always stops the sandbox before returning. Agent failure takes
/// precedence over a later stop failure.
pub(super) async fn run_in_cloud_sandbox(
    ctx: &Context,
    flags: &RunFlagSet<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    args: &[String],
    backend: &Backend,
    opts: &Options,
) -> Result<()> {
    run_in_cloud_sandbox_with_runner(
        ctx,
        flags,
        stdout,
        stderr,
        args,
        backend,
        opts,
        &TokioRunner,
    )
    .await
}

/// Process-runner seam for the guest `sbx exec`. `Backend` owns the runner
/// used by create/stop; Go's `BuildExecCmd(...).Run()` is a separate process
/// boundary, so the CLI keeps that boundary injectable for lifecycle tests.
#[allow(clippy::too_many_arguments)]
async fn run_in_cloud_sandbox_with_runner(
    ctx: &Context,
    flags: &RunFlagSet<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    args: &[String],
    backend: &Backend,
    opts: &Options,
    runner: &dyn CommandRunner,
) -> Result<()> {
    let inner_args = cloud_agent_args(flags, args)?;

    let mut create_output = Vec::new();
    let (name, create_result) = backend.create_cloud(ctx, opts, &mut create_output).await;
    if name.is_empty() {
        let _ = stderr.write_all(&create_output);
        return match create_result {
            Ok(()) => Err(CliError::Runtime(
                "sandbox CLI returned an empty cloud ID".into(),
            )),
            Err(e) => Err(sandbox_command_error(
                ctx,
                ExecFailure::Failed(e.to_string()),
            )),
        };
    }

    // Keep all fallible guest-output copies inside this block so cleanup still
    // runs if a CLI writer fails after cloud creation succeeds.
    let mut run_result: Result<()> = async {
        let _ = stderr.write_all(&create_output);
        let _ = writeln!(
            stderr,
            "Cloud sandbox: {name} (no host files uploaded; stopped when this run ends)"
        );

        match create_result {
            Ok(()) => {
                let env_flags = vec!["-e".to_string(), format!("SANDBOX_VM_ID={name}")];
                let mut command = backend.build_exec_cmd(
                    &name,
                    "",
                    sandbox_tty(flags),
                    &inner_args,
                    &env_flags,
                    &[],
                );
                // The process runner's captured streams are copied to Cobra's
                // writers after exit. Production stdin remains inherited.
                command.stdout = Output::Capture;
                command.stderr = Output::Capture;
                match runner.run(ctx, &command).await {
                    Err(e) => Err(sandbox_command_error(
                        ctx,
                        ExecFailure::Failed(e.to_string()),
                    )),
                    Ok(out) => {
                        stdout.write_all(&out.stdout)?;
                        stderr.write_all(&out.stderr)?;
                        if out.canceled {
                            Err(sandbox_command_error(
                                ctx,
                                ExecFailure::Failed(
                                    out.exit_error()
                                        .unwrap_or_else(|| "context canceled".into()),
                                ),
                            ))
                        } else if out.code == Some(0) {
                            Ok(())
                        } else {
                            Err(sandbox_command_error(ctx, ExecFailure::Exit(out.code)))
                        }
                    }
                }
            }
            Err(e) => Err(sandbox_command_error(
                ctx,
                ExecFailure::Failed(e.to_string()),
            )),
        }
    }
    .await;

    // Cancellation must not leave paid compute running. The sandbox TTL is
    // only the fallback if the client dies before this cleanup can finish.
    let cleanup_ctx = ctx.without_cancel();
    let mut stop_output = Vec::new();
    let stop_result = match tokio::time::timeout(
        Duration::from_secs(120),
        backend.stop(&cleanup_ctx, &name, &mut stop_output),
    )
    .await
    {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(format!("stopping sandbox {name}: timed out")),
    };
    let _ = stderr.write_all(&stop_output);
    if let Err(e) = stop_result {
        let _ = writeln!(
            stderr,
            "Warning: {e}; stop it with `sbx --cloud stop {name}`"
        );
        if run_result.is_ok() {
            run_result = Err(CliError::Runtime(e));
        }
    }
    let _ = writeln!(
        stderr,
        "Remote files remain in {name}. After stopping completes, restart with `sbx --cloud exec {name} true` before copying files with `sbx --cloud cp`; remove with `sbx --cloud rm --force {name}`."
    );
    run_result
}

/// `ResolveWithConfig` adapter for the CLI-owned user-config snapshot.
struct UserAliases<'a>(&'a userconfig::Config);

impl AliasStore for UserAliases<'_> {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn SourceAlias>>, String> {
        Ok(self
            .0
            .get_alias(name)
            .map(|alias| Arc::new(UserAlias(alias.clone())) as Arc<dyn SourceAlias>))
    }
}

struct UserAlias(userconfig::Alias);

impl SourceAlias for UserAlias {
    fn path(&self) -> &str {
        &self.0.path
    }

    fn has_options(&self) -> bool {
        self.0.has_options()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        &self.0
    }
}

#[cfg(test)]
#[path = "sandbox_cloud_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sandbox_cloud_port_tests.rs"]
mod cloud_tests;
