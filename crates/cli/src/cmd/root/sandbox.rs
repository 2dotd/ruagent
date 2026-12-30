//! Port of `cmd/root/sandbox.go`: the `run --sandbox` path that re-launches
//! the agent inside a Docker sandbox through the `sbx` CLI
//! (`ruagent-sandbox`), plus the sandbox-default resolution consulted before
//! dispatch.
//!
//! Deviations (docs/port/cli.md):
//! - Go walks the cobra flag set (`cmd.Flags().Visit`); [`RunFlagSet`] walks
//!   the clap `run` command and its matches instead, in the same sorted order.
//! - The `sandbox.exec` OTel span (`genai.StartSandboxExec`,
//!   `InjectSandboxEnv`) is not emitted: telemetry is not ported.
//! - `context.DeadlineExceeded` (exit 124) has no counterpart: the Rust
//!   [`Context`] only carries cancellation.

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use clap::builder::ValueRange;
use clap::{Arg, ArgAction, ArgMatches};
use ruagent_config::latest;
use ruagent_configload::config::sources::{
    builtin_agent_names, resolve, resolve_with_config, Alias as SourceAlias, AliasStore,
    ResolveOptions,
};
use ruagent_configload::config::{
    gather_env_vars_for_models, gather_env_vars_for_tools, load, load_hook_drop_ins,
    merge_agent_hooks, merge_global_providers, merge_hooks, required_evaluator_env_vars, DynSource,
    LoadOptions, RuntimeConfig as LoaderRuntimeConfig, Source,
};
use ruagent_core::Context;
use ruagent_model::provider::options::{self, Opt};
use ruagent_platform::environment::{
    in_sandbox, is_trusted_docker_url, new_default_provider, DynProvider, Provider,
    DOCKER_DESKTOP_TOKEN_ENV,
};
use ruagent_sandbox::runner::{CommandRunner, TokioRunner};
use ruagent_sandbox::{kit, Backend, EnvVarGatherer, Options, SourceResolver};

use super::doctor::global_hooks;
use super::flags::ENV_MODELS_GATEWAY;
use super::resolve_data_dir;
use crate::error::{CliError, Result, StatusError};
use crate::userconfig;

/// Go `modelsdev.APIHost`.
pub(super) const MODELS_DEV_API_HOST: &str = "models.dev";
/// Go `skills.KitDirEnv`.
pub(super) const KIT_DIR_ENV: &str = "DOCKER_AGENT_KIT_DIR";

/// Go `resolveSandboxDefault`: decides whether the sandbox path should be
/// taken when `--sandbox` was not passed on the CLI. The first source
/// declaring sandbox wins, in priority order: an alias entry, then the
/// agent's own `runtime.sandbox`. The loaded config (if any) rides along so
/// callers can reuse it without paying resolve+load twice.
pub(super) async fn resolve_sandbox_default(
    ctx: &Context,
    agent_ref: &str,
    current: bool,
    flavors: &[String],
) -> (bool, Option<latest::Config>) {
    if agent_ref.is_empty() {
        return (current, None);
    }
    let cfg = load_agent_config(ctx, agent_ref, flavors).await;
    if current {
        return (current, cfg);
    }
    if resolve_alias_sandbox(agent_ref) {
        return (true, cfg);
    }
    let sandbox = cfg
        .as_ref()
        .and_then(|c| c.runtime.as_ref())
        .is_some_and(|r| r.sandbox);
    (sandbox, cfg)
}

/// Go `sources.ResolveAlias(agentRef)` filtered to `alias.Sandbox`, against
/// the cli's own `userconfig` (the configload `Alias` trait hides the
/// sandbox field).
fn resolve_alias_sandbox(agent_ref: &str) -> bool {
    let name = if agent_ref.is_empty() {
        "default"
    } else {
        agent_ref
    };
    match userconfig::load() {
        Ok(cfg) => cfg
            .get_alias(name)
            .is_some_and(|a| a.has_options() && a.sandbox),
        Err(e) => {
            tracing::warn!(error = %e, "Failed to load user config; aliases are unavailable");
            false
        }
    }
}

/// Go `agentNetworkAllowlist`: the hosts declared in
/// `runtime.network_allowlist`. Entries with a comma or whitespace are
/// dropped so one malformed value cannot smuggle several proxy rules.
pub(super) fn agent_network_allowlist(cfg: Option<&latest::Config>) -> Vec<String> {
    let Some(rt) = cfg.and_then(|c| c.runtime.as_ref()) else {
        return Vec::new();
    };
    rt.network_allowlist
        .iter()
        .filter(|h| {
            let bad = h.contains([',', ' ', '\t']);
            if bad {
                tracing::warn!(host = %h, "Ignoring invalid network_allowlist entry; contains comma or whitespace");
            }
            !bad
        })
        .cloned()
        .collect()
}

