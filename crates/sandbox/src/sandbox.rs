//! Port of `pkg/sandbox/sandbox.go`: availability check, listing, ensure
//! (create or reuse), the exec command and env forwarding.

use ruagent_configload::config::Source;
use ruagent_core::Context;
use ruagent_platform::environment::{DynProvider, Provider, DOCKER_DESKTOP_TOKEN_ENV};
use serde::Deserialize;

use crate::backend::{Backend, SBX};
use crate::error::{Error, Result};
use crate::options::{csv_value, launch_name, Options};
use crate::paths::canonical_path;
use crate::runner::{Cmd, Input, Output};
use crate::source::{EnvVarGatherer, SourceResolver};

/// Go `Existing`: an existing Docker sandbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Existing {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub workspaces: Vec<String>,
}

impl Existing {
    /// Whether `dir` is mounted (workspaces may carry a ":ro" suffix).
    pub fn has_workspace(&self, dir: &str) -> bool {
        self.workspaces
            .iter()
            .any(|ws| ws.strip_suffix(":ro").unwrap_or(ws) == dir)
    }
}

impl Backend {
    /// Go `CheckAvailable`: checks sbx without requiring a local daemon.
    pub async fn check_available(&self, ctx: &Context) -> Result<()> {
        if let Err(e) = self.runner.look_path(SBX) {
            return Err(Error::msg(format!(
                "--sandbox requires Docker Sandboxes ({SBX}): {e}\nInstall from https://docs.docker.com/ai/sandboxes/"
            )));
        }
        let cmd = self.command(&[], ["version"]);
        let mode = if self.cloud { " with cloud support" } else { "" };
        let out = self
            .exec(ctx, &cmd)
            .await
            .map_err(|e| Error::msg(format!("--sandbox requires a working sbx CLI{mode}: {e}\n")))?;
        if let Some(err) = out.exit_error() {
            let text = format!("{}{}", out.stdout_str(), out.stderr_str());
            return Err(Error::msg(format!(
                "--sandbox requires a working sbx CLI{mode}: {err}\n{}",
                text.trim()
            )));
        }
        self.set_version_output(out.stdout_str());
        Ok(())
    }

    /// Go `ForWorkspace`: the first sandbox whose primary workspace is `wd`.
    pub async fn for_workspace(&self, ctx: &Context, wd: &str) -> Option<Existing> {
        self.all_for_workspace(ctx, wd).await.into_iter().next()
    }

    async fn all_for_workspace(&self, ctx: &Context, wd: &str) -> Vec<Existing> {
        let Ok(all) = self.list(ctx).await else {
            return Vec::new();
        };
        all.into_iter()
            .filter(|e| e.workspaces.first().is_some_and(|w| w == wd))
            .collect()
    }

    /// Go `Ensure`: reuses only the sandbox named for this launch
    /// configuration. Other sandboxes, including older docker-agent ones,
    /// are never removed.
    pub async fn ensure(
        &self,
        ctx: &Context,
        wd: &str,
        extras: &[String],
        config_dir: &str,
        login_kit: &str,
        opts: &Options,
    ) -> Result<String> {
        let wd = canonical_path(wd)
            .map_err(|e| e.wrap("resolving workspace path"))?
            .to_string_lossy()
            .into_owned();
        let config_dir = canonical_path(config_dir)
            .map_err(|e| e.wrap("resolving config dir"))?
            .to_string_lossy()
            .into_owned();
        let mut extras = extras.to_vec();
        if !login_kit.is_empty() {
            extras.push(login_kit.to_string());
        }
        extras.push(config_dir);
        let extras = clean_extras(&extras, &wd)?;
        let name = launch_name(&wd, Some(&extras), login_kit, opts)?;

        for candidate in self.list(ctx).await? {
            if candidate.name != name {
                continue;
            }
            let wanted: Vec<String> = std::iter::once(wd.clone())
                .chain(extras.iter().map(|e| format!("{e}:ro")))
                .collect();
            if !same_workspaces(&candidate.workspaces, &wanted) {
                return Err(Error::msg(format!(
                    "sandbox {name} already exists with different mounts; refusing to replace it"
                )));
            }
            return Ok(name);
        }

        let mut args = vec!["create".to_string(), "--name".into(), name.clone()];
        args.extend(opts.kit_flags());
        if !opts.template.is_empty() {
            args.push("-t".into());
            args.push(opts.template.clone());
        }
        if !login_kit.is_empty() {
            args.push(format!("--kit={}", csv_value(login_kit)));
        }
        args.push(opts.agent().to_string());
        args.push(wd);
        args.extend(extras.iter().map(|e| format!("{e}:ro")));
        let mut cmd = self.command(&[], args);
        cmd.stdin = Input::Inherit;
        // Keep machine-readable agent output separate from provisioning messages.
        cmd.stdout = Output::HostStderr;
        cmd.stderr = Output::HostStderr;
        let out = self
            .exec(ctx, &cmd)
            .await
            .map_err(|e| e.wrap("sandbox create failed"))?;
        if let Some(err) = out.exit_error() {
            return Err(Error::msg(format!("sandbox create failed: {err}")));
        }
        Ok(name)
    }

    pub(crate) async fn list(&self, ctx: &Context) -> Result<Vec<Existing>> {
        let cmd = self.command(&[], ["ls", "--json"]);
        let out = self
            .exec(ctx, &cmd)
            .await
            .map_err(|e| e.wrap("listing sandboxes"))?;
        if let Some(err) = out.exit_error() {
            return Err(Error::msg(format!("listing sandboxes: {err}")));
        }
        parse_listing(&out.stdout)
    }

