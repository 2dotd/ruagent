//! Port of `pkg/sandbox/cloud.go`: cloud sandbox creation and stop.

use std::io::Write;
use std::sync::LazyLock;
use std::time::Duration;

use rand::RngCore;
use regex::Regex;
use ruagent_config::GoDuration;
use ruagent_core::Context;

use crate::backend::Backend;
use crate::error::{Error, Result};
use crate::options::Options;

static CLOUD_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sbx_[a-zA-Z0-9_-]+$").unwrap());

/// How long to reconcile a create whose response was lost (Go
/// `context.WithTimeout(context.WithoutCancel(ctx), 30*time.Second)`).
const RECONCILE_TIMEOUT: Duration = Duration::from_secs(30);

impl Backend {
    /// Go `CreateCloud`: uses `sbx run`'s build target (v3 source kits,
    /// multi-kit assembly); `--detach` creates without starting a TUI.
    /// Returns the cloud ID even on error when the create is known to have
    /// committed. sbx stderr is forwarded to `stderr` once the command exits.
    pub async fn create_cloud(
        &self,
        ctx: &Context,
        opts: &Options,
        stderr: &mut (dyn Write + Send),
    ) -> (String, Result<()>) {
        // Never resume a sandbox by name: this random identity only serves to
        // reconcile a create whose response is interrupted.
        let mut nonce = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut nonce);
        let name = format!("docker-agent-{}", hex::encode(nonce));
        let mut args: Vec<String> = [
            "run",
            "--detach",
            "--new",
            "--name",
            &name,
            "--ttl",
            &GoDuration::from_std(opts.ttl).to_string(),
            "--on-timeout",
            "stop",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.extend(opts.kit_flags());
        if !opts.template.is_empty() {
            args.push("--template".into());
            args.push(opts.template.clone());
        } else {
            args.push(opts.agent().to_string());
        }
        let mut cmd = self.command(&[], args);
        cmd.graceful_cancel = true;

        let (out, mut err) = match self.exec(ctx, &cmd).await {
            Ok(out) => {
                let _ = stderr.write_all(&out.stderr);
                let err = out.exit_error().map(Error::msg);
                (out.stdout_str(), err)
            }
            Err(e) => (String::new(), Some(e)),
        };
        let trimmed = out.trim().to_string();
        let mut id = trimmed.clone();
        if !CLOUD_ID.is_match(&id) {
            id.clear();
            if err.is_none() {
                err = Some(Error::msg(format!(
                    "sandbox CLI returned an invalid cloud ID {trimmed:?}"
                )));
            }
        }
        let Some(err) = err else {
            return (id, Ok(()));
        };
        if id.is_empty() {
            // sbx may have committed the create before losing its response.
            let reconcile = Context::background();
            if let Ok(Ok(found)) =
                tokio::time::timeout(RECONCILE_TIMEOUT, self.cloud_id_for_name(&reconcile, &name))
                    .await
            {
                id = found;
            }
        }
        if id.is_empty() {
            let _ = writeln!(
                stderr,
                "Cloud creation outcome is unknown for {name}; check `sbx --cloud ls` before retrying. Its TTL stops compute if creation completed."
            );
        }
        (id, Err(err.wrap(format!("creating cloud sandbox {name}"))))
    }

    /// Go `Stop`: preserves the remote filesystem while releasing compute.
    pub async fn stop(&self, ctx: &Context, name: &str, stderr: &mut (dyn Write + Send)) -> Result<()> {
        let cmd = self.command(&[], ["stop", name]);
        let out = self.exec(ctx, &cmd).await;
        let out = out.map_err(|e| e.wrap(format!("stopping sandbox {name}")))?;
        // Go points both streams at stderr.
        let _ = stderr.write_all(&out.stdout);
        let _ = stderr.write_all(&out.stderr);
        match out.exit_error() {
            Some(e) => Err(Error::msg(format!("stopping sandbox {name}: {e}"))),
            None => Ok(()),
        }
    }