/// Go `loadAgentConfig`: best-effort resolve+load; `None` on any failure so
/// callers fall through to the path that surfaces a proper error.
pub(super) async fn load_agent_config(
    ctx: &Context,
    agent_ref: &str,
    flavors: &[String],
) -> Option<latest::Config> {
    if agent_ref.is_empty() {
        return None;
    }
    let source = resolve(agent_ref, None, &ResolveOptions::default()).ok()?;
    load(ctx, source.as_ref(), load_options(flavors)).await.ok()
}

fn load_options(flavors: &[String]) -> LoadOptions {
    LoadOptions::new()
        .with_flavors(flavors.iter().cloned())
        .with_versions(Some(ruagent_config::legacy::register))
}

/// Go `cmd.Flags()` for a parsed `run` invocation: the clap `run` command
/// (with the root's global flags propagated) and its matches. Flags are
/// addressed by their long name, as in cobra.
pub(super) struct RunFlagSet<'a> {
    cmd: clap::Command,
    matches: Option<&'a ArgMatches>,
}

impl<'a> RunFlagSet<'a> {
    pub(super) fn new(matches: Option<&'a ArgMatches>) -> Self {
        let mut root = super::build_command();
        root.build();
        let cmd = root
            .find_subcommand("run")
            .cloned()
            .expect("run subcommand");
        Self { cmd, matches }
    }

    fn arg(&self, long: &str) -> Option<&Arg> {
        self.cmd
            .get_arguments()
            .find(|a| a.get_long() == Some(long))
    }

    fn arg_changed(&self, arg: &Arg) -> bool {
        super::Changed(self.matches).get(arg.get_id().as_str())
    }

    /// Go `cmd.Flags().Changed(name)`.
    pub(super) fn changed(&self, long: &str) -> bool {
        self.arg(long).is_some_and(|a| self.arg_changed(a))
    }

    /// The raw values given for `arg`, or its defaults when not set.
    fn raw_values(&self, arg: &Arg) -> Vec<String> {
        let given = self.matches.and_then(|m| {
            m.try_get_raw(arg.get_id().as_str())
                .ok()
                .flatten()
                .map(|vals| {
                    vals.map(|v| v.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                })
        });
        given.unwrap_or_else(|| {
            arg.get_default_values()
                .iter()
                .map(|v| v.to_string_lossy().into_owned())
                .collect()
        })
    }

    /// Go `flag.Value.String()` for a scalar flag ("" for unknown flags).
    pub(super) fn value(&self, long: &str) -> String {
        self.arg(long)
            .and_then(|a| self.raw_values(a).into_iter().next())
            .unwrap_or_default()
    }

    /// Go `cmd.Flags().GetBool(name)`; false for unknown flags.
    pub(super) fn get_bool(&self, long: &str) -> bool {
        self.arg(long)
            .is_some_and(|a| is_bool_flag(a) && bool_value(&self.raw_values(a)))
    }

    /// Go `cmd.Flags().GetStringArray(name)`.
    pub(super) fn get_strings(&self, long: &str) -> Vec<String> {
        self.arg(long)
            .filter(|a| self.arg_changed(a))
            .map(|a| self.raw_values(a))
            .unwrap_or_default()
    }

    /// Long names of every changed flag (Go `Flags().VisitAll` + `Changed`).
    pub(super) fn changed_longs(&self) -> Vec<String> {
        self.visit()
            .into_iter()
            .filter_map(|a| a.get_long().map(str::to_string))
            .collect()
    }

    /// Go `cmd.Flags().Visit`: changed flags in lexicographic order.
    fn visit(&self) -> Vec<&Arg> {
        let mut args: Vec<&Arg> = self
            .cmd
            .get_arguments()
            .filter(|a| a.get_long().is_some() && self.arg_changed(a))
            .collect();
        args.sort_by_key(|a| a.get_long());
        args
    }
}

/// Go pflag `bool` flags: clap `SetTrue`/`SetFalse`, or the `go_bool` style
/// (an optional value with a boolean default).
fn is_bool_flag(arg: &Arg) -> bool {
    if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
        return true;
    }
    let defaults = arg.get_default_values();
    arg.get_num_args() == Some(ValueRange::new(0..=1))
        && defaults.len() == 1
        && (defaults[0] == "true" || defaults[0] == "false")
}

fn bool_value(raw: &[String]) -> bool {
    raw.last()
        .is_some_and(|v| super::flags::parse_go_bool(v).unwrap_or(false))
}

