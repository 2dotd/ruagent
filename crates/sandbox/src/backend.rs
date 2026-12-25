//! Port of `pkg/sandbox/backend.go`: the `sbx` CLI backend.

use std::sync::{Arc, Mutex};

use ruagent_core::Context;

use crate::error::{Error, Result};
use crate::loginkit::first_non_empty_line;
use crate::runner::{Cmd, CmdOutput, CommandRunner, TokioRunner};

pub(crate) const SBX: &str = "sbx";

/// Docker Agent can itself run as a Docker CLI plugin; the inherited marker
/// would make sbx believe it is one too.
pub(crate) const PLUGIN_ENV: &str = "DOCKER_CLI_PLUGIN_ORIGINAL_CLI_COMMAND";

/// Go `Backend`: invokes the standalone sbx CLI in local or cloud mode.
pub struct Backend {
    pub(crate) cloud: bool,
    pub(crate) runner: Arc<dyn CommandRunner>,
    /// Cached `sbx version` stdout (Go `versionChecked` / `versionOut`).
    version: Mutex<Option<String>>,
}

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backend").field("cloud", &self.cloud).finish()
    }
}

impl Backend {
    /// Go `NewBackend`.
    pub fn new(cloud: bool) -> Self {
        Self::with_runner(cloud, Arc::new(TokioRunner))
    }

