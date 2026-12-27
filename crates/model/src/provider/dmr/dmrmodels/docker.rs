//! Port of `dmrmodels/docker.go`: the Docker connection context value plus
//! the RU Docker CLI seam that replaces Go's `exec.Command` plumbing.
//!
//! Go threads a `dockerConnection` (CLI args + a `net.Conn` dial func) through
//! `context.Context`; `DockerCommand` prepends the connection args to every
//! `docker` invocation and the dial func backs an `http.Transport` for the
//! Docker unix socket. RU keeps the same context-value semantics, but the
//! dial func is recorded rather than wired: reqwest cannot accept a custom
//! connector without a new dependency, so the `model-runner.docker.internal`
//! desktop-engine route resolves to Go's exact URL and rides the default
//! transport (deviation, see `resolve.rs`).

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;

/// Go `dial func(context.Context) (net.Conn, error)`. RU never dials through
/// it (no custom-connector support in reqwest); it exists so callers and
/// tests can observe whether a selection probed the engine.
pub type DockerDial = Arc<dyn Fn(&Context) -> std::io::Result<()> + Send + Sync + 'static>;

/// Go `dockerConnection` (docker.go): Docker CLI connection settings supplied
/// by the caller via [`context_with_docker_connection`].
#[derive(Clone)]
pub struct DockerConnection {
    /// Prepended to every `docker` invocation (Go `DockerCommand`).
    pub args: Vec<String>,
    /// Go dials this for the unix-socket HTTP transport; RU records only.
    pub dial: Option<DockerDial>,
}

/// Go `ContextWithDockerConnection`.
pub fn context_with_docker_connection(
    ctx: &Context,
    args: Vec<String>,
    dial: Option<DockerDial>,
) -> Context {
    ctx.with_value(DockerConnection { args, dial })
}

/// Go `HasDockerConnection(ctx)`: reports whether the caller supplied a
/// Docker connection.
pub fn has_docker_connection(ctx: &Context) -> bool {
    ctx.value::<DockerConnection>().is_some()
}

/// Go `DockerCommand`: builds the argument list for a `docker` invocation,
/// prepending the selected connection's args. The runner prepends `docker`.
pub fn docker_command_args(ctx: &Context, args: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(conn) = ctx.value::<DockerConnection>() {
        out.extend(conn.args.iter().cloned());
    }
    out.extend(args.iter().map(|s| (*s).to_string()));
    out
}

/// RU seam for Go's `exec.CommandContext(ctx, "docker", ...)` (docker.go
/// `DockerCommand`, resolve.go `DockerModelEndpointAndEngine`, pull.go
/// unload): tests and embedders inject a fake CLI instead of a PATH shim.
#[async_trait]
pub trait DockerCli: Send + Sync {
    /// Runs `docker <args>`; `Ok(stdout)` on exit 0, [`DockerCliError`]
    /// otherwise. `args` never includes the `docker` binary itself.
    async fn run(&self, ctx: &Context, args: &[String]) -> Result<String, DockerCliError>;
}

/// Go `cmd.Run()` failure as wrapped by
/// `fmt.Errorf("%s: %s: %w", strings.Join(cmd.Args, " "), trim(stderr), err)`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub struct DockerCliError {
    /// Full argv after the `docker` binary (connection args included).
    pub args: Vec<String>,
    /// Combined stderr of the failed invocation, verbatim.
    pub stderr: String,
    /// Go `*exec.ExitError.Error()` → `exit status N`; the spawn-failure
    /// text otherwise.
    pub exit: String,
}

impl std::fmt::Display for DockerCliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "docker {}: {}: {}",
            self.args.join(" "),
            self.stderr.trim_end(),
            self.exit
        )
    }
}

/// Inject a Docker CLI implementation into a context; absent means the real
/// `docker` binary on PATH.
pub fn with_docker_cli(ctx: &Context, cli: Arc<dyn DockerCli>) -> Context {
    ctx.with_value(cli)
}

/// The CLI for this context: the injected one, or [`CliDockerRunner`].
pub fn docker_cli(ctx: &Context) -> Arc<dyn DockerCli> {
    ctx.value::<Arc<dyn DockerCli>>()
        .cloned()
        .unwrap_or_else(|| Arc::new(CliDockerRunner))
}

/// The real runner: spawns `docker <args>` (Go `exec.CommandContext`).
pub struct CliDockerRunner;

#[async_trait]
impl DockerCli for CliDockerRunner {
    async fn run(&self, _ctx: &Context, args: &[String]) -> Result<String, DockerCliError> {
        let mut cmd = tokio::process::Command::new("docker");
        cmd.args(args).kill_on_drop(true);
        // Go `DockerModelEndpointAndEngine` pipes the child's stdout/stderr
        // into buffers: unpiped stdio is inherited by the terminal and
        // `wait_with_output` then reports empty streams, so the CLI's usage
        // error never reaches `is_not_installed_error`.
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        let child = cmd.spawn().map_err(|e| DockerCliError {
            args: args.to_vec(),
            stderr: String::new(),
            // Go surfaces `exec: "docker": executable file not found in $PATH`;
            // tokio surfaces the OS error. Both are opaque spawn failures.
            exit: e.to_string(),
        })?;
        let out = child.wait_with_output().await.map_err(|e| DockerCliError {
            args: args.to_vec(),
            stderr: String::new(),
            exit: e.to_string(),
        })?;
        if !out.status.success() {
            return Err(DockerCliError {
                args: args.to_vec(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                exit: match out.status.code() {
                    Some(code) => format!("exit status {code}"),
                    None => "exit status: signal".to_string(),
                },
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::dmr::testutil::{env_lock, EnvGuard};

    /// Go `DockerModelEndpointAndEngine` captures the child's stderr, so the
    /// `unknown flag: --json` usage error reaches `is_not_installed_error`.
    /// Without piped stdio the fake CLI's stderr leaked to the terminal and
    /// `wait_with_output` returned an empty stream, so doctor fell through to
    /// `unreachable` instead of `not-installed`.
    #[allow(clippy::await_holding_lock)] // serializes env mutation, as list.rs does
    #[tokio::test]
    async fn cli_runner_captures_child_stderr() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("docker");
        std::fs::write(
            &bin,
            "#!/bin/sh\necho 'unknown flag: --json' >&2\necho 'Usage: docker model list' >&2\nexit 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!(
            "{}:{}",
            dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let _g = EnvGuard::set("PATH", &path);

        let args: Vec<String> = ["model", "list", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let err = CliDockerRunner
            .run(&Context::background(), &args)
            .await
            .expect_err("the fake docker must fail");
        assert!(
            err.stderr.contains("unknown flag: --json"),
            "child stderr must be captured, got {err:?}"
        );
        assert_eq!(err.exit, "exit status 1");
    }
}