/// Go pflag `SliceValue`: repeatable (`stringArray`) or comma-split
/// (`stringSlice`) flags.
fn is_slice_flag(arg: &Arg) -> bool {
    matches!(arg.get_action(), ArgAction::Append) || arg.get_value_delimiter().is_some()
}

/// One CSV field as Go `encoding/csv` writes it, so a `stringSlice` item
/// round-trips through the guest's flag parser.
pub(super) fn csv_field(item: &str) -> String {
    let needs_quotes = item == "\\."
        || item.contains([',', '"', '\r', '\n'])
        || item.starts_with(char::is_whitespace);
    if !needs_quotes {
        return item.to_string();
    }
    format!("\"{}\"", item.replace('"', "\"\""))
}

/// Go `runInSandbox`: ensures a sandbox exists for this launch
/// configuration, then executes the agent inside it via `sbx exec`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_in_sandbox(
    ctx: &Context,
    flags: &RunFlagSet<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    args: &[String],
    run_config: &LoaderRuntimeConfig,
    no_kit: bool,
    opts: &Options,
) -> Result<()> {
    if in_sandbox() {
        return Err(CliError::Runtime(format!(
            "already running inside a Docker sandbox (VM {})",
            std::env::var("SANDBOX_VM_ID").unwrap_or_default()
        )));
    }

    let backend = Backend::new(opts.cloud);
    backend.check_available(ctx).await.map_err(runtime_err)?;

    let agent_ref = args.first().map(String::as_str).unwrap_or("");

    if opts.cloud {
        return super::sandbox_cloud::run_in_cloud_sandbox(
            ctx, flags, stdout, stderr, args, &backend, opts,
        )
        .await;
    }

    let user_cfg =
        userconfig::load().map_err(|e| CliError::Runtime(format!("loading user config: {e}")))?;
    let config_dir = canonical(&ruagent_support::paths::get_config_dir())
        .map_err(|e| CliError::Runtime(format!("resolving config directory: {e}")))?;

    // A Docker gateway authenticates through the sandbox proxy's sbx-login
    // injection instead of a forwarded token; without the kit its requests
    // cannot authenticate at all, so a write failure is fatal.
    let login_kit = backend
        .login_kit(ctx, &run_config.models_gateway, opts)
        .await
        .map_err(|e| {
            CliError::Runtime(format!(
                "configuring gateway authentication for the sandbox: {e}"
            ))
        })?;

    // Absolute so it matches the workspace paths `sbx ls --json` returns.
    let working_dir = if run_config.working_dir.is_empty() {
        "."
    } else {
        run_config.working_dir.as_str()
    };
    let wd = canonical(Path::new(working_dir))
        .map_err(|e| CliError::Runtime(format!("resolving workspace path: {e}")))?;

    let env: DynProvider = Arc::new(new_default_provider());
    let (source, alias) =
        resolve_with_config(agent_ref, &UserAliases(&user_cfg), Some(env.clone()))
            .map_err(|e| CliError::Runtime(format!("resolving agent: {e}")))?;
    let alias: Option<userconfig::Alias> =
        alias.and_then(|a| a.as_any().downcast_ref::<userconfig::Alias>().cloned());
    let (resolved, builtin_dir) =
        ruagent_sandbox::guest_agent_ref(ctx, &ConfigSources, source.as_ref())
            .await
            .map_err(|e| CliError::Runtime(format!("preparing sandbox agent: {e}")))?;
    let mut forward_args = args.to_vec();
    match forward_args.first_mut() {
        Some(first) => *first = resolved,
        None => forward_args.push(resolved),
    }
    let state_dirs = sandbox_state_dirs(flags, &wd)?;
    let guest_args = docker_agent_args(
        flags,
        &forward_args,
        &config_dir,
        alias.as_ref(),
        &state_dirs,
    );

    let mut extras = vec![
        ruagent_sandbox::extra_workspace_for_source(&wd, source.as_ref()),
        builtin_dir,
    ];

    let mut kit_result: Option<kit::BuildResult> = None;
    if !no_kit && opts.workload.is_empty() && !agent_ref.is_empty() {
        let kit_opts = kit::Options {
            agent_ref: source.name(),
            source: Some(source.clone()),
            env_provider: Some(env.clone()),
            host_cwd: wd.clone().into(),
            workspace: wd.clone().into(),
            flavors: run_config.flavors.clone(),
            resolver: Some(Arc::new(ConfigSources)),
            skills: Some(Arc::new(kit::HostLocalSkills::new(wd.clone()))),
            ..Default::default()
        };
        match kit::build(ctx, &kit_opts).await {
            Err(e) => {
                tracing::warn!(error = %e, "docker-agent kit build failed; continuing without kit");
            }
            Ok(mut res) => {
                res.host_dir =
                    ruagent_sandbox::canonical_path(&res.host_dir).map_err(runtime_err)?;
                res.print_summary(stderr);
                extras.push(res.host_dir.to_string_lossy().into_owned());
                // The kit stays on disk between runs: the reused sandbox
                // holds a hard reference to its bind-mount path. It lives
                // in the cache keyed on a content hash, so disk usage is
                // bounded by the number of distinct agents.
                kit_result = Some(res);
            }
        }
    }

    let agent_cfg = load(ctx, source.as_ref(), load_options(&run_config.flavors))
        .await
        .map_err(|e| CliError::Runtime(format!("loading sandbox agent: {e}")))?;
    let agent_hosts = agent_network_allowlist(Some(&agent_cfg));
    let user_hosts = user_cfg.sandbox_allowlist.clone();

    print_models_gateway(stderr, &run_config.models_gateway);
    print_gateway_login_injection(stderr, &login_kit);
    if opts.workload.is_empty() {
        print_models_dev_allowance(stderr);
        print_tool_install_allowance(stderr, kit_result.as_ref());
        print_agent_network_allowlist(stderr, &agent_hosts);
        print_user_sandbox_allowlist(stderr, &user_hosts);
    } else {
        let _ = writeln!(
            stderr,
            "Sandbox kit: sbx manages skills, context, credentials, and network policy; host auto-kit disabled"
        );
    }

    let name = backend
        .ensure(ctx, &wd, &extras, &config_dir, &login_kit, opts)
        .await
        .map_err(runtime_err)?;

    // The template's default-deny proxy blocks every *.docker.com host and
    // the package registries the auto-installer needs; open the minimum.
    let tool_hosts = kit_result
        .as_ref()
        .map(|k| k.tool_install_hosts.clone())
        .unwrap_or_default();
    if opts.workload.is_empty() {
        allow_sandbox_hosts(
            ctx,
            &backend,
            &name,
            &run_config.models_gateway,
            &tool_hosts,
            &agent_hosts,
            &user_hosts,
        )
        .await;
    }

    // Sandbox dispatch precedes runOrExec, which normally loads inherited
    // hooks; merge them here without mutating the caller's config.
    let mut env_config = LoaderRuntimeConfig::from(run_config.config.clone());
    env_config.global_hooks = merge_hooks(
        merge_hooks(
            global_hooks(&user_cfg).as_ref(),
            load_hook_drop_ins().as_ref(),
        )
        .as_ref(),
        run_config.global_hooks.as_ref(),
    );
    let gatherer = RuntimeEnvGatherer {
        defaults: &env_config,
        env: env.clone(),
    };
    let (mut env_flags, mut env_vars) = ruagent_sandbox::env_for_source(
        ctx,
        source.as_ref(),
        env.as_ref(),
        &run_config.flavors,
        &gatherer,
    )
    .await;

    // By name, so a URL with credentials never shows up in the logged argv.
    let gateway = &run_config.models_gateway;
    if !gateway.is_empty() {
        env_flags.extend(["-e".to_string(), ENV_MODELS_GATEWAY.to_string()]);
        env_vars.push(format!("{ENV_MODELS_GATEWAY}={gateway}"));
    }

    // With the login kit DOCKER_TOKEN inside the sandbox is a proxy-managed
    // sentinel. Other trusted gateways (localhost, e.g. the record proxy)
    // still gate on it, so forward the current value as a one-shot.
    if login_kit.is_empty() && is_trusted_docker_url(gateway) {
        if let Some(token) = env
            .get(ctx, DOCKER_DESKTOP_TOKEN_ENV)
            .await
            .filter(|t| !t.is_empty())
        {
            env_flags.extend(["-e".to_string(), DOCKER_DESKTOP_TOKEN_ENV.to_string()]);
            env_vars.push(format!("{DOCKER_DESKTOP_TOKEN_ENV}={token}"));
        }
    }

    // `-e KEY=VALUE` sets it inside the container only; the host path means
    // nothing to the host sbx process.
    if let Some(k) = &kit_result {
        env_flags.extend([
            "-e".to_string(),
            format!("{KIT_DIR_ENV}={}", k.host_dir.display()),
        ]);
    }

    let sbx_cmd = backend.build_exec_cmd(
        &name,
        &wd,
        sandbox_tty(flags),
        &guest_args,
        &env_flags,
        &env_vars,
    );
    tracing::debug!(name = %name, args = ?sbx_cmd.argv(), "Executing in sandbox");

    match TokioRunner.run(ctx, &sbx_cmd).await {
        Err(e) => Err(sandbox_command_error(
            ctx,
            ExecFailure::Failed(e.to_string()),
        )),
        Ok(out) if out.canceled => Err(sandbox_command_error(
            ctx,
            ExecFailure::Failed(out.exit_error().unwrap_or_default()),
        )),
        Ok(out) if out.code == Some(0) => Ok(()),
        Ok(out) => Err(sandbox_command_error(ctx, ExecFailure::Exit(out.code))),
    }
}