    pub(crate) async fn cloud_id_for_name(&self, ctx: &Context, name: &str) -> Result<String> {
        let all = self.list(ctx).await?;
        let mut id = String::new();
        let suffix = format!("/{name}");
        for entry in all {
            if entry.name != name && !entry.name.ends_with(&suffix) {
                continue;
            }
            if !id.is_empty() || !CLOUD_ID.is_match(&entry.id) {
                return Err(Error::msg(format!(
                    "ambiguous cloud sandbox identity for {name}"
                )));
            }
            id = entry.id;
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::runner::fake::{FakeRunner, Reply};
    use crate::runner::Cmd;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[tokio::test]
    async fn create_cloud_argv() {
        let runner = FakeRunner::new(|_| Reply::ok("sbx_test123\n"));
        let backend = Backend::with_runner(true, Arc::new(runner.clone()));
        let opts = Options {
            cloud: true,
            workload: "./workload".into(),
            kits: s(&["docker/mixin:v3", "./second"]),
            kit_args: s(&["greeting=hello world", "list=a,b"]),
            ttl: Duration::from_secs(3600),
            ..Default::default()
        };
        let (id, res) = backend
            .create_cloud(&Context::background(), &opts, &mut std::io::sink())
            .await;
        res.unwrap();
        assert_eq!(id, "sbx_test123");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        let argv = &calls[0].args;
        assert!(
            Regex::new(r"^docker-agent-[a-f0-9]{32}$").unwrap().is_match(&argv[5]),
            "{}",
            argv[5]
        );
        assert_eq!(
            argv,
            &s(&[
                "--cloud", "run", "--detach", "--new", "--name", &argv[5], "--ttl", "1h0m0s",
                "--on-timeout", "stop", "--kit", "docker/mixin:v3", "--kit", "./second",
                "--kit-arg", "greeting=hello world", "--kit-arg", "list=a,b", "./workload",
            ])
        );
        assert!(calls[0].graceful_cancel);

        let exec = backend.build_exec_cmd(&id, "", true, &[], &[], &[]);
        assert!(exec.args.contains(&"-t".to_string()));
        assert!(exec.graceful_cancel);
        let exec = backend.build_exec_cmd(&id, "", false, &[], &[], &[]);
        assert!(!exec.args.contains(&"-w".to_string()));
    }

    #[tokio::test]
    async fn create_cloud_template_replaces_agent() {
        let runner = FakeRunner::new(|_| Reply::ok("sbx_x\n"));
        let backend = Backend::with_runner(true, Arc::new(runner.clone()));
        let opts = Options {
            template: "image:v1".into(),
            ttl: Duration::from_secs(90),
            ..Default::default()
        };
        let (_, res) = backend
            .create_cloud(&Context::background(), &opts, &mut std::io::sink())
            .await;
        res.unwrap();
        let args = &runner.calls()[0].args;
        assert_eq!(&args[7], "1m30s");
        assert_eq!(&args[args.len() - 2..], &s(&["--template", "image:v1"])[..]);
    }

    #[tokio::test]
    async fn create_cloud_invalid_id_reconciles_from_listing() {
        let runner = FakeRunner::new(|c: &Cmd| match c.args[1].as_str() {
            "run" => Reply::ok("garbage\n"),
            "ls" => Reply::ok(r#"[{"id":"sbx_found","name":"team/someone-else"}]"#),
            _ => Reply::exit(99),
        });
        let backend = Backend::with_runner(true, Arc::new(runner.clone()));
        let mut stderr = Vec::new();
        let (id, res) = backend
            .create_cloud(&Context::background(), &Options::default(), &mut stderr)
            .await;
        // The listing does not contain our random name, so the outcome is unknown.
        assert_eq!(id, "");
        let err = res.unwrap_err().to_string();
        assert!(err.starts_with("creating cloud sandbox docker-agent-"), "{err}");
        assert!(err.ends_with(r#"sandbox CLI returned an invalid cloud ID "garbage""#), "{err}");
        assert!(String::from_utf8(stderr).unwrap().contains("Cloud creation outcome is unknown"));
        assert_eq!(runner.call_lines()[1], "--cloud ls --json");
    }

    #[tokio::test]
    async fn create_cloud_failure_finds_committed_sandbox() {
        let name = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = name.clone();
        let runner = FakeRunner::new(move |c: &Cmd| match c.args[1].as_str() {
            "run" => {
                *seen.lock().unwrap() = c.args[5].clone();
                Reply::fail(1, "connection reset\n")
            }
            "ls" => Reply::ok(format!(
                r#"[{{"id":"sbx_committed","name":"org/{}"}}]"#,
                seen.lock().unwrap()
            )),
            _ => Reply::exit(99),
        });
        let backend = Backend::with_runner(true, Arc::new(runner));
        let mut stderr = Vec::new();
        let (id, res) = backend
            .create_cloud(&Context::background(), &Options::default(), &mut stderr)
            .await;
        assert_eq!(id, "sbx_committed");
        let err = res.unwrap_err().to_string();
        assert_eq!(
            err,
            format!("creating cloud sandbox {}: exit status 1", name.lock().unwrap())
        );
        assert_eq!(String::from_utf8(stderr).unwrap(), "connection reset\n");
    }

    #[tokio::test]
    async fn cloud_id_for_name_rejects_ambiguity() {
        let runner = FakeRunner::new(|_| {
            Reply::ok(r#"[{"id":"sbx_a","name":"n"},{"id":"sbx_b","name":"x/n"}]"#)
        });
        let backend = Backend::with_runner(true, Arc::new(runner));
        let err = backend
            .cloud_id_for_name(&Context::background(), "n")
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "ambiguous cloud sandbox identity for n");

        let runner = FakeRunner::new(|_| Reply::ok(r#"[{"id":"bad","name":"n"}]"#));
        let backend = Backend::with_runner(true, Arc::new(runner));
        assert!(backend
            .cloud_id_for_name(&Context::background(), "n")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn stop_argv_and_error() {
        let runner = FakeRunner::new(|_| Reply::fail(2, "nope\n"));
        let backend = Backend::with_runner(true, Arc::new(runner.clone()));
        let mut stderr = Vec::new();
        let err = backend
            .stop(&Context::background(), "sbx_1", &mut stderr)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "stopping sandbox sbx_1: exit status 2");
        assert_eq!(runner.call_lines(), ["--cloud stop sbx_1"]);
        assert_eq!(String::from_utf8(stderr).unwrap(), "nope\n");
    }
}