    pub fn with_runner(cloud: bool, runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            cloud,
            runner,
            version: Mutex::new(None),
        }
    }

    pub fn is_cloud(&self) -> bool {
        self.cloud
    }

    /// Go `AllowHosts`: adds a sandbox-scoped network allow rule for every
    /// host (optional `:port` suffix). Empty entries are skipped; entries
    /// with a comma or whitespace are rejected because hosts are joined with
    /// commas for the policy engine, so one value could smuggle extra rules.
    pub async fn allow_hosts(&self, ctx: &Context, name: &str, hosts: &[String]) -> Result<()> {
        if name.is_empty() {
            return Ok(());
        }
        let mut cleaned = Vec::with_capacity(hosts.len());
        for h in hosts {
            let h = h.trim();
            if h.is_empty() {
                continue;
            }
            if h.contains([',', ' ', '\t']) {
                return Err(Error::msg(format!(
                    "refusing to allowlist host {h:?}: contains comma or whitespace"
                )));
            }
            cleaned.push(h.to_string());
        }
        if cleaned.is_empty() {
            return Ok(());
        }

        let joined = cleaned.join(",");
        let cmd = self.command(
            &[],
            ["policy", "allow", "network", "--sandbox", name, joined.as_str()],
        );
        let out = self.exec(ctx, &cmd).await?;
        if let Some(err) = out.exit_error() {
            return Err(Error::msg(format!(
                "{}: {err} (output: {})",
                cmd.argv().join(" "),
                out.combined().trim()
            )));
        }
        tracing::debug!(sandbox = name, hosts = ?cleaned, output = %out.combined().trim(), "Allowed sandbox network access");
        Ok(())
    }

    /// Go `command`: sbx argv (prefixed with `--cloud` in cloud mode) and env.
    pub(crate) fn command<I, S>(&self, env: &[(String, String)], args: I) -> Cmd
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut argv: Vec<String> = Vec::new();
        if self.cloud {
            argv.push("--cloud".into());
        }
        argv.extend(args.into_iter().map(Into::into));
        let mut cmd = Cmd::new(SBX, argv);
        cmd.env = env.to_vec();
        cmd.env.push((PLUGIN_ENV.into(), String::new()));
        cmd
    }

    /// Runs `cmd`; a spawn failure becomes an error with Go's wording.
    pub(crate) async fn exec(&self, ctx: &Context, cmd: &Cmd) -> Result<CmdOutput> {
        self.runner.run(ctx, cmd).await.map_err(Error::from)
    }

    pub(crate) fn set_version_output(&self, out: String) {
        *self.version.lock().unwrap_or_else(|e| e.into_inner()) = Some(out);
    }

    /// Go `versionOutput`: `sbx version` stdout, queried once.
    pub(crate) async fn version_output(&self, ctx: &Context) -> Result<String> {
        if let Some(out) = self
            .version
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Ok(out);
        }
        let cmd = self.command(&[], ["version"]);
        let out = match self.exec(ctx, &cmd).await {
            Ok(out) => out,
            Err(_) if ctx.cancel.is_cancelled() => {
                return Err(Error::canceled().wrap("querying sbx version"))
            }
            Err(e) => return Err(e.wrap("querying sbx version")),
        };
        if let Some(err) = out.exit_error() {
            if ctx.cancel.is_cancelled() || out.canceled {
                return Err(Error::canceled().wrap("querying sbx version"));
            }
            let msg = first_non_empty_line(&out.stderr_str());
            tracing::debug!(error = %err, stderr = %msg, "Failed to query sbx version");
            if !msg.is_empty() {
                return Err(Error::msg(format!("querying sbx version: {err} ({msg})")));
            }
            return Err(Error::msg(format!("querying sbx version: {err}")));
        }
        let version = out.stdout_str();
        self.set_version_output(version.clone());
        Ok(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::fake::{FakeRunner, Reply};

    #[tokio::test]
    async fn allow_hosts_rejects_comma_or_whitespace_entries() {
        let backend = Backend::with_runner(false, Arc::new(FakeRunner::new(|_| Reply::exit(0))));
        for host in [
            "good.example.com,evil.example.com",
            "good.example.com evil.example.com",
            "good.example.com\tother",
        ] {
            let err = backend
                .allow_hosts(&Context::background(), "sandbox-x", &[host.to_string()])
                .await
                .unwrap_err();
            assert!(err.to_string().contains("comma or whitespace"), "{host}: {err}");
        }
    }

    #[tokio::test]
    async fn allow_hosts_argv_spelling() {
        let runner = FakeRunner::new(|_| Reply::exit(0));
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        backend
            .allow_hosts(
                &Context::background(),
                "my-sbx",
                &["a.example.com".into(), "b.example.com".into()],
            )
            .await
            .unwrap();
        assert_eq!(
            runner.call_lines(),
            ["policy allow network --sandbox my-sbx a.example.com,b.example.com"]
        );
    }

    #[tokio::test]
    async fn allow_hosts_skips_empty_entries() {
        let runner = FakeRunner::new(|_| Reply::exit(99));
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        backend
            .allow_hosts(
                &Context::background(),
                "sandbox-x",
                &["".into(), "   ".into(), "\t".into()],
            )
            .await
            .unwrap();
        assert!(runner.calls().is_empty());
    }

    #[tokio::test]
    async fn allow_hosts_empty_name_is_noop() {
        let runner = FakeRunner::new(|_| Reply::exit(99));
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        backend
            .allow_hosts(&Context::background(), "", &["a.example.com".into()])
            .await
            .unwrap();
        assert!(runner.calls().is_empty());
    }

    #[tokio::test]
    async fn allow_hosts_failure_reports_argv_and_output() {
        let runner = FakeRunner::new(|_| Reply::fail(3, "denied\n"));
        let backend = Backend::with_runner(true, Arc::new(runner));
        let err = backend
            .allow_hosts(&Context::background(), "s", &["a.example.com:443".into()])
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "sbx --cloud policy allow network --sandbox s a.example.com:443: exit status 3 (output: denied)"
        );
    }

    #[tokio::test]
    async fn command_clears_plugin_marker_and_prefixes_cloud() {
        let backend = Backend::with_runner(true, Arc::new(FakeRunner::missing()));
        let cmd = backend.command(&[("FOO".into(), "bar".into())], ["ls"]);
        assert_eq!(cmd.argv(), ["sbx", "--cloud", "ls"]);
        assert_eq!(cmd.env_entries(), ["FOO=bar", &format!("{PLUGIN_ENV}=")]);
    }

    #[tokio::test]
    async fn version_output_is_cached() {
        let runner = FakeRunner::new(|_| Reply::ok("sbx version v0.56.0\n"));
        let backend = Backend::with_runner(false, Arc::new(runner.clone()));
        let ctx = Context::background();
        assert_eq!(backend.version_output(&ctx).await.unwrap(), "sbx version v0.56.0\n");
        assert_eq!(backend.version_output(&ctx).await.unwrap(), "sbx version v0.56.0\n");
        assert_eq!(runner.calls().len(), 1);
    }

    #[tokio::test]
    async fn version_output_cancelled_context() {
        let backend = Backend::with_runner(false, Arc::new(FakeRunner::new(|_| Reply::exit(0))));
        let ctx = Context::background();
        ctx.cancel.cancel();
        let err = backend.version_output(&ctx).await.unwrap_err();
        assert!(err.is_canceled());
        assert_eq!(err.to_string(), "querying sbx version: context canceled");
    }
}