fn runtime_err(e: ruagent_sandbox::Error) -> CliError {
    CliError::Runtime(e.to_string())
}

fn canonical(p: &Path) -> std::result::Result<String, ruagent_sandbox::Error> {
    ruagent_sandbox::canonical_path(p).map(|p| p.to_string_lossy().into_owned())
}

/// Go `dockerAgentArgs`: the guest `docker-agent run` argv. Host-only flags
/// are dropped, the remaining changed flags forwarded, alias options applied
/// and `--sandbox=false --` appended so the guest never recurses and
/// messages can never become flags.
pub(super) fn docker_agent_args(
    flags: &RunFlagSet<'_>,
    args: &[String],
    config_dir: &str,
    alias: Option<&userconfig::Alias>,
    extra_flags: &[String],
) -> Vec<String> {
    const SKIP: &[&str] = &[
        "sandbox",
        "config-dir",
        "no-kit",
        "template",
        "cloud",
        "sandbox-kit",
        "kit",
        "kit-arg",
        "sandbox-ttl",
        "models-gateway",
        "cache-dir",
        "data-dir",
        // Keep --debug, but let the guest open its own log.
        "log-file",
        "working-dir",
    ];

    let mut out = Vec::new();
    let mut has_yolo = false;
    let mut has_safety = false;
    for arg in flags.visit() {
        let name = arg.get_long().unwrap_or_default();
        if SKIP.contains(&name) {
            continue;
        }
        has_yolo |= name == "yolo";
        has_safety |= name == "safety";

        let values = flags.raw_values(arg);
        if is_bool_flag(arg) {
            out.push(format!("--{name}={}", bool_value(&values)));
        } else if is_slice_flag(arg) {
            let csv = arg.get_value_delimiter().is_some();
            for item in values {
                out.push(format!("--{name}"));
                out.push(if csv { csv_field(&item) } else { item });
            }
        } else {
            out.push(format!("--{name}"));
            out.push(values.into_iter().next().unwrap_or_default());
        }
    }

    if let Some(alias) = alias {
        let yolo = flags.get_bool("yolo");
        let session_changed = flags.changed("session");
        let mut safety = alias.safety.as_str().to_string();
        if safety.is_empty() && alias.yolo && !has_yolo {
            safety = latest::SafetyMode::AUTONOMOUS.to_string();
        }
        if !safety.is_empty() && !has_safety && (!has_yolo || !yolo) && !session_changed {
            out.extend(["--safety".to_string(), safety]);
            has_safety = true;
        }
        if !alias.model.is_empty() && !flags.changed("model") {
            out.extend(["--model".to_string(), alias.model.clone()]);
        }
        if alias.hide_tool_results && !flags.changed("hide-tool-results") {
            out.push("--hide-tool-results".to_string());
        }
    }
    if !has_yolo && !has_safety && !flags.changed("session") {
        out.push("--yolo".to_string());
    }

    if !config_dir.is_empty() {
        out.extend(["--config-dir".to_string(), config_dir.to_string()]);
    }
    out.extend(extra_flags.iter().cloned());
    // runtime.sandbox may be set in the agent config; never recurse.
    out.extend(["--sandbox=false".to_string(), "--".to_string()]);
    out.extend(args.iter().cloned());
    out
}