    /// Go `BuildExecCmd`: the interactive `sbx exec` command. The caller runs
    /// it with the host stdio (see [`Cmd::to_tokio`]).
    pub fn build_exec_cmd(
        &self,
        name: &str,
        wd: &str,
        tty: bool,
        cagent_args: &[String],
        env_flags: &[String],
        env_vars: &[String],
    ) -> Cmd {
        let mut args: Vec<String> = vec!["exec".into(), "-i".into()];
        if tty {
            args.push("-t".into());
        }
        if !wd.is_empty() {
            args.push("-w".into());
            args.push(wd.into());
        }
        args.extend(env_flags.iter().cloned());
        // C.UTF-8 is the only UTF-8 locale in the template image; a missing
        // one (en_US.UTF-8) makes vim fall back to latin1 and mangle input.
        for e in ["TERM=xterm-256color", "COLORTERM=truecolor", "LANG=C.UTF-8"] {
            args.push("-e".into());
            args.push(e.into());
        }
        args.extend([name.to_string(), "docker-agent".into(), "run".into()]);
        args.extend(cagent_args.iter().cloned());

        let env: Vec<(String, String)> = env_vars
            .iter()
            .map(|kv| match kv.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => (kv.clone(), String::new()),
            })
            .collect();
        let mut cmd = self.command(&env, args);
        cmd.graceful_cancel = self.cloud;
        cmd.stdin = Input::Inherit;
        cmd.stdout = Output::Inherit;
        cmd.stderr = Output::Inherit;
        cmd
    }
}

/// Recent sbx releases print an array; older ones wrap it in an object.
fn parse_listing(out: &[u8]) -> Result<Vec<Existing>> {
    #[derive(Deserialize)]
    struct Wrapped {
        #[serde(default)]
        sandboxes: Option<Vec<Existing>>,
    }
    let text = String::from_utf8_lossy(out);
    let parsed = if text.trim_start().starts_with('[') {
        serde_json::from_str::<Option<Vec<Existing>>>(&text)
    } else {
        serde_json::from_str::<Option<Wrapped>>(&text).map(|w| w.and_then(|w| w.sandboxes))
    };
    parsed
        .map(Option::unwrap_or_default)
        .map_err(|e| Error::msg(format!("decoding sandbox list: {e}")))
}

/// Go `cleanExtras`: drops empty entries, canonicalises the rest, removes
/// duplicates and anything resolving to `wd` (already mounted read-write;
/// a second mount would shadow it). `wd` must already be canonical.
pub(crate) fn clean_extras(extras: &[String], wd: &str) -> Result<Vec<String>> {
    let mut seen = std::collections::HashSet::from([wd.to_string()]);
    let mut cleaned = Vec::with_capacity(extras.len());
    for e in extras {
        if e.is_empty() {
            continue;
        }
        let abs = canonical_path(e)
            .map_err(|err| err.wrap(format!("resolving extra workspace {e:?}")))?
            .to_string_lossy()
            .into_owned();
        if seen.insert(abs.clone()) {
            cleaned.push(abs);
        }
    }
    Ok(cleaned)
}

pub(crate) fn same_workspaces(actual: &[String], wanted: &[String]) -> bool {
    if actual.len() != wanted.len() || actual.is_empty() || actual[0] != wanted[0] {
        return false;
    }
    let mut a = actual[1..].to_vec();
    let mut w = wanted[1..].to_vec();
    a.sort();
    w.sort();
    a == w
}

/// Env vars [`env_for_source`] never forwards. Docker Desktop proxies the
/// API keys; DOCKER_TOKEN is the caller's business (the login kit's
/// proxy-managed sentinel, or an explicit forward for localhost gateways).
pub const PROXY_MANAGED_ENV_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GOOGLE_API_KEY",
    "MISTRAL_API_KEY",
    "OPENROUTER_API_KEY",
    "XAI_API_KEY",
    "NEBIUS_API_KEY",
    DOCKER_DESKTOP_TOKEN_ENV,
];

/// Go `EnvForAgent`: resolves the agent and gathers the env vars it
/// requires. Returns `-e KEY` flags for `sbx exec` and `KEY=VALUE` entries
/// for the exec process environment.
pub async fn env_for_agent(
    ctx: &Context,
    resolver: &dyn SourceResolver,
    agent_ref: &str,
    env: DynProvider,
    flavors: &[String],
    gatherer: &dyn EnvVarGatherer,
) -> (Vec<String>, Vec<String>) {
    if agent_ref.is_empty() {
        return Default::default();
    }
    let source = match resolver.resolve(agent_ref, Some(env.clone())) {
        Ok(s) => s,
        Err(e) => {
            tracing::debug!(error = %e, "Failed to resolve agent for sandbox");
            return Default::default();
        }
    };
    env_for_source(ctx, source.as_ref(), env.as_ref(), flavors, gatherer).await
}

/// Go `EnvForSource`: credentials for an already resolved agent selection.
pub async fn env_for_source(
    ctx: &Context,
    source: &dyn Source,
    env: &dyn Provider,
    flavors: &[String],
    gatherer: &dyn EnvVarGatherer,
) -> (Vec<String>, Vec<String>) {
    let names = match gatherer.gather(ctx, source, env, flavors).await {
        Ok(n) => n,
        Err(e) => {
            tracing::debug!(error = %e, "Failed to gather agent env vars for sandbox");
            return Default::default();
        }
    };
    let (mut flags, mut vars) = (Vec::new(), Vec::new());
    for name in names {
        if PROXY_MANAGED_ENV_VARS.contains(&name.as_str()) {
            continue;
        }
        match env.get(ctx, &name).await {
            Some(v) if !v.is_empty() => {
                flags.push("-e".into());
                flags.push(name.clone());
                vars.push(format!("{name}={v}"));
            }
            _ => {}
        }
    }
    (flags, vars)
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;