/// Go `allowSandboxHosts`: per-sandbox allow rules for every host the
/// in-sandbox runtime needs (models.dev always; the gateway, the kit's
/// tool-install hosts, the agent's and the user's allowlists when set).
/// Best-effort: failures are logged and the run proceeds.
async fn allow_sandbox_hosts(
    ctx: &Context,
    backend: &Backend,
    name: &str,
    gateway_url: &str,
    tool_install_hosts: &[String],
    agent_hosts: &[String],
    user_hosts: &[String],
) {
    let mut hosts = vec![MODELS_DEV_API_HOST.to_string()];
    hosts.extend(tool_install_hosts.iter().cloned());
    hosts.extend(agent_hosts.iter().cloned());
    hosts.extend(user_hosts.iter().cloned());

    if !gateway_url.is_empty() {
        let h = gateway_host_port(gateway_url);
        if h.is_empty() {
            tracing::debug!(gateway = %gateway_url, "Could not extract host from models-gateway URL; not allowlisting");
        } else {
            hosts.push(h);
        }
    }

    if let Err(e) = backend.allow_hosts(ctx, name, &hosts).await {
        tracing::warn!(sandbox = %name, hosts = ?hosts, error = %e, "Failed to allowlist sandbox hosts; the inner agent may see HTTP 403");
    }
}

/// The parts of a Go `url.URL` the gateway helpers use.
struct UrlParts<'a> {
    scheme: &'a str,
    user: Option<&'a str>,
    host: &'a str,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

/// Minimal Go `url.Parse` for `scheme://authority...` URLs. `None` for
/// anything without an authority or with a malformed port.
fn parse_authority_url(raw: &str) -> Option<UrlParts<'_>> {
    let (rest, fragment) = match raw.split_once('#') {
        Some((r, f)) => (r, Some(f)),
        None => (raw, None),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((r, q)) => (r, Some(q)),
        None => (rest, None),
    };
    let (scheme, after) = rest.split_once("://")?;
    let (authority, path) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, ""),
    };
    let (user, host) = match authority.rfind('@') {
        Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
        None => (None, authority),
    };
    if !valid_host_port(host) {
        return None;
    }
    Some(UrlParts {
        scheme,
        user,
        host,
        path,
        query,
        fragment,
    })
}

/// Go `url.parseHost` port check: an optional `:digits` after the host or
/// the bracketed IPv6 literal.
fn valid_host_port(host: &str) -> bool {
    let port = if let Some(rest) = host.strip_prefix('[') {
        match rest.find(']') {
            Some(i) => &rest[i + 1..],
            None => return false,
        }
    } else {
        match host.rfind(':') {
            Some(i) => &host[i..],
            None => "",
        }
    };
    match port.strip_prefix(':') {
        Some(digits) => digits.bytes().all(|b| b.is_ascii_digit()),
        None => port.is_empty(),
    }
}

/// Go `gatewayHostPort`: the `host` or `host:port` of a gateway URL, or ""
/// when it carries no usable authority. Accepts full URLs, scheme-relative
/// authorities (`//example.com`) and bare authorities (`example.com:443`).
pub(super) fn gateway_host_port(raw_url: &str) -> String {
    if raw_url.is_empty() {
        return String::new();
    }
    let candidate = if raw_url.starts_with("//") {
        format!("http:{raw_url}")
    } else if has_url_scheme(raw_url) {
        raw_url.to_string()
    } else if raw_url.contains("://") || looks_opaque(raw_url) {
        return String::new();
    } else {
        // Strip path / query / fragment up front so "example.com:443/proxy"
        // is not mistaken for an opaque scheme.
        let end = raw_url.find(['/', '?', '#']).unwrap_or(raw_url.len());
        format!("http://{}", &raw_url[..end])
    };
    parse_authority_url(&candidate)
        .map(|u| u.host.to_string())
        .unwrap_or_default()
}

/// Go `hasURLScheme`: "scheme://..." with a non-empty valid scheme.
fn has_url_scheme(s: &str) -> bool {
    match s.find("://") {
        Some(i) if i > 0 => is_scheme_chars(&s[..i]),
        _ => false,
    }
}

/// Go `looksOpaque`: "scheme:rest" without `//` (mailto:, data:), but not
/// "host:port".
fn looks_opaque(s: &str) -> bool {
    let Some(i) = s.find(':').filter(|&i| i > 0) else {
        return false;
    };
    if s.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit) {
        return false;
    }
    is_scheme_chars(&s[..i])
}

/// Go `isSchemeChars` (RFC 3986 scheme).
fn is_scheme_chars(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Go `displayGatewayURL`: masks any userinfo as `***` so credentials never
/// reach the terminal or logs. Other inputs are returned unchanged.
pub(super) fn display_gateway_url(raw_url: &str) -> String {
    // Scheme-relative "//user@host" parses with an empty scheme in Go.
    let (relative, candidate) = match raw_url.strip_prefix("//") {
        Some(_) => (true, format!("x:{raw_url}")),
        None => (false, raw_url.to_string()),
    };
    let Some(u) = parse_authority_url(&candidate).filter(|u| u.user.is_some()) else {
        return raw_url.to_string();
    };
    let mut b = String::new();
    if !relative && !u.scheme.is_empty() {
        b.push_str(u.scheme);
        b.push_str("://");
    }
    b.push_str("***@");
    b.push_str(u.host);
    // Go `RequestURI`: the path ("/" when empty) plus the query.
    b.push_str(if u.path.is_empty() { "/" } else { u.path });
    if let Some(q) = u.query {
        b.push('?');
        b.push_str(q);
    }
    if let Some(f) = u.fragment.filter(|f| !f.is_empty()) {
        b.push('#');
        b.push_str(f);
    }
    b
}

/// Go `printModelsGateway`: which AI gateway the inner agent routes model
/// requests through, so a later 403 can be traced to the proxy policy or
/// the gateway itself.
pub(super) fn print_models_gateway(w: &mut dyn Write, gateway: &str) {
    if gateway.is_empty() {
        let _ = writeln!(w, "Models gateway: none configured");
        return;
    }
    let display = display_gateway_url(gateway);
    let host = gateway_host_port(gateway);
    if host.is_empty() || host == gateway {
        let _ = writeln!(w, "Models gateway: {display}");
        return;
    }
    let _ = writeln!(
        w,
        "Models gateway: {display} (allowlisting {host} in the sandbox proxy)"
    );
}

/// Go `printGatewayLoginInjection`: silent without a login kit.
pub(super) fn print_gateway_login_injection(w: &mut dyn Write, login_kit: &str) {
    if login_kit.is_empty() {
        return;
    }
    let _ = writeln!(
        w,
        "Gateway auth: the sandbox proxy injects your Docker login token into gateway requests"
    );
}

/// Go `printModelsDevAllowance`.
pub(super) fn print_models_dev_allowance(w: &mut dyn Write) {
    let _ = writeln!(
        w,
        "Models catalog: allowlisting {MODELS_DEV_API_HOST} in the sandbox proxy"
    );
}

/// Go `printToolInstallAllowance`: the package hosts opened for the
/// auto-installer, one per line, then any per-toolset resolution failures.
pub(super) fn print_tool_install_allowance(
    w: &mut dyn Write,
    kit_result: Option<&kit::BuildResult>,
) {
    let Some(k) = kit_result.filter(|k| k.needs_tool_install) else {
        return;
    };
    let _ = writeln!(
        w,
        "Tool install: agent has at least one MCP/LSP toolset, allowlisting {} package host(s) in the sandbox proxy:",
        k.tool_install_hosts.len()
    );
    for h in &k.tool_install_hosts {
        let _ = writeln!(w, "  - {h}");
    }
    for e in &k.tool_install_hosts_resolution_err {
        let _ = writeln!(w, "  ! {e} (using fallback host set)");
    }
    if !k.tool_install_hosts_resolution_err.is_empty() {
        let _ = writeln!(
            w,
            "  hint: persist a missing host with `docker agent sandbox allow <host>`"
        );
    }
}

/// Go `printAgentNetworkAllowlist`.
pub(super) fn print_agent_network_allowlist(w: &mut dyn Write, hosts: &[String]) {
    if hosts.is_empty() {
        return;
    }
    let _ = writeln!(
        w,
        "Agent network allowlist: allowlisting {} host(s) declared in runtime.network_allowlist:",
        hosts.len()
    );
    for h in hosts {
        let _ = writeln!(w, "  - {h}");
    }
}

/// Go `printUserSandboxAllowlist`.
pub(super) fn print_user_sandbox_allowlist(w: &mut dyn Write, hosts: &[String]) {
    if hosts.is_empty() {
        return;
    }
    let _ = writeln!(
        w,
        "User sandbox allowlist: allowlisting {} host(s) from `docker agent sandbox allow`:",
        hosts.len()
    );
    for h in hosts {
        let _ = writeln!(w, "  - {h}");
    }
}

/// Go `sandboxTTY`.
pub(super) fn sandbox_tty(flags: &RunFlagSet<'_>) -> bool {
    !flags.get_bool("exec")
        && !flags.get_bool("json")
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

/// Go `sandboxStateDirs`: state outside the writable workspace must not
/// silently select a different DB, so `--data-dir` (flag or env) and an
/// explicit `--cache-dir` are forwarded only when inside `wd`.
pub(super) fn sandbox_state_dirs(flags: &RunFlagSet<'_>, wd: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for name in ["data-dir", "cache-dir"] {
        let changed = flags.changed(name);
        if flags.arg(name).is_none() || (!changed && name != "data-dir") {
            continue;
        }
        let mut value = flags.value(name);
        let empty = || CliError::Runtime(format!("--{name} must not be empty in sandbox mode"));
        if changed && value.trim().is_empty() {
            return Err(empty());
        }
        if name == "data-dir" {
            value = resolve_data_dir(&value)
                .map_err(|e| CliError::Runtime(format!("resolving --{name}: {e}")))?;
        }
        if value.is_empty() {
            continue;
        }
        if value.trim().is_empty() {
            return Err(empty());
        }
        let dir = canonical(Path::new(&value))
            .map_err(|e| CliError::Runtime(format!("resolving --{name}: {e}")))?;
        if !ruagent_sandbox::paths::is_within(Path::new(&dir), Path::new(wd)) {
            return Err(CliError::Runtime(format!(
                "--{name} must be inside the sandbox's writable workspace {wd}"
            )));
        }
        out.extend([format!("--{name}"), dir]);
    }
    Ok(out)
}

/// How `sbx exec` failed.
pub(super) enum ExecFailure {
    /// The process exited non-zero (`None` when killed by a signal).
    Exit(Option<i32>),
    /// It could not run, or was interrupted.
    Failed(String),
}

/// Go `sandboxCommandError`: cancellation is exit 130 (Ctrl-C); the guest's
/// exit code is propagated verbatim.
pub(super) fn sandbox_command_error(ctx: &Context, err: ExecFailure) -> CliError {
    if ctx.cancel.is_cancelled() {
        let status = match err {
            ExecFailure::Failed(msg) => msg,
            ExecFailure::Exit(code) => exit_text(code),
        };
        return StatusError { code: 130, status }.into();
    }
    match err {
        ExecFailure::Exit(code) => StatusError {
            code: code.filter(|c| *c >= 0).unwrap_or(1),
            status: String::new(),
        }
        .into(),
        ExecFailure::Failed(msg) => CliError::Runtime(format!("sandbox command failed: {msg}")),
    }
}

fn exit_text(code: Option<i32>) -> String {
    match code {
        Some(c) => format!("exit status {c}"),
        None => "signal: killed".to_string(),
    }
}

/// Go `sources.ResolveWithConfig` over the cli's `userconfig` snapshot.
struct UserAliases<'a>(&'a userconfig::Config);

impl AliasStore for UserAliases<'_> {
    fn get_alias(&self, name: &str) -> std::result::Result<Option<Arc<dyn SourceAlias>>, String> {
        Ok(self
            .0
            .get_alias(name)
            .map(|a| Arc::new(UserAlias(a.clone())) as Arc<dyn SourceAlias>))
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

/// `ruagent-sandbox`'s `sources.Resolve` seam over configload's resolver.
struct ConfigSources;

impl SourceResolver for ConfigSources {
    fn resolve(
        &self,
        agent_ref: &str,
        env: Option<DynProvider>,
    ) -> ruagent_sandbox::Result<DynSource> {
        resolve(agent_ref, env, &ResolveOptions::default())
            .map_err(|e| ruagent_sandbox::Error::msg(e.to_string()))
    }

    fn builtin_agent_names(&self) -> Vec<String> {
        builtin_agent_names()
    }
}

/// Go `gatherSourceEnvVars` (pkg/sandbox/sandbox.go): the env vars an agent
/// requires (models, evaluators, tools) after merging the runtime defaults'
/// providers and inherited hooks.
struct RuntimeEnvGatherer<'a> {
    defaults: &'a LoaderRuntimeConfig,
    env: DynProvider,
}

#[async_trait]
impl EnvVarGatherer for RuntimeEnvGatherer<'_> {
    async fn gather(
        &self,
        ctx: &Context,
        source: &dyn Source,
        _env: &dyn Provider,
        flavors: &[String],
    ) -> ruagent_sandbox::Result<Vec<String>> {
        let mut cfg = load(ctx, source, load_options(flavors))
            .await
            .map_err(|e| ruagent_sandbox::Error::msg(format!("loading agent config: {e}")))?;

        let rc = self.defaults;
        let mut evaluator_opts: Vec<Opt> = vec![options::with_gateway(rc.models_gateway.clone())];
        evaluator_opts.extend(rc.evaluator_options.iter().cloned());
        if let Some(providers) = &rc.providers {
            merge_global_providers(&mut cfg, providers);
        }
        let inherited = merge_hooks(rc.global_hooks.as_ref(), rc.cli_hooks().as_ref());
        merge_agent_hooks(&mut cfg, inherited.as_ref());
        cfg.validate_evaluators()
            .map_err(ruagent_sandbox::Error::msg)?;
        for (name, def) in &cfg.evaluators {
            def.resolve(&cfg.providers)
                .map_err(|e| ruagent_sandbox::Error::msg(format!("evaluator {name:?}: {e}")))?;
        }

        let mut names = gather_env_vars_for_models(ctx, &cfg, &self.env).await;
        names.extend(required_evaluator_env_vars(ctx, &cfg, &self.env, &evaluator_opts).await);
        match gather_env_vars_for_tools(ctx, &cfg).await {
            Ok(tool_names) => names.extend(tool_names),
            Err((tool_names, e)) => {
                tracing::debug!(error = %e, "Failed to gather tool env vars");
                names.extend(tool_names);
            }
        }
        Ok(names)
    }
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
pub(super) mod tests;
