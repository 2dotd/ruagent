//! Port of `cmd/root/doctor.go`: the `doctor` diagnosis command.
//!
//! Reports, without ever printing secret values: provider credentials and
//! their sources, Docker Model Runner state, the `auto` model selection and
//! (with an agent file) the environment variables it requires plus the
//! Claude Code harness state.
//!
//! Deviations from Go (documented in docs/port/cli.md):
//! - `telemetry.TrackCommand` is a no-op in this port (later wave).
//! - cobra `ValidArgsFunction`/`completeAlias` shell completion is dropped.
//! - `codingharness.ClaudeCLIStatus`/`ProbeClaudeCLI` (Go pkg/codingharness,
//!   assigned to teamloader in INVENTORY, not ported yet) live here until
//!   that slice lands; the probe seam keeps tests from exec'ing `claude`.
//! - Go's userconfig parses `providers` into typed configs at load time; the
//!   Rust userconfig keeps raw YAML values, so doctor converts them here
//!   (invalid entries are skipped with a warning, mirroring
//!   `MergeGlobalProviders`' own validation skip).
//! - The compat `RuntimeConfig.default_model` is a `(provider, model)` pair;
//!   the auto-model diagnosis therefore sees a bare ModelConfig (run_exec.rs
//!   does the same).
//! - Go matches the DMR error against the `dmr.ErrNotInstalled` sentinel with
//!   `errors.Is`; the Rust error carries no identity, so the port matches the
//!   not-installed message text instead (`is_dmr_not_installed`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ruagent_config::latest::{self, ModelConfig, ProviderConfig};
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::{
    auto_model_config, cloud_provider_env_vars, gather_env_vars_for_tools, load,
    load_hook_drop_ins, merge_agent_hooks, merge_global_providers, model_env_requirements,
    required_evaluator_env_vars, resolve_first_available_models, DmrModelLister, LoadOptions,
};
use ruagent_core::Context;
use ruagent_model::provider::dmr::dmrmodels::{list_models, NOT_INSTALLED_MESSAGE};
use ruagent_model::provider::options::{self, Opt};
use ruagent_platform::chatgpt;
use ruagent_platform::environment::{
    self, default_sources_with, is_docker_domain_url, lookup_names, source_providers,
    without_chatgpt_login, DynProvider, EnvFilesProvider, PrefixedProvider, Source,
    DOCKER_DESKTOP_TOKEN_ENV, SECRETS_DOCS_URL,
};

use super::flags::{gateway_pre_run, RuntimeConfig};
use super::Ctx;
use crate::error::{CliError, Result, StatusError};
use crate::userconfig;

pub const DMR_DOCS_URL: &str = "https://docs.docker.com/ai/model-runner/get-started/";

const DMR_STATUS_REACHABLE: &str = "reachable";
const DMR_STATUS_NOT_INSTALLED: &str = "not-installed";
const DMR_STATUS_UNREACHABLE: &str = "unreachable";

const USER_CONFIG_STATUS_OK: &str = "ok";
const USER_CONFIG_STATUS_INVALID: &str = "invalid";

// Go `pkg/codingharness/claudecli.go` constants (package not ported yet).
pub const CLAUDE_STATE_NOT_INSTALLED: &str = "not-installed";
pub const CLAUDE_STATE_AUTH_CHECK_FAILED: &str = "auth-check-failed";
pub const CLAUDE_STATE_UNAUTHENTICATED: &str = "unauthenticated";
pub const CLAUDE_STATE_AUTHENTICATED: &str = "authenticated";

/// Go `codingharness.ClaudeLoginCommand`.
pub const CLAUDE_LOGIN_COMMAND: &str = "claude auth login --claudeai";

/// Go `codingharness.ClaudeInstallDocsURL`.
pub const CLAUDE_INSTALL_DOCS_URL: &str = "https://docs.anthropic.com/en/docs/claude-code";

const CLAUDE_HARNESS_TYPE: &str = "claude-code";

/// Bounds each CLI invocation of the probe so a hung `claude` process cannot
/// stall doctor or setup (Go `claudeProbeTimeout`).
const CLAUDE_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Go `doctorReport`: the machine-readable form of the diagnosis. Secret
/// values are never included, only where each one was found.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorReport {
    #[serde(default)]
    pub user_config: DoctorUserConfigStatus,
    #[serde(default)]
    pub providers: Vec<DoctorProviderStatus>,
    #[serde(default)]
    pub dmr: DoctorDmrStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub models_gateway: String,
    #[serde(default)]
    pub auto_model: DoctorAutoModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_file: Option<DoctorAgentFileStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

/// Go `doctorUserConfigStatus`: whether the user-level config file can be
/// loaded: an unreadable file is silently ignored at run time (settings and
/// aliases fall back to defaults), which is exactly the kind of surprise the
/// doctor exists to surface.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorUserConfigStatus {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorProviderStatus {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub env_vars: Vec<String>,
    #[serde(default)]
    pub found: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub env_var: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// Set when the value came from DOCKER_AGENT_ENV_<EnvVar>.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub found_as: String,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorDmrStatus {
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorAutoModel {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_default_model: bool,
    #[serde(default)]
    pub usable: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorAgentFileStatus {
    #[serde(default, rename = "ref")]
    pub r#ref: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requirements: Vec<DoctorEnvRequirement>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_check_error: String,
    /// Set only when the agent file uses a claude-code harness. It carries no
    /// identity or credential data (see [`ClaudeCliStatus`]).
    #[serde(
        default,
        rename = "claude_code_harness",
        skip_serializing_if = "Option::is_none"
    )]
    pub claude_code: Option<ClaudeCliStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DoctorEnvRequirement {
    #[serde(default)]
    pub env_var: String,
    #[serde(default)]
    pub required_by: String,
    #[serde(default)]
    pub found: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// Set when the value came from DOCKER_AGENT_ENV_<EnvVar>.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub found_as: String,
}

/// Go `codingharness.ClaudeCLIStatus`: reports the state of the locally
/// installed Claude Code CLI. Only non-identifying fields of
/// `claude auth status` are retained: the email, organization, and token
/// material the command also reports are never parsed, stored, or printed.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClaudeCliStatus {
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_method: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subscription_type: String,
    /// Explains the not-installed and auth-check-failed states. It only ever
    /// carries exec-level error strings (exit status, timeout), never command
    /// output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl ClaudeCliStatus {
    /// Reports whether the `claude` binary was found in PATH.
    pub fn installed(&self) -> bool {
        !self.state.is_empty() && self.state != CLAUDE_STATE_NOT_INSTALLED
    }

    /// Reports whether the CLI is logged in.
    pub fn authenticated(&self) -> bool {
        self.state == CLAUDE_STATE_AUTHENTICATED
    }

    /// Renders the safe auth metadata as a short human-readable fragment,
    /// e.g. "auth: claude.ai, api: firstParty, subscription: pro".
    pub fn auth_summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.auth_method.is_empty() {
            parts.push(format!("auth: {}", self.auth_method));
        }
        if !self.api_provider.is_empty() {
            parts.push(format!("api: {}", self.api_provider));
        }
        if !self.subscription_type.is_empty() {
            parts.push(format!("subscription: {}", self.subscription_type));
        }
        parts.join(", ")
    }
}

/// Mirrors `claude auth status --json`'s non-identifying fields. The document
/// also carries identity fields (email, orgId, orgName) that must never be
/// retained; limiting the struct to safe fields makes that structural.
#[derive(serde::Deserialize)]
struct ClaudeAuthStatus {
    /// A missing `loggedIn` key is distinguishable from `false` and rejected
    /// as unexpected output.
    #[serde(rename = "loggedIn")]
    logged_in: Option<bool>,
    #[serde(default)]
    auth_method: String,
    #[serde(default, rename = "apiProvider")]
    api_provider: String,
    #[serde(default, rename = "subscriptionType")]
    subscription_type: String,
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Test seam for the Claude Code CLI probe (Go `doctorFlags.claudeProbe`).
pub type ClaudeProbe = Arc<dyn Fn(&Context) -> BoxFuture<ClaudeCliStatus> + Send + Sync>;

type UserConfigLoaderFn =
    Arc<dyn Fn() -> std::result::Result<userconfig::Config, String> + Send + Sync>;

type HookDropInsFn = Arc<dyn Fn() -> Option<latest::HooksConfig> + Send + Sync>;

/// Go `doctorFlags`: the command state plus the test seams.
#[derive(Default)]
pub struct DoctorFlags {
    pub json_output: bool,
    pub run_config: RuntimeConfig,

    // Test seams: `sources_for_tests` replaces the env-file + default
    // secret-source chain, `dmr_lister` replaces dmr.ListModels,
    // `load_user_config` replaces userconfig.Load, `load_hook_drop_ins`
    // replaces hook drop-in discovery, and `claude_probe` replaces the Claude
    // Code CLI probe, so tests never exec `docker model`, `claude`, or
    // credential helpers, and never read the developer's real configuration.
    pub sources_for_tests: Option<Vec<Source>>,
    pub dmr_lister: Option<Arc<dyn DmrModelLister>>,
    pub load_user_config: Option<UserConfigLoaderFn>,
    pub load_hook_drop_ins: Option<HookDropInsFn>,
    pub claude_probe: Option<ClaudeProbe>,
}

/// DMR lister stub replaying a canned result (Go's closure seam).
struct FixedDmrLister {
    models: Vec<String>,
    err: Option<String>,
}

#[async_trait::async_trait]
impl DmrModelLister for FixedDmrLister {
    async fn list(&self, _ctx: &Context) -> ruagent_core::Result<Vec<String>> {
        match &self.err {
            None => Ok(self.models.clone()),
            // Transparent wrapper: the report prints the error text verbatim,
            // exactly like Go's `dmrErr.Error()`.
            Some(e) => Err(ruagent_core::Error::Other(anyhow::Error::msg(e.clone()))),
        }
    }
}

impl DoctorFlags {
    /// Go `runDoctorCommand` after the gateway pre-run: build the report,
    /// render it, and fail with a scriptable status error when issues exist.
    pub fn run(&self, ctx: &mut Ctx<'_, '_>, agent_ref: &str) -> Result<()> {
        self.run_report(agent_ref, ctx.out())
    }

    fn run_report(&self, agent_ref: &str, out: &mut dyn Write) -> Result<()> {
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(CliError::Io)?;
        let report = tokio_rt.block_on(async {
            let ctx = Context::background();
            self.build_report(&ctx, agent_ref).await
        })?;

        if self.json_output {
            let s = serde_json::to_string_pretty(&report).map_err(|e| CliError::Other(e.into()))?;
            let _ = writeln!(out, "{s}");
        } else {
            print_doctor_report(out, &report);
        }

        // A non-zero exit code makes the diagnosis scriptable (e.g. in CI).
        if let Some(n) = usize_to_issue_count(report.issues.len()) {
            return Err(CliError::Status(StatusError {
                code: 1,
                status: format!("{n} issue(s) found"),
            }));
        }
        Ok(())
    }

    /// Go `buildReport`.
    pub async fn build_report(
        &self,
        ctx: &Context,
        agent_ref: &str,
    ) -> std::result::Result<DoctorReport, CliError> {
        let sources = self.secret_sources()?;

        // Every lookup in the report goes through the same labeled source chain so
        // the provider table, the auto-selection result, and the agent-file checks
        // can never disagree with each other. No 1Password wrapper: doctor reports
        // presence and must not trigger `op` prompts.
        let env: DynProvider = Arc::new(PrefixedProvider::new(source_providers(sources.clone())));

        let mut report = DoctorReport {
            models_gateway: self.run_config.models_gateway.clone(),
            ..Default::default()
        };

        report.user_config = DoctorUserConfigStatus {
            path: userconfig::path().display().to_string(),
            status: USER_CONFIG_STATUS_OK.to_string(),
            ..Default::default()
        };
        let (user_cfg, user_err) = self.load_user_config_result();
        if let Some(e) = &user_err {
            report.user_config.status = USER_CONFIG_STATUS_INVALID.to_string();
            report.user_config.error = e.clone();
            report.issues.push(format!(
                "the user config file {} cannot be parsed and is ignored (settings and aliases are unavailable): {e}",
                report.user_config.path
            ));
        }

        let mut cred_found: BTreeMap<String, bool> = BTreeMap::new();
        let mut primary_env_var: BTreeMap<String, String> = BTreeMap::new();
        for p in cloud_provider_env_vars() {
            let mut status = DoctorProviderStatus {
                provider: p.provider.clone(),
                env_vars: p.env_vars.clone(),
                ..Default::default()
            };
            for name in &p.env_vars {
                if let Some((source, found_as)) = find_source(ctx, &sources, name).await {
                    status.found = true;
                    status.env_var = name.clone();
                    status.source = source;
                    if found_as != *name {
                        status.found_as = found_as;
                    }
                    break;
                }
            }
            cred_found.insert(p.provider.clone(), status.found);
            if let Some(first) = p.env_vars.first() {
                primary_env_var.insert(p.provider.clone(), first.clone());
            }
            report.providers.push(status);
        }

        let (dmr_models, dmr_err) = self.list_dmr_models(ctx).await;
        report.dmr = match &dmr_err {
            None => DoctorDmrStatus {
                status: DMR_STATUS_REACHABLE.to_string(),
                models: dmr_models.clone(),
                ..Default::default()
            },
            Some(e) if is_dmr_not_installed(e) => DoctorDmrStatus {
                status: DMR_STATUS_NOT_INSTALLED.to_string(),
                ..Default::default()
            },
            Some(e) => DoctorDmrStatus {
                status: DMR_STATUS_UNREACHABLE.to_string(),
                error: e.clone(),
                ..Default::default()
            },
        };

        // Load the supplied agent file before the model diagnosis: when every
        // agent in it delegates to a coding harness, the file never uses
        // Docker Agent's auto model, so global model issues must not block it.
        let mut agent_cfg: Option<latest::Config> = None;
        if !agent_ref.is_empty() {
            let agent_source = resolve(agent_ref, Some(env.clone()), &ResolveOptions::default())
                .map_err(|e| CliError::Runtime(e.to_string()))?;
            let opts = LoadOptions::new().with_versions(Some(ruagent_config::legacy::register));
            agent_cfg = Some(
                load(ctx, &*agent_source, opts)
                    .await
                    .map_err(|e| CliError::Runtime(e.to_string()))?,
            );
        }
        if let Some(cfg) = agent_cfg.as_mut() {
            if user_err.is_none() {
                if let Some(uc) = &user_cfg {
                    merge_global_providers(cfg, &typed_providers(uc.get_providers().as_ref()));
                    if let Some(hooks) = global_hooks(uc) {
                        merge_agent_hooks(cfg, Some(&hooks));
                    }
                }
            }
            merge_global_providers(cfg, &typed_providers(self.run_config.providers.as_ref()));
            let drop_ins = match &self.load_hook_drop_ins {
                Some(f) => f(),
                None => load_hook_drop_ins(),
            };
            merge_agent_hooks(cfg, drop_ins.as_ref());
            cfg.validate_evaluators().map_err(CliError::Runtime)?;
            for (name, def) in &cfg.evaluators {
                if let Err(e) = def.resolve(&cfg.providers) {
                    report.issues.push(format!("evaluators.{name}: {e}"));
                }
            }
        }
        let harness_only = agent_cfg.as_ref().is_some_and(all_agents_harness_backed);

        // Reuse the discovery results above instead of querying DMR a second time.
        let lister = FixedDmrLister {
            models: dmr_models.clone(),
            err: dmr_err.clone(),
        };
        let default_model = self
            .run_config
            .default_model
            .as_ref()
            .map(|(provider, model)| ModelConfig {
                provider: provider.clone(),
                model: model.clone(),
                ..Default::default()
            });
        let auto = auto_model_config(
            ctx,
            &self.run_config.models_gateway,
            &env,
            default_model.as_ref(),
            Some(&lister),
        )
        .await;

        // Mirrors the condition under which AutoModelConfig short-circuits to the
        // configured default model.
        let from_default = matches!(
            &self.run_config.default_model,
            Some((provider, model)) if !provider.is_empty() && !model.is_empty()
        );

        let mut auto_status = DoctorAutoModel {
            provider: auto.provider.clone(),
            model: auto.model.clone(),
            from_default_model: from_default,
            usable: true,
            ..Default::default()
        };

        let mut auto_issues: Vec<String> = Vec::new();
        if !self.run_config.models_gateway.is_empty() {
            auto_status.note = "credentials are supplied by the models gateway".to_string();
            // Mirrors the run-time preflight: the Docker AI Gateway authenticates
            // with the Docker Desktop JWT, not per-provider API keys.
            if is_docker_domain_url(&self.run_config.models_gateway)
                && find_source(ctx, &sources, DOCKER_DESKTOP_TOKEN_ENV)
                    .await
                    .is_none()
            {
                auto_status.usable = false;
                auto_issues.push(
                    "the models gateway requires a Docker sign-in and no DOCKER_TOKEN was found; sign in to Docker Desktop or run `docker login` (check with `docker agent debug auth`)"
                        .to_string(),
                );
            }
        } else if auto.provider == "dmr" {
            let dmr_down = report.dmr.status != DMR_STATUS_REACHABLE;
            if dmr_down && from_default {
                auto_status.usable = false;
                auto_issues.push(format!(
                    "the configured default model {provider}/{model} needs Docker Model Runner, which is {state}; install or start it ({DMR_DOCS_URL})",
                    provider = auto.provider,
                    model = auto.model,
                    state = describe_dmr_status(&report.dmr.status),
                ));
            } else if dmr_down {
                auto_status.usable = false;
                auto_issues.push(format!(
                    "no usable model: no provider credential was found and Docker Model Runner is {}; run `docker agent setup`, or set an API key for one of the providers above ({SECRETS_DOCS_URL}) or install Docker Model Runner ({DMR_DOCS_URL})",
                    describe_dmr_status(&report.dmr.status),
                ));
            } else if !dmr_models.contains(&auto.model) {
                auto_status.note = format!(
                    "not pulled yet; run `docker model pull {}` or let the first run pull it",
                    auto.model
                );
            }
        } else if let Some(found) = cred_found.get(&auto.provider) {
            // Only reachable through a configured default model: bare auto
            // selection never picks a cloud provider without credentials.
            if !found {
                auto_status.usable = false;
                let hint = provider_credential_hint(
                    &auto.provider,
                    primary_env_var
                        .get(&auto.provider)
                        .map(String::as_str)
                        .unwrap_or(""),
                );
                auto_issues.push(format!(
                    "the configured default model {provider}/{model} has no credential for provider {provider}; {hint} ({SECRETS_DOCS_URL})",
                    provider = auto.provider,
                    model = auto.model,
                    hint = hint,
                ));
            }
        }

        // Auto-model problems only block runs that need a model from Docker
        // Agent. A harness-only file never does, so demote them to a note while
        // keeping Usable truthful in the report.
        if harness_only && !auto_issues.is_empty() {
            auto_status.note =
                format!("not required: every agent in {agent_ref} runs through a coding harness");
        } else {
            report.issues.append(&mut auto_issues);
        }
        report.auto_model = auto_status;

        if let Some(cfg) = agent_cfg.as_mut() {
            self.check_agent_file(ctx, agent_ref, cfg, &env, &sources, &mut report)
                .await;
        }

        Ok(report)
    }

    /// Go `checkAgentFile`: reports the environment variables the agent
    /// configuration requires (models, evaluators and tools), whether each one
    /// is set, and from which source. The configuration was already loaded by
    /// [`build_report`], so the file is never loaded twice.
    async fn check_agent_file(
        &self,
        ctx: &Context,
        agent_ref: &str,
        cfg: &mut latest::Config,
        env: &DynProvider,
        sources: &[Source],
        report: &mut DoctorReport,
    ) {
        let mut status = DoctorAgentFileStatus {
            r#ref: agent_ref.to_string(),
            ..Default::default()
        };

        // first_available selectors resolve to the first candidate with
        // credentials; when none has any, surface it as an issue and keep
        // reporting the rest of the file's requirements. Only the error's first
        // line is kept: the full message repeats the secret-sources guidance.
        if let Err(e) =
            resolve_first_available_models(ctx, cfg, &self.run_config.models_gateway, env, &[])
                .await
        {
            let msg = e.to_string();
            let first = msg.split('\n').next().unwrap_or(msg.as_str());
            report.issues.push(format!("{agent_ref}: {first}"));
        }

        let mut required_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let push = |map: &mut BTreeMap<String, Vec<String>>, name: String, by: &str| {
            map.entry(name).or_default().push(by.to_string());
        };
        let (model_vars, explicit) =
            model_env_requirements(ctx, cfg, &self.run_config.models_gateway, env).await;
        for name in model_vars {
            push(&mut required_by, name, "models");
        }
        let evaluator_opts: Vec<Opt> = vec![options::with_gateway(
            self.run_config.models_gateway.clone(),
        )];
        for name in required_evaluator_env_vars(ctx, cfg, env, &evaluator_opts).await {
            push(&mut required_by, name, "evaluators");
        }
        let tool_result = gather_env_vars_for_tools(ctx, cfg).await;
        let tool_vars: Vec<String> = match &tool_result {
            Ok(names) => names.clone(),
            Err((names, _)) => names.clone(),
        };
        if let Err((_, msg)) = tool_result {
            status.tool_check_error = msg;
        }
        for name in tool_vars {
            push(&mut required_by, name, "tools");
        }

        let mut missing: Vec<String> = Vec::new();
        for (name, by) in &required_by {
            let mut requirement = DoctorEnvRequirement {
                env_var: name.clone(),
                required_by: by.join(", "),
                ..Default::default()
            };
            let is_explicit = explicit.contains(name);
            // Explicit credentials never come from the ChatGPT login.
            let skipped = without_chatgpt_login(ctx);
            let lookup_ctx = if is_explicit { &skipped } else { ctx };
            let require_usable = is_explicit || by.iter().any(|b| b == "evaluators");
            match find_source_value(lookup_ctx, sources, name, require_usable).await {
                Some((source, found_as, true)) => {
                    requirement.found = true;
                    requirement.source = source;
                    if found_as != *name {
                        requirement.found_as = found_as;
                    }
                }
                _ => missing.push(name.clone()),
            }
            status.requirements.push(requirement);
        }
        if !missing.is_empty() {
            report.issues.push(format!(
                "{agent_ref} requires environment variables that are not set: {} (see {SECRETS_DOCS_URL})",
                missing.join(", ")
            ));
        }

        // The Claude Code harness runs the local `claude` CLI with its own
        // login, so its health is only relevant (and only probed) when the file
        // actually declares a claude-code harness agent.
        if agents_use_claude_code_harness(cfg) {
            let claude_status = self.probe_claude_code(ctx).await;
            if let Some(issue) = claude_harness_issue(agent_ref, &claude_status) {
                report.issues.push(issue);
            }
            status.claude_code = Some(claude_status);
        }

        report.agent_file = Some(status);
    }

    async fn probe_claude_code(&self, ctx: &Context) -> ClaudeCliStatus {
        match &self.claude_probe {
            Some(probe) => probe(ctx).await,
            None => probe_claude_cli(ctx).await,
        }
    }

    fn load_user_config_result(&self) -> (Option<userconfig::Config>, Option<String>) {
        let loaded = match &self.load_user_config {
            Some(loader) => loader(),
            None => userconfig::load(),
        };
        match loaded {
            Ok(cfg) => (Some(cfg), None),
            Err(e) => (None, Some(e)),
        }
    }

    /// Go `secretSources`: the labeled secret sources in the same precedence
    /// order as the run-time env provider chain: --env-from-file first, then
    /// the default chain. Env files were already made absolute and validated
    /// by the gateway-flags pre-run.
    fn secret_sources(&self) -> std::result::Result<Vec<Source>, CliError> {
        if let Some(sources) = &self.sources_for_tests {
            return Ok(sources.clone());
        }

        let mut sources = Vec::new();
        if !self.run_config.env_files.is_empty() {
            let abs = environment::absolute_paths(
                Path::new(&self.run_config.working_dir),
                &self.run_config.env_files,
            )
            .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
            let provider = EnvFilesProvider::new(&abs)
                .map_err(|e| CliError::usage(format!("--env-from-file: {e}")))?;
            sources.push(Source {
                name: "env-file".to_string(),
                provider: Arc::new(provider),
            });
        }

        // Go's DefaultSources reads the credential helper from userconfig
        // itself; the Rust port takes it as an argument.
        let helper = userconfig::load()
            .ok()
            .and_then(|c| c.credential_helper.map(|h| (h.command, h.args)));
        sources.extend(default_sources_with(helper));
        Ok(sources)
    }

    async fn list_dmr_models(&self, ctx: &Context) -> (Vec<String>, Option<String>) {
        let result = if let Some(lister) = &self.dmr_lister {
            lister.list(ctx).await
        } else {
            list_models(ctx).await
        };
        match result {
            Ok(models) => (models, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        }
    }
}

fn usize_to_issue_count(n: usize) -> Option<usize> {
    (n > 0).then_some(n)
}

/// Go `agentSettings.GlobalHooks`: the user-level hooks config, if configured.
/// Invalid hooks are skipped with a warning, mirroring hook drop-ins: a bad
/// entry must never reach the runtime.
pub(super) fn global_hooks(cfg: &userconfig::Config) -> Option<latest::HooksConfig> {
    let value = cfg.settings.as_ref()?.hooks.as_ref()?;
    match serde_yaml::from_value::<latest::HooksConfig>(value.clone()) {
        Ok(hooks) => match hooks.validate() {
            Ok(()) => Some(hooks),
            Err(e) => {
                tracing::warn!(
                    path = %userconfig::path().display(),
                    error = %e,
                    "Ignoring invalid global hooks from user config"
                );
                None
            }
        },
        Err(e) => {
            tracing::warn!(
                path = %userconfig::path().display(),
                error = %e,
                "Ignoring invalid global hooks from user config"
            );
            None
        }
    }
}

/// Converts userconfig's raw YAML provider values into typed configs. Go
/// parses them during `userconfig.Load`; invalid entries are skipped here with
/// a warning, mirroring `MergeGlobalProviders`' own validation skip.
/// Shared with models.rs (sibling command), hence pub(super).
pub(super) fn typed_providers(
    providers: Option<&BTreeMap<String, serde_yaml::Value>>,
) -> BTreeMap<String, ProviderConfig> {
    let mut out = BTreeMap::new();
    for (name, value) in providers.into_iter().flatten() {
        match serde_yaml::from_value::<ProviderConfig>(value.clone()) {
            Ok(p) => {
                out.insert(name.clone(), p);
            }
            Err(e) => tracing::warn!(
                provider = %name,
                error = %e,
                "Ignoring invalid provider from user config"
            ),
        }
    }
    out
}

/// Go `agentsUseClaudeCodeHarness`: reports whether at least one agent in the
/// configuration delegates its work to a claude-code harness.
fn agents_use_claude_code_harness(cfg: &latest::Config) -> bool {
    cfg.agents.iter().any(|a| {
        a.harness
            .as_ref()
            .is_some_and(|h| h.r#type == CLAUDE_HARNESS_TYPE)
    })
}

/// Go `allAgentsHarnessBacked`: reports whether every agent in the
/// configuration delegates its work to a coding harness. Such a file never
/// uses a Docker Agent model provider, so the auto model selection is
/// irrelevant to it.
fn all_agents_harness_backed(cfg: &latest::Config) -> bool {
    !cfg.agents.0.is_empty() && cfg.agents.0.iter().all(|a| a.harness.is_some())
}

/// Go `claudeHarnessIssue`: phrases the report issue for a Claude Code harness
/// that is not ready to run, including how to fix it. The login always has to
/// happen as the OS user and environment that run the agent, because the
/// harness inherits the CLI's per-user credentials.
fn claude_harness_issue(agent_ref: &str, status: &ClaudeCliStatus) -> Option<String> {
    match status.state.as_str() {
        CLAUDE_STATE_NOT_INSTALLED => Some(format!(
            "{agent_ref} uses a claude-code harness but the `claude` CLI was not found in PATH; install Claude Code ({CLAUDE_INSTALL_DOCS_URL}) and log in with `{CLAUDE_LOGIN_COMMAND}`"
        )),
        CLAUDE_STATE_AUTH_CHECK_FAILED => Some(format!(
            "{agent_ref} uses a claude-code harness but the Claude Code login could not be verified ({}); run `claude auth status` as the same OS user and environment that run docker-agent",
            status.detail
        )),
        CLAUDE_STATE_UNAUTHENTICATED => Some(format!(
            "{agent_ref} uses a claude-code harness but the `claude` CLI is not logged in; run `{CLAUDE_LOGIN_COMMAND}` as the same OS user and environment that run docker-agent"
        )),
        _ => None,
    }
}

/// Go `providerCredentialHint`: phrases the remediation for a missing provider
/// credential: account-based providers point at the setup wizard's sign-in,
/// the rest at their API-key env var.
fn provider_credential_hint(provider: &str, env_var: &str) -> String {
    if provider == chatgpt::PROVIDER_NAME {
        format!("sign in with `docker agent setup` (pick chatgpt) or set {env_var}")
    } else {
        format!("set {env_var}")
    }
}

/// Go `findSource`: returns the first secret source that supplies a non-empty
/// value for the variable, and the name it was found under
/// (DOCKER_AGENT_ENV_<NAME> shadows <NAME> across all sources, as in the
/// run-time chain). Empty values are skipped so a source that merely defines
/// the variable (e.g. an env file with `KEY=`) is not reported as supplying a
/// credential.
async fn find_source(ctx: &Context, sources: &[Source], name: &str) -> Option<(String, String)> {
    let (source, found_as, found) = find_source_value(ctx, sources, name, false).await?;
    found.then_some((source, found_as))
}

/// With `require_usable`, blank values in higher-priority sources shadow valid
/// ones (Go mirrors `environment.PrefixedProvider`: non-empty overrides win,
/// then the first source defining the name).
async fn find_source_value(
    ctx: &Context,
    sources: &[Source],
    name: &str,
    require_usable: bool,
) -> Option<(String, String, bool)> {
    for candidate in lookup_names(name) {
        if !require_usable {
            for s in sources {
                if let Some(value) = s.provider.get(ctx, &candidate).await {
                    if !value.is_empty() {
                        return Some((s.name.clone(), candidate, true));
                    }
                }
            }
        } else {
            for s in sources {
                match s.provider.get(ctx, &candidate).await {
                    None => continue,
                    Some(value) => {
                        if value.is_empty() && candidate != name {
                            continue;
                        }
                        return Some((s.name.clone(), candidate, !value.trim().is_empty()));
                    }
                }
            }
        }
    }
    None
}

fn source_label(source: &str, found_as: &str) -> String {
    if found_as.is_empty() {
        source.to_string()
    } else {
        format!("{source} ({found_as})")
    }
}

fn describe_dmr_status(status: &str) -> &'static str {
    if status == DMR_STATUS_UNREACHABLE {
        "unreachable"
    } else {
        "not installed"
    }
}

/// Go `errors.Is(dmrErr, dmr.ErrNotInstalled)`: the Rust error carries no
/// sentinel identity, so match the not-installed message text that
/// `dmrmodels::err_not_installed` builds (Go's `dmr.IsNotInstalledError`
/// checks a different signal — the docker CLI's usage error — and is applied
/// inside `list_models` itself).
fn is_dmr_not_installed(err: &str) -> bool {
    err.contains(NOT_INSTALLED_MESSAGE)
}

/// Go `credentialCandidates`: renders the env vars that could supply a missing
/// credential: the primary variable plus a count of the alternatives, keeping
/// the table narrow for providers with several detection variables.
fn credential_candidates(env_vars: &[String]) -> String {
    match env_vars.len() {
        0 => "-".to_string(),
        1 => env_vars[0].clone(),
        n => format!("{} (+{} more)", env_vars[0], n - 1),
    }
}

fn print_doctor_report(out: &mut dyn Write, report: &DoctorReport) {
    let mut s = String::new();
    render_doctor_report(&mut s, report);
    let _ = out.write_all(s.as_bytes());
}

fn render_doctor_report(s: &mut String, report: &DoctorReport) {
    let _ = writeln!(s, "User configuration");
    if report.user_config.status == USER_CONFIG_STATUS_OK {
        let _ = writeln!(s, "  {}: ok", report.user_config.path);
    } else {
        let _ = writeln!(
            s,
            "  {}: {}",
            report.user_config.path, report.user_config.error
        );
    }

    let _ = writeln!(s, "\nModel provider credentials");
    let mut rows = vec![vec![
        "  PROVIDER".to_string(),
        "STATUS".to_string(),
        "CREDENTIAL".to_string(),
        "SOURCE".to_string(),
    ]];
    for p in &report.providers {
        rows.push(if p.found {
            vec![
                format!("  {}", p.provider),
                "found".to_string(),
                p.env_var.clone(),
                source_label(&p.source, &p.found_as),
            ]
        } else {
            vec![
                format!("  {}", p.provider),
                "not set".to_string(),
                credential_candidates(&p.env_vars),
                "-".to_string(),
            ]
        });
    }
    tab_write(s, &rows);

    let _ = writeln!(s, "\nDocker Model Runner");
    match report.dmr.status.as_str() {
        DMR_STATUS_REACHABLE => {
            if report.dmr.models.is_empty() {
                let _ = writeln!(
                    s,
                    "  Status: reachable, no models pulled (run `docker model pull ai/qwen3` to get one)"
                );
            } else {
                let _ = writeln!(
                    s,
                    "  Status: reachable, {} model(s) pulled:",
                    report.dmr.models.len()
                );
                for m in &report.dmr.models {
                    let _ = writeln!(s, "    - {m}");
                }
            }
        }
        DMR_STATUS_NOT_INSTALLED => {
            let _ = writeln!(s, "  Status: not installed ({DMR_DOCS_URL})");
        }
        _ => {
            let _ = writeln!(s, "  Status: unreachable: {}", report.dmr.error);
            let _ = writeln!(s, "  Install or start Docker Model Runner: {DMR_DOCS_URL}");
        }
    }

    if !report.models_gateway.is_empty() {
        let _ = writeln!(s, "\nModels gateway\n  {}", report.models_gateway);
    }

    let _ = writeln!(s, "\nModel auto-selection");
    let mut line = format!(
        "  auto -> {}/{}",
        report.auto_model.provider, report.auto_model.model
    );
    if report.auto_model.from_default_model {
        line.push_str(" (configured default model)");
    }
    let _ = writeln!(s, "{line}");
    if !report.auto_model.note.is_empty() {
        let _ = writeln!(s, "  Note: {}", report.auto_model.note);
    }

    if let Some(af) = &report.agent_file {
        let _ = writeln!(s, "\nAgent requirements: {}", af.r#ref);
        if af.requirements.is_empty() {
            let _ = writeln!(s, "  No environment variables required.");
        } else {
            let mut rows = vec![vec![
                "  ENV VAR".to_string(),
                "REQUIRED BY".to_string(),
                "STATUS".to_string(),
                "SOURCE".to_string(),
            ]];
            for r in &af.requirements {
                rows.push(if r.found {
                    vec![
                        format!("  {}", r.env_var),
                        r.required_by.clone(),
                        "found".to_string(),
                        source_label(&r.source, &r.found_as),
                    ]
                } else {
                    vec![
                        format!("  {}", r.env_var),
                        r.required_by.clone(),
                        "not set".to_string(),
                        "-".to_string(),
                    ]
                });
            }
            tab_write(s, &rows);
        }
        if !af.tool_check_error.is_empty() {
            let _ = writeln!(s, "  Warning: {}", af.tool_check_error);
        }
        print_claude_harness_status(s, af.claude_code.as_ref());
    }

    if report.issues.is_empty() {
        let _ = writeln!(s, "\nNo issues found.");
        return;
    }
    let _ = writeln!(s, "\nIssues");
    for issue in &report.issues {
        let _ = writeln!(s, "  - {issue}");
    }
}

/// Go `text/tabwriter.NewWriter(w, 0, 2, 3, ' ', 0)`: every column but the
/// trailing one is padded to the widest cell plus 3 spaces.
fn tab_write(s: &mut String, rows: &[Vec<String>]) {
    let aligned = rows
        .iter()
        .map(|r| r.len())
        .max()
        .unwrap_or(0)
        .saturating_sub(1);
    let mut widths = vec![0usize; aligned];
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(aligned) {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < aligned {
                let _ = write!(s, "{:width$}", cell, width = widths[i] + 3);
            } else {
                let _ = write!(s, "{cell}");
            }
        }
        let _ = writeln!(s);
    }
}

/// Go `printClaudeHarnessStatus`: renders the Claude Code harness section of
/// the report: installation, version, and safe login metadata, with the
/// remediation for each unhealthy state.
fn print_claude_harness_status(s: &mut String, status: Option<&ClaudeCliStatus>) {
    let Some(status) = status else { return };

    let version = if status.version.is_empty() {
        "unknown version"
    } else {
        status.version.as_str()
    };

    let _ = writeln!(s, "\nClaude Code harness");
    match status.state.as_str() {
        CLAUDE_STATE_AUTHENTICATED => {
            let _ = writeln!(s, "  Status: logged in ({})", status.auth_summary());
            let _ = writeln!(s, "  Version: {version}");
        }
        CLAUDE_STATE_UNAUTHENTICATED => {
            let _ = writeln!(s, "  Status: installed ({version}), not logged in");
            let _ = writeln!(
                s,
                "  Log in with `{CLAUDE_LOGIN_COMMAND}` as the same OS user and environment that run docker-agent."
            );
        }
        CLAUDE_STATE_NOT_INSTALLED => {
            let _ = writeln!(s, "  Status: the `claude` CLI was not found in PATH");
            let _ = writeln!(
                s,
                "  Install Claude Code ({CLAUDE_INSTALL_DOCS_URL}) and log in with `{CLAUDE_LOGIN_COMMAND}`."
            );
        }
        _ => {
            // auth-check-failed
            let _ = writeln!(
                s,
                "  Status: installed ({version}), login check failed: {}",
                status.detail
            );
            let _ = writeln!(
                s,
                "  Run `claude auth status` as the same OS user and environment that run docker-agent."
            );
        }
    }
}

/// Go `codingharness.ProbeClaudeCLI` with the default seams. It never starts a
/// login or a browser; it only observes.
pub(crate) async fn probe_claude_cli(_ctx: &Context) -> ClaudeCliStatus {
    if look_path("claude").is_none() {
        return ClaudeCliStatus {
            state: CLAUDE_STATE_NOT_INSTALLED.to_string(),
            detail: "the `claude` CLI was not found in PATH".to_string(),
            ..Default::default()
        };
    }

    let mut status = ClaudeCliStatus::default();
    // A failed --version is not fatal on its own: the auth check below
    // decides the state, and a broken binary fails there too.
    let (version_out, version_err) = run_output("claude", &["--version"]).await;
    if version_err.is_none() {
        status.version = first_line(&version_out);
    }

    let (out, run_err) = run_output("claude", &["auth", "status", "--json"]).await;

    // `claude auth status` may exit non-zero when logged out, so trust the
    // JSON whenever the output parses and report a failed check otherwise.
    match serde_json::from_slice::<ClaudeAuthStatus>(&out) {
        Ok(auth) if auth.logged_in.is_some() => {
            if !auth.logged_in.unwrap_or(false) {
                status.state = CLAUDE_STATE_UNAUTHENTICATED.to_string();
                return status;
            }
            status.state = CLAUDE_STATE_AUTHENTICATED.to_string();
            status.auth_method = auth.auth_method;
            status.api_provider = auth.api_provider;
            status.subscription_type = auth.subscription_type;
            status
        }
        _ => {
            status.state = CLAUDE_STATE_AUTH_CHECK_FAILED.to_string();
            status.detail = match run_err {
                Some(e) => format!("`claude auth status` failed: {e}"),
                None => "`claude auth status --json` returned unexpected output".to_string(),
            };
            status
        }
    }
}

/// Go `ClaudeCLIProbe.runOutput`: direct invocation (never a shell), bounded
/// by the probe timeout; the child is killed when the timeout fires.
async fn run_output(name: &str, args: &[&str]) -> (Vec<u8>, Option<std::io::Error>) {
    let output = tokio::process::Command::new(name)
        .args(args)
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(CLAUDE_PROBE_TIMEOUT, output).await {
        Ok(Ok(out)) if out.status.success() => (out.stdout, None),
        Ok(Ok(out)) => (
            out.stdout,
            Some(std::io::Error::other(format!(
                "exit status {}",
                out.status.code().unwrap_or(-1)
            ))),
        ),
        Ok(Err(e)) => (Vec::new(), Some(e)),
        Err(_) => (
            Vec::new(),
            Some(std::io::Error::other("context deadline exceeded")),
        ),
    }
}

/// Go `exec.LookPath` for a plain binary name.
fn look_path(file: &str) -> Option<PathBuf> {
    if file.contains('/') {
        return is_executable(Path::new(file)).then(|| PathBuf::from(file));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter_map(|dir| {
            let candidate = dir.join(file);
            is_executable(&candidate).then_some(candidate)
        })
        .next()
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn first_line(out: &[u8]) -> String {
    let s = String::from_utf8_lossy(out);
    s.trim().lines().next().unwrap_or("").trim().to_string()
}

use clap::Args;

#[derive(Args, Debug, Clone)]
#[command(
    about = "Diagnose model and credential setup",
    long_about = "Diagnose the model and credential setup.

Reports, without ever printing secret values:
  - which model providers have credentials and where each credential comes from
  - whether Docker Model Runner is reachable and which models are pulled
  - which model the 'auto' selection would pick
  - with an agent file: the environment variables it requires and their status
  - with an agent file that uses a claude-code harness: whether the official
    'claude' CLI is installed and logged in (safe metadata only, no tokens)

Exits with a non-zero status when an issue would prevent an agent from running.",
    after_help = "Examples:\n  ruagent doctor\n  ruagent doctor ./agent.yaml\n  ruagent doctor --json"
)]
pub struct DoctorCmd {
    #[arg(value_name = "agent-file|registry-ref", num_args = 0..=1)]
    pub agent_file: Option<String>,
    /// Output in JSON format
    #[arg(long)]
    pub json: bool,
    /// Set environment variables from file
    #[arg(long = "env-from-file", value_name = "strings", value_delimiter = ',', action = clap::ArgAction::Append)]
    pub env_from_file: Vec<String>,
    #[command(flatten)]
    pub gateway: super::flags::GatewayFlags,
}

impl DoctorCmd {
    pub fn runtime_config(&self) -> RuntimeConfig {
        let mut rc = RuntimeConfig::from(&self.gateway);
        rc.env_files = self.env_from_file.clone();
        rc
    }

    pub fn run(self, ctx: &mut Ctx<'_, '_>) -> Result<()> {
        let mut rc = self.runtime_config();
        // Go telemetry.TrackCommand(ctx, "doctor", args) is a no-op in this
        // port (docs/port/cli.md).
        gateway_pre_run(&mut rc, &userconfig::load)?;
        let flags = DoctorFlags {
            json_output: self.json,
            run_config: rc,
            ..Default::default()
        };
        flags.run(ctx, self.agent_file.as_deref().unwrap_or(""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::root::build_command;
    use crate::cmd::root::flags::canonize;
    use clap::FromArgMatches;
    use ruagent_configload::config::default_models;
    use ruagent_platform::chatgpt::set_credentials_path_for_tests;
    use ruagent_platform::environment::{ChatGPTLoginProvider, MapEnvProvider, Provider};

    /// Go `doctorCmdOption`.
    type DoctorFlagOption = Box<dyn FnOnce(&mut DoctorFlags)>;

    fn doctor(args: &[&str]) -> std::result::Result<DoctorCmd, clap::Error> {
        let m = build_command().try_get_matches_from(["ruagent", "doctor"].iter().chain(args))?;
        DoctorCmd::from_arg_matches(m.subcommand_matches("doctor").unwrap())
    }

    #[test]
    fn args_and_flags() {
        assert!(doctor(&[]).is_ok());
        assert!(doctor(&["a.yaml", "b.yaml"]).is_err(), "MaximumNArgs(1)");
        let c = doctor(&[
            "a.yaml",
            "--json",
            "--env-from-file",
            "a.env,b.env",
            "--models-gateway",
            "http://gw",
        ])
        .unwrap();
        assert!(c.json);
        let rc = c.runtime_config();
        assert_eq!(rc.env_files, vec!["a.env", "b.env"]);
        assert_eq!(rc.models_gateway, "http://gw");
    }

    fn env_map(
        pairs: impl IntoIterator<Item = (&'static str, &'static str)>,
    ) -> BTreeMap<String, String> {
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Go `withDoctorTestEnv`: wires a hermetic doctor command: a map-backed
    /// secret source chain, a stubbed DMR lister, and an empty user config, so
    /// tests never exec `docker model` or credential helpers and never read the
    /// developer's real configuration. The Claude Code probe panics unless a
    /// test overrides it, proving that configs without a claude-code harness
    /// never probe the CLI.
    fn with_doctor_test_env(
        env: BTreeMap<String, String>,
        dmr_models: Vec<String>,
        dmr_err: Option<String>,
    ) -> DoctorFlagOption {
        Box::new(move |f: &mut DoctorFlags| {
            let map_provider: DynProvider = Arc::new(MapEnvProvider::new(env));
            f.sources_for_tests = Some(vec![Source {
                name: "environment".to_string(),
                provider: map_provider,
            }]);
            f.load_hook_drop_ins = Some(Arc::new(|| None));
            let lister: Arc<dyn DmrModelLister> = Arc::new(FixedDmrLister {
                models: dmr_models,
                err: dmr_err,
            });
            f.dmr_lister = Some(lister);
            f.load_user_config = Some(Arc::new(|| Ok(userconfig::Config::default())));
            f.claude_probe = Some(Arc::new(|_ctx: &Context| -> BoxFuture<ClaudeCliStatus> {
                Box::pin(async {
                    panic!(
                        "doctor test: the Claude Code CLI probe must only run for claude-code harness configs"
                    )
                })
            }));
        })
    }

    /// Go `withClaudeProbe`: overrides the Claude Code CLI probe with a canned
    /// status.
    fn with_claude_probe(status: ClaudeCliStatus) -> DoctorFlagOption {
        Box::new(move |f: &mut DoctorFlags| {
            f.claude_probe = Some(Arc::new(
                move |_ctx: &Context| -> BoxFuture<ClaudeCliStatus> {
                    let status = status.clone();
                    Box::pin(async move { status })
                },
            ));
        })
    }

    /// Go `executeDoctor`: parses the args like cobra would, applies the test
    /// options and runs the command against a buffer. DEVIATION: the cobra
    /// gateway pre-run is skipped (it reads the OS env); tests set the
    /// resolved `run_config` fields directly, exactly like the Go options do.
    fn execute_doctor(args: &[&str], opts: Vec<DoctorFlagOption>) -> (String, Result<()>) {
        let m = build_command()
            .try_get_matches_from(["ruagent", "doctor"].iter().chain(args.iter()))
            .unwrap();
        let cmd = DoctorCmd::from_arg_matches(m.subcommand_matches("doctor").unwrap()).unwrap();
        let mut flags = DoctorFlags {
            json_output: cmd.json,
            run_config: cmd.runtime_config(),
            ..Default::default()
        };
        flags.run_config.models_gateway = canonize(&flags.run_config.models_gateway);
        for opt in opts {
            opt(&mut flags);
        }
        let mut buf: Vec<u8> = Vec::new();
        let result = flags.run_report(cmd.agent_file.as_deref().unwrap_or(""), &mut buf);
        (String::from_utf8(buf).unwrap(), result)
    }

    fn assert_contains(output: &str, needle: &str) {
        assert!(
            output.contains(needle),
            "output missing {needle:?}:\n{output}"
        );
    }

    fn assert_not_contains(output: &str, needle: &str) {
        assert!(
            !output.contains(needle),
            "output must not contain {needle:?}:\n{output}"
        );
    }

    fn assert_regex(output: &str, pattern: &str) {
        let re = regex::Regex::new(pattern).unwrap();
        assert!(
            re.is_match(output),
            "output does not match {pattern:?}:\n{output}"
        );
    }

    fn assert_status_code(result: &Result<()>, expected: i32) {
        match result {
            Ok(()) => panic!("expected a StatusError, got Ok"),
            Err(CliError::Status(s)) => assert_eq!(s.code, expected),
            Err(e) => panic!("expected a StatusError, got {e:?}"),
        }
    }

    fn write_temp_file(name: &str, contents: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        (dir, path.to_string_lossy().into_owned())
    }

    fn authenticated_probe() -> ClaudeCliStatus {
        ClaudeCliStatus {
            state: CLAUDE_STATE_AUTHENTICATED.to_string(),
            version: "2.1.210 (Claude Code)".to_string(),
            auth_method: "claude.ai".to_string(),
            api_provider: "firstParty".to_string(),
            subscription_type: "pro".to_string(),
            ..Default::default()
        }
    }

    fn not_installed_probe() -> ClaudeCliStatus {
        ClaudeCliStatus {
            state: CLAUDE_STATE_NOT_INSTALLED.to_string(),
            detail: "the `claude` CLI was not found in PATH".to_string(),
            ..Default::default()
        }
    }

    fn not_installed_dmr_err() -> Option<String> {
        Some(ruagent_model::provider::dmr::dmrmodels::err_not_installed().to_string())
    }

    #[test]
    fn doctor_reports_credential_source() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                env_map([("ANTHROPIC_API_KEY", "sk-secret-value")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(
            &output,
            r"anthropic\s+found\s+ANTHROPIC_API_KEY\s+environment",
        );
        assert_regex(&output, r"openai\s+not set\s+OPENAI_API_KEY\s+-");
        assert_contains(&output, "auto -> anthropic/claude-sonnet-5");
        assert_contains(&output, "No issues found.");
        assert_not_contains(&output, "sk-secret-value"); // secret values must never be printed
    }

    #[test]
    fn doctor_source_precedence_matches_provider_chain() {
        let file_provider: DynProvider = Arc::new(MapEnvProvider::new(env_map([(
            "OPENAI_API_KEY",
            "from-file",
        )])));
        let os_provider: DynProvider = Arc::new(MapEnvProvider::new(env_map([(
            "OPENAI_API_KEY",
            "from-env",
        )])));

        let (output, err) = execute_doctor(
            &[],
            vec![Box::new(move |f: &mut DoctorFlags| {
                f.sources_for_tests = Some(vec![
                    Source {
                        name: "env-file".to_string(),
                        provider: file_provider.clone(),
                    },
                    Source {
                        name: "environment".to_string(),
                        provider: os_provider,
                    },
                ]);
                let lister: Arc<dyn DmrModelLister> = Arc::new(FixedDmrLister {
                    models: vec![],
                    err: None,
                });
                f.dmr_lister = Some(lister);
                f.load_user_config = Some(Arc::new(|| Ok(userconfig::Config::default())));
            })],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(&output, r"openai\s+found\s+OPENAI_API_KEY\s+env-file");
    }

    #[test]
    fn doctor_chatgpt_login_source() {
        // The chatgpt-login source serves the virtual CHATGPT_OAUTH_TOKEN
        // variable from the stored browser sign-in.
        let login: DynProvider = Arc::new(MapEnvProvider::new(env_map([(
            "CHATGPT_OAUTH_TOKEN",
            "chatgpt-access-token",
        )])));

        let (output, err) = execute_doctor(
            &[],
            vec![Box::new(move |f: &mut DoctorFlags| {
                f.sources_for_tests = Some(vec![
                    Source {
                        name: "environment".to_string(),
                        provider: Arc::new(MapEnvProvider::new(BTreeMap::<String, String>::new())),
                    },
                    Source {
                        name: "chatgpt-login".to_string(),
                        provider: login,
                    },
                ]);
                let lister: Arc<dyn DmrModelLister> = Arc::new(FixedDmrLister {
                    models: vec!["ai/qwen3:latest".to_string()],
                    err: None,
                });
                f.dmr_lister = Some(lister);
                f.load_user_config = Some(Arc::new(|| Ok(userconfig::Config::default())));
            })],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(
            &output,
            r"chatgpt\s+found\s+CHATGPT_OAUTH_TOKEN\s+chatgpt-login",
        );
        assert_contains(&output, "auto -> chatgpt/gpt-5.6");
        assert_contains(&output, "No issues found.");
        assert_not_contains(&output, "chatgpt-access-token");
    }

    #[tokio::test]
    async fn doctor_chatgpt_endpoint_credentials() {
        // The credentials-path seam is process-global: serialize like Go's
        // non-parallel test.
        let _guard = crate::test_lock::lock().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chatgpt-auth.json");
        std::fs::write(&path, r#"{"access_token":"stored"}"#).unwrap();
        let _restore = set_credentials_path_for_tests(&path);

        let ctx = Context::background();
        for (name, endpoint, token, want_source) in [
            ("default", "", "", "chatgpt-login"),
            ("custom", "https://custom.invalid", "", ""),
            ("blank", "https://custom.invalid", " ", ""),
            (
                "explicit",
                "https://custom.invalid",
                "explicit",
                "environment",
            ),
        ] {
            let mut cfg = latest::Config::default();
            cfg.models.insert(
                "model".to_string(),
                latest::ModelConfig {
                    provider: "chatgpt".to_string(),
                    model: "gpt-5.2".to_string(),
                    base_url: endpoint.to_string(),
                    ..Default::default()
                },
            );
            cfg.agents.0.push(latest::AgentConfig {
                name: "root".to_string(),
                model: "model".to_string(),
                ..Default::default()
            });
            let mut values = BTreeMap::new();
            if !token.is_empty() {
                values.insert(chatgpt::TOKEN_ENV_VAR.to_string(), token.to_string());
            }
            let sources = vec![
                Source {
                    name: "environment".to_string(),
                    provider: Arc::new(MapEnvProvider::new(values)),
                },
                Source {
                    name: "chatgpt-login".to_string(),
                    provider: Arc::new(ChatGPTLoginProvider::new()),
                },
            ];
            let env: DynProvider =
                Arc::new(PrefixedProvider::new(source_providers(sources.clone())));
            let flags = DoctorFlags::default();
            let mut report = DoctorReport::default();
            flags
                .check_agent_file(&ctx, "agent.yaml", &mut cfg, &env, &sources, &mut report)
                .await;
            let af = report.agent_file.as_ref().expect("agent file status");
            assert_eq!(af.requirements.len(), 1, "{name}");
            let req = &af.requirements[0];
            assert_eq!(req.source, want_source, "{name}");
            assert_eq!(req.found, !want_source.is_empty(), "{name}");
            assert_eq!(!report.issues.is_empty(), want_source.is_empty(), "{name}");
        }
    }

    #[test]
    fn doctor_chatgpt_default_model_without_login_suggests_sign_in() {
        let (output, err) = execute_doctor(
            &[],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                Box::new(|f: &mut DoctorFlags| {
                    f.run_config.default_model =
                        Some(("chatgpt".to_string(), "gpt-5.2".to_string()));
                }),
            ],
        );

        assert!(
            err.is_err(),
            "a default model without credentials is an issue"
        );
        assert_regex(&output, r"chatgpt\s+not set\s+CHATGPT_OAUTH_TOKEN");
        assert_contains(
            &output,
            "sign in with `docker agent setup` (pick chatgpt) or set CHATGPT_OAUTH_TOKEN",
        );
    }

    #[test]
    fn doctor_empty_value_is_not_a_credential() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", ""), ("MISTRAL_API_KEY", "key")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(&output, r"openai\s+not set");
        assert_regex(&output, r"mistral\s+found\s+MISTRAL_API_KEY\s+environment");
    }

    #[test]
    fn doctor_no_usable_model() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec![],
                not_installed_dmr_err(),
            )],
        );

        assert!(err.is_err());
        assert_status_code(&err, 1);

        assert_contains(&output, "Status: not installed");
        assert_contains(&output, "Issues");
        assert_contains(&output, "no usable model");
        assert_contains(&output, SECRETS_DOCS_URL);
        assert_contains(&output, DMR_DOCS_URL);
    }

    #[test]
    fn doctor_dmr_unreachable() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec![],
                Some("connection refused".to_string()),
            )],
        );

        assert!(err.is_err());
        assert_contains(&output, "Status: unreachable: connection refused");
        assert_contains(&output, "no usable model");
    }

    #[test]
    fn doctor_dmr_model_not_pulled() {
        // DMR reachable with no models pulled: the run would offer a pull, so it
        // is a note on the selection, not an issue.
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(BTreeMap::new(), vec![], None)],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "auto -> dmr/ai/qwen3:latest");
        assert_contains(&output, "docker model pull ai/qwen3:latest");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_dmr_prefers_local_model() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec!["ai/smollm2".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "auto -> dmr/ai/smollm2");
        assert_contains(&output, "- ai/smollm2");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_invalid_user_config() {
        let (output, err) = execute_doctor(
            &[],
            vec![
                with_doctor_test_env(
                    env_map([("ANTHROPIC_API_KEY", "sk-secret")]),
                    vec!["ai/qwen3:latest".to_string()],
                    None,
                ),
                Box::new(|f: &mut DoctorFlags| {
                    f.load_user_config =
                        Some(Arc::new(|| Err("failed to parse config file".to_string())));
                }),
            ],
        );

        assert!(err.is_err());
        assert_contains(&output, "User configuration");
        assert_contains(&output, "cannot be parsed");
    }

    #[test]
    fn doctor_default_model_without_credential() {
        let (output, err) = execute_doctor(
            &[],
            vec![Box::new(|f: &mut DoctorFlags| {
                let map_provider: DynProvider =
                    Arc::new(MapEnvProvider::new(BTreeMap::<String, String>::new()));
                f.sources_for_tests = Some(vec![Source {
                    name: "environment".to_string(),
                    provider: map_provider,
                }]);
                let lister: Arc<dyn DmrModelLister> = Arc::new(FixedDmrLister {
                    models: vec!["ai/qwen3:latest".to_string()],
                    err: None,
                });
                f.dmr_lister = Some(lister);
                f.load_user_config = Some(Arc::new(|| {
                    Ok(userconfig::Config {
                        default_model: Some(
                            serde_yaml::from_str("provider: openai\nmodel: gpt-5").unwrap(),
                        ),
                        ..Default::default()
                    })
                }));
                // Go's pre-run copies the userconfig default model into the
                // runtime config; the test seam sets it directly.
                f.run_config.default_model = Some(("openai".to_string(), "gpt-5".to_string()));
            })],
        );

        assert!(err.is_err());
        assert_contains(&output, "auto -> openai/gpt-5 (configured default model)");
        assert_contains(&output, "no credential for provider openai");
        assert_contains(&output, "OPENAI_API_KEY");
    }

    #[test]
    fn doctor_models_gateway() {
        let (output, err) = execute_doctor(
            &["--models-gateway", "https://gateway.example.com"],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec![],
                not_installed_dmr_err(),
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "https://gateway.example.com");
        assert_contains(&output, "credentials are supplied by the models gateway");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_docker_gateway_needs_sign_in() {
        let (output, err) = execute_doctor(
            &["--models-gateway", "https://api.docker.com/gateway"],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec![],
                not_installed_dmr_err(),
            )],
        );

        assert!(err.is_err());
        assert_contains(&output, "requires a Docker sign-in");
        assert_contains(&output, "docker login");

        let (output, err) = execute_doctor(
            &["--models-gateway", "https://api.docker.com/gateway"],
            vec![with_doctor_test_env(
                env_map([("DOCKER_TOKEN", "jwt")]),
                vec![],
                not_installed_dmr_err(),
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_json() {
        let (output, err) = execute_doctor(
            &["--json"],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "sk-json-secret")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_not_contains(&output, "sk-json-secret"); // secret values must never be printed

        let report: DoctorReport = serde_json::from_str(&output).unwrap();

        assert_eq!(report.dmr.status, DMR_STATUS_REACHABLE);
        assert_eq!(report.dmr.models, vec!["ai/qwen3:latest".to_string()]);
        assert_eq!(report.auto_model.provider, "openai");
        assert_eq!(report.auto_model.model, "gpt-5.6");
        assert!(report.auto_model.usable);
        assert!(report.issues.is_empty());

        let by_provider: BTreeMap<String, DoctorProviderStatus> = report
            .providers
            .into_iter()
            .map(|p| (p.provider.clone(), p))
            .collect();
        assert!(by_provider["openai"].found);
        assert_eq!(by_provider["openai"].env_var, "OPENAI_API_KEY");
        assert_eq!(by_provider["openai"].source, "environment");
        assert!(!by_provider["anthropic"].found);
    }

    #[test]
    fn doctor_json_reports_github_copilot() {
        let (output, err) = execute_doctor(
            &["--json"],
            vec![with_doctor_test_env(
                env_map([("GH_TOKEN", "gh-token")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_not_contains(&output, "gh-token"); // secret values must never be printed

        let report: DoctorReport = serde_json::from_str(&output).unwrap();

        let by_provider: BTreeMap<String, DoctorProviderStatus> = report
            .providers
            .into_iter()
            .map(|p| (p.provider.clone(), p))
            .collect();

        let copilot = &by_provider["github-copilot"];
        assert!(copilot.found);
        assert_eq!(
            copilot.env_vars,
            vec!["GITHUB_TOKEN".to_string(), "GH_TOKEN".to_string()]
        );
        assert_eq!(copilot.env_var, "GH_TOKEN");
        assert_eq!(copilot.source, "environment");
        assert_eq!(report.auto_model.provider, "github-copilot");
        assert_eq!(
            report.auto_model.model,
            default_models()["github-copilot"].clone()
        );
    }

    fn write_doctor_agent_file() -> (tempfile::TempDir, String) {
        write_temp_file(
            "agent.yaml",
            r"
agents:
  root:
    model: openai/gpt-5
    instruction: test agent
",
        )
    }

    #[test]
    fn doctor_agent_file_missing_vars() {
        let (_dir, path) = write_doctor_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("ANTHROPIC_API_KEY", "key")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_err());
        assert_status_code(&err, 1);

        assert_contains(&output, &format!("Agent requirements: {path}"));
        assert_regex(&output, r"OPENAI_API_KEY\s+models\s+not set\s+-");
        assert_contains(
            &output,
            "requires environment variables that are not set: OPENAI_API_KEY",
        );
    }

    #[test]
    fn doctor_agent_file_vars_satisfied() {
        let (_dir, path) = write_doctor_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "key")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(&output, r"OPENAI_API_KEY\s+models\s+found\s+environment");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_agent_file_vars_satisfied_by_prefixed_name() {
        let (_dir, path) = write_doctor_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("DOCKER_AGENT_ENV_OPENAI_API_KEY", "key")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_regex(
            &output,
            r"OPENAI_API_KEY\s+models\s+found\s+environment \(DOCKER_AGENT_ENV_OPENAI_API_KEY\)",
        );
        assert_regex(
            &output,
            r"openai\s+found\s+OPENAI_API_KEY\s+environment \(DOCKER_AGENT_ENV_OPENAI_API_KEY\)",
        );
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_agent_file_behind_gateway() {
        // A models gateway supplies model credentials, so the file's model env
        // vars are not required (mirrors the run-time preflight).
        let (_dir, path) = write_doctor_agent_file();

        let (output, err) = execute_doctor(
            &["--models-gateway", "https://gateway.example.com", &path],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "No environment variables required.");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_agent_file_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.yaml");
        let (_, err) = execute_doctor(
            &[missing.to_str().unwrap()],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_err());
    }

    /// Writes an agent file whose root agent delegates to a claude-code
    /// harness (Go `writeDoctorClaudeHarnessAgentFile`).
    fn write_doctor_claude_harness_agent_file() -> (tempfile::TempDir, String) {
        write_temp_file(
            "claude-agent.yaml",
            r"
agents:
  root:
    description: Claude Code specialist
    instruction: test harness agent
    harness:
      type: claude-code
      effort: xhigh
",
        )
    }

    #[test]
    fn doctor_claude_harness_authenticated() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                with_claude_probe(authenticated_probe()),
            ],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "Claude Code harness");
        assert_contains(
            &output,
            "Status: logged in (auth: claude.ai, api: firstParty, subscription: pro)",
        );
        assert_contains(&output, "Version: 2.1.210 (Claude Code)");
        assert_contains(&output, "No issues found.");
    }

    #[test]
    fn doctor_claude_harness_not_installed() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                with_claude_probe(not_installed_probe()),
            ],
        );

        assert!(err.is_err());
        assert_status_code(&err, 1);

        assert_contains(&output, "Claude Code harness");
        assert_contains(&output, "not found in PATH");
        assert_contains(&output, CLAUDE_INSTALL_DOCS_URL);
        assert_contains(&output, "log in with `claude auth login --claudeai`");
    }

    #[test]
    fn doctor_claude_harness_unauthenticated() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                with_claude_probe(ClaudeCliStatus {
                    state: CLAUDE_STATE_UNAUTHENTICATED.to_string(),
                    version: "2.1.210 (Claude Code)".to_string(),
                    ..Default::default()
                }),
            ],
        );

        assert!(err.is_err());
        assert_contains(
            &output,
            "Status: installed (2.1.210 (Claude Code)), not logged in",
        );
        assert_contains(&output, "run `claude auth login --claudeai`");
        assert_contains(&output, "same OS user and environment");
    }

    #[test]
    fn doctor_claude_harness_auth_check_failed() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                with_claude_probe(ClaudeCliStatus {
                    state: CLAUDE_STATE_AUTH_CHECK_FAILED.to_string(),
                    version: "2.1.210 (Claude Code)".to_string(),
                    detail: "`claude auth status` failed: exit status 1".to_string(),
                    ..Default::default()
                }),
            ],
        );

        assert!(err.is_err());
        assert_contains(&output, "login check failed");
        assert_contains(&output, "exit status 1");
        assert_contains(&output, "could not be verified");
    }

    #[test]
    fn doctor_claude_harness_json() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &["--json", &path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec!["ai/qwen3:latest".to_string()], None),
                with_claude_probe(authenticated_probe()),
            ],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_not_contains(&output, "email"); // identity fields must never appear in the report

        let report: DoctorReport = serde_json::from_str(&output).unwrap();
        let af = report.agent_file.expect("agent file status");
        let claude = af.claude_code.expect("claude harness status");
        assert_eq!(claude.state, CLAUDE_STATE_AUTHENTICATED);
        assert_eq!(claude.version, "2.1.210 (Claude Code)");
        assert_eq!(claude.auth_method, "claude.ai");
        assert_eq!(claude.subscription_type, "pro");
        assert!(report.issues.is_empty());
    }

    /// An agent file without a claude-code harness must not probe the CLI at
    /// all: the withDoctorTestEnv probe panics when called, and the section
    /// must not appear. Harnesses of other types do not trigger the probe
    /// either.
    #[test]
    fn doctor_no_claude_harness_does_not_probe() {
        let (_dir, path) = write_temp_file(
            "codex-agent.yaml",
            r"
agents:
  root:
    description: Codex specialist
    instruction: test harness agent
    harness:
      type: codex
",
        );

        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                BTreeMap::new(),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_not_contains(&output, "Claude Code harness");
        assert_contains(&output, "No issues found.");
    }

    /// A file whose agents all delegate to coding harnesses needs no model
    /// from the agent: a machine without provider credentials or Docker Model
    /// Runner must still pass as long as the harness itself is ready. Bare
    /// `doctor` in the same environment stays an issue (see
    /// `doctor_no_usable_model`).
    #[test]
    fn doctor_harness_only_file_does_not_need_auto_model() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();
        let opts = || {
            vec![
                with_doctor_test_env(BTreeMap::new(), vec![], not_installed_dmr_err()),
                with_claude_probe(authenticated_probe()),
            ]
        };

        let (output, err) = execute_doctor(&[&path], opts());

        assert!(
            err.is_ok(),
            "a harness-only file must not fail for the unused auto model: {err:?}"
        );
        assert_contains(
            &output,
            "Status: logged in (auth: claude.ai, api: firstParty, subscription: pro)",
        );
        assert_contains(
            &output,
            &format!("Note: not required: every agent in {path} runs through a coding harness"),
        );
        assert_not_contains(&output, "no usable model");
        assert_contains(&output, "No issues found.");

        let (output, err) = execute_doctor(&["--json", &path], opts());

        assert!(err.is_ok(), "{err:?}");
        let report: DoctorReport = serde_json::from_str(&output).unwrap();
        // The JSON must stay truthful: the auto model itself is still unusable.
        assert!(!report.auto_model.usable);
        assert!(report.auto_model.note.contains("not required"));
        assert!(report.issues.is_empty());
    }

    /// The harness-only demotion only covers the auto model: a harness that is
    /// not ready to run stays a blocking issue even when no model setup exists.
    #[test]
    fn doctor_harness_only_file_still_fails_for_unready_harness() {
        let (_dir, path) = write_doctor_claude_harness_agent_file();

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec![], not_installed_dmr_err()),
                with_claude_probe(not_installed_probe()),
            ],
        );

        assert!(err.is_err());
        assert_not_contains(&output, "no usable model");
        assert_contains(&output, "not found in PATH");
    }

    /// A mixed file keeps the model-backed agents' requirements: the global
    /// model diagnosis stays blocking even though one agent runs through a
    /// harness.
    #[test]
    fn doctor_mixed_file_still_fails_for_model_setup() {
        let (_dir, path) = write_temp_file(
            "mixed-agent.yaml",
            r"
agents:
  root:
    model: openai/gpt-5
    instruction: route coding tasks
    sub_agents:
      - coder
  coder:
    description: Claude Code specialist
    instruction: test harness agent
    harness:
      type: claude-code
",
        );

        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(BTreeMap::new(), vec![], not_installed_dmr_err()),
                with_claude_probe(ClaudeCliStatus {
                    state: CLAUDE_STATE_AUTHENTICATED.to_string(),
                    version: "2.1.210 (Claude Code)".to_string(),
                    ..Default::default()
                }),
            ],
        );

        assert!(
            err.is_err(),
            "a model-backed agent still needs the model setup"
        );
        assert_contains(&output, "no usable model");
        assert_not_contains(&output, "runs through a coding harness");
    }

    #[test]
    fn credential_candidates_rendering() {
        assert_eq!(credential_candidates(&[]), "-");
        assert_eq!(
            credential_candidates(&["OPENAI_API_KEY".to_string()]),
            "OPENAI_API_KEY"
        );
        assert_eq!(
            credential_candidates(&[
                "GOOGLE_API_KEY".to_string(),
                "GEMINI_API_KEY".to_string(),
                "GOOGLE_GENAI_USE_VERTEXAI".to_string()
            ]),
            "GOOGLE_API_KEY (+2 more)"
        );
    }

    #[test]
    fn doctor_auto_selection_sees_override() {
        let (output, err) = execute_doctor(
            &[],
            vec![with_doctor_test_env(
                env_map([("DOCKER_AGENT_ENV_ANTHROPIC_API_KEY", "key")]),
                vec![],
                Some("connection refused".to_string()),
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        assert_contains(&output, "auto -> anthropic/claude-sonnet-5");
    }

    #[test]
    fn doctor_provider_json_keeps_canonical_env_var() {
        let (output, err) = execute_doctor(
            &["--json"],
            vec![with_doctor_test_env(
                env_map([("DOCKER_AGENT_ENV_ANTHROPIC_API_KEY", "key")]),
                vec!["ai/qwen3:latest".to_string()],
                None,
            )],
        );

        assert!(err.is_ok(), "{err:?}");
        let report: DoctorReport = serde_json::from_str(&output).unwrap();
        let anthropic = report
            .providers
            .iter()
            .find(|p| p.provider == "anthropic")
            .expect("anthropic provider row");
        assert_eq!(anthropic.env_var, "ANTHROPIC_API_KEY");
        assert_eq!(anthropic.found_as, "DOCKER_AGENT_ENV_ANTHROPIC_API_KEY");
    }

    #[tokio::test]
    async fn find_source_empty_override_falls_back() {
        let sources = vec![
            Source {
                name: "environment".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("KEY", "plain")]))),
            },
            Source {
                name: "config-env-file".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("DOCKER_AGENT_ENV_KEY", "")]))),
            },
        ];

        let (source, found_as) = find_source(&Context::background(), &sources, "KEY")
            .await
            .unwrap();
        assert_eq!(source, "environment");
        assert_eq!(found_as, "KEY");
    }

    #[tokio::test]
    async fn find_source_empty_override_does_not_hide_later_override() {
        let sources = vec![
            Source {
                name: "environment".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("DOCKER_AGENT_ENV_KEY", "")]))),
            },
            Source {
                name: "config-env-file".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([(
                    "DOCKER_AGENT_ENV_KEY",
                    "override",
                )]))),
            },
        ];

        let (source, found_as) = find_source(&Context::background(), &sources, "KEY")
            .await
            .unwrap();
        assert_eq!(source, "config-env-file");
        assert_eq!(found_as, "DOCKER_AGENT_ENV_KEY");

        let env = PrefixedProvider::new(source_providers(sources));
        let value = env.get(&Context::background(), "KEY").await.unwrap();
        assert_eq!(
            value, "override",
            "doctor and the run-time chain must agree"
        );
    }

    #[tokio::test]
    async fn find_source_skips_sources_without_value() {
        let sources = vec![
            Source {
                name: "empty".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("KEY", "")]))),
            },
            Source {
                name: "none".to_string(),
                provider: Arc::new(ruagent_platform::environment::NoEnvProvider::new()),
            },
            Source {
                name: "filled".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("KEY", "value")]))),
            },
        ];

        let (source, found_as) = find_source(&Context::background(), &sources, "KEY")
            .await
            .unwrap();
        assert_eq!(source, "filled");
        assert_eq!(found_as, "KEY");

        assert!(find_source(&Context::background(), &sources, "OTHER")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn find_source_prefixed_name_wins_across_sources() {
        let sources = vec![
            Source {
                name: "environment".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([("KEY", "plain")]))),
            },
            Source {
                name: "config-env-file".to_string(),
                provider: Arc::new(MapEnvProvider::new(env_map([(
                    "DOCKER_AGENT_ENV_KEY",
                    "prefixed",
                )]))),
            },
        ];

        let (source, found_as) = find_source(&Context::background(), &sources, "KEY")
            .await
            .unwrap();
        assert_eq!(source, "config-env-file");
        assert_eq!(found_as, "DOCKER_AGENT_ENV_KEY");
    }

    #[test]
    fn doctor_evaluator_global_provider() {
        let (_dir, path) = write_temp_file(
            "agent.yaml",
            r#"
evaluators:
  risk:
    provider: corporate
    model: jev-latest
    type: boolean
    instructions: Assess risk.
agents:
  root:
    model: openai/gpt-5-mini
    hooks:
      tool_guard:
        - hooks:
            - type: evaluator
              evaluator: risk
              evaluator_policy:
                decisions: {"true": ask}
                min_probability: 0.9
                fallback: ask
"#,
        );
        let (output, err) = execute_doctor(
            &[&path],
            vec![
                with_doctor_test_env(env_map([("OPENAI_API_KEY", "test")]), vec![], None),
                Box::new(|f: &mut DoctorFlags| {
                    f.load_user_config = Some(Arc::new(|| {
                        Ok(userconfig::Config {
                            providers: BTreeMap::from([(
                                "corporate".to_string(),
                                serde_yaml::from_str(
                                    "provider: typesafe\ntoken_key: CORPORATE_KEY",
                                )
                                .unwrap(),
                            )]),
                            ..Default::default()
                        })
                    }));
                }),
            ],
        );
        assert!(err.is_err());
        assert_contains(&output, "CORPORATE_KEY");
        assert_contains(&output, "evaluators");
    }

    /// Go `TestDoctorDiscoversDropInEvaluatorRequirements`
    /// (cmd/root/evaluator_preflight_test.go:148): drop-in hooks merged
    /// from hooks.d contribute their evaluator's credential requirement.
    /// Deviation: Go writes a real drop-in file and uses the real
    /// `config.LoadHookDropIns`; the port overrides `load_hook_drop_ins`
    /// with the same parsed config so the test never reads the developer's
    /// config dir (the drop-in *file* loading itself is covered by the
    /// configload crate).
    #[test]
    fn doctor_discovers_drop_in_evaluator_requirements() {
        const EVALUATOR_PREFLIGHT_AGENT: &str = r#"
evaluators:
  risk:
    provider: typesafe
    model: jev-latest
    token_key: EVALUATOR_PREFLIGHT_KEY
    type: boolean
    instructions: Assess risk.
agents:
  root:
    model: openai/gpt-5-mini
"#;
        const EVALUATOR_PREFLIGHT_HOOK: &str = r#"tool_guard:
  - hooks:
      - type: evaluator
        evaluator: risk
        evaluator_policy:
          decisions: {"true": ask}
          min_probability: 0.9
          fallback: ask
"#;
        for (name, secret) in [
            ("missing credential", ""),
            ("credential found", "test-doctor-evaluator-secret"),
        ] {
            let found = !secret.is_empty();
            let (_dir, path) = write_temp_file("agent with spaces.yaml", EVALUATOR_PREFLIGHT_AGENT);
            let mut env = env_map([("OPENAI_API_KEY", "test-model-secret")]);
            if found {
                env.insert("EVALUATOR_PREFLIGHT_KEY".to_string(), secret.to_string());
            }
            let hook_yaml = EVALUATOR_PREFLIGHT_HOOK.to_string();
            let (output, err) = execute_doctor(
                &["--json", &path],
                vec![
                    with_doctor_test_env(env, vec![], None),
                    Box::new(move |f: &mut DoctorFlags| {
                        f.load_hook_drop_ins = Some(Arc::new(move || {
                            serde_yaml::from_str::<latest::HooksConfig>(&hook_yaml).ok()
                        }));
                    }),
                ],
            );
            if found {
                assert!(err.is_ok(), "{name}: {err:?}");
                assert!(
                    !output.contains(secret),
                    "{name}: secrets must not leak into the report"
                );
            } else {
                assert!(err.is_err(), "{name}");
                assert_status_code(&err, 1);
            }

            let report: DoctorReport =
                serde_json::from_str(&output).unwrap_or_else(|e| panic!("{name}: {e}"));
            let agent_file = report.agent_file.as_ref().expect("agent file status");
            // Go's ElementsMatch is order-insensitive.
            let mut got: Vec<(String, String, bool, String)> = agent_file
                .requirements
                .iter()
                .map(|r| {
                    (
                        r.env_var.clone(),
                        r.required_by.clone(),
                        r.found,
                        r.source.clone(),
                    )
                })
                .collect();
            got.sort();
            let mut want = vec![
                (
                    "EVALUATOR_PREFLIGHT_KEY".to_string(),
                    "evaluators".to_string(),
                    found,
                    if found {
                        "environment".to_string()
                    } else {
                        String::new()
                    },
                ),
                (
                    "OPENAI_API_KEY".to_string(),
                    "models".to_string(),
                    true,
                    "environment".to_string(),
                ),
            ];
            want.sort();
            assert_eq!(got, want, "{name}");
            if found {
                assert!(report.issues.is_empty(), "{name}: {:?}", report.issues);
            } else {
                assert_eq!(report.issues.len(), 1, "{name}");
                assert!(
                    report.issues[0].contains(
                        "requires environment variables that are not set: EVALUATOR_PREFLIGHT_KEY"
                    ),
                    "{name}: {}",
                    report.issues[0]
                );
            }
            assert!(
                !output.contains("test-model-secret"),
                "{name}: model secrets must not leak into the report"
            );
        }
    }

    #[test]
    fn doctor_google_evaluator() {
        let write = |choices: &str| {
            let (_dir, path) = write_temp_file(
                "agent.yaml",
                &format!(
                    r"
evaluators:
  risk:
    provider: google
    model: gemini-decision-1
    type: choice
    instructions: Assess risk.
    choices: {choices}
agents:
  root:
    model: openai/gpt-5-mini
    hooks:
      tool_guard:
        - hooks:
            - type: evaluator
              evaluator: risk
              evaluator_policy:
                decisions: {{unsafe: deny}}
                min_probability: 0.9
                fallback: ask
"
                ),
            );
            (_dir, path)
        };

        // gemini key satisfies the default
        let (_dir, path) = write(r#"{safe: "", unsafe: ""}"#);
        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "test"), ("GEMINI_API_KEY", "test")]),
                vec![],
                None,
            )],
        );
        assert!(err.is_ok(), "{output:?}");
        assert_not_contains(&output, "GOOGLE_API_KEY");

        // missing key
        let (_dir, path) = write(r#"{safe: "", unsafe: ""}"#);
        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "test")]),
                vec![],
                None,
            )],
        );
        assert!(err.is_err());
        assert_contains(&output, "GOOGLE_API_KEY");

        // blank keys are missing
        let (_dir, path) = write(r#"{safe: "", unsafe: ""}"#);
        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "test"), ("GOOGLE_API_KEY", " ")]),
                vec![],
                None,
            )],
        );
        assert!(err.is_err());
        assert_contains(&output, "GOOGLE_API_KEY");

        // blank google key falls back to gemini
        let (_dir, path) = write(r#"{safe: "", unsafe: ""}"#);
        let (output, err) = execute_doctor(
            &[&path],
            vec![with_doctor_test_env(
                env_map([
                    ("OPENAI_API_KEY", "test"),
                    ("GOOGLE_API_KEY", " "),
                    ("GEMINI_API_KEY", "test"),
                ]),
                vec![],
                None,
            )],
        );
        assert!(err.is_ok(), "{output:?}");

        // blank value shadows a lower-priority source
        for (name, os_env) in [
            (
                "blank variable",
                env_map([("OPENAI_API_KEY", "test"), ("GOOGLE_API_KEY", " ")]),
            ),
            (
                "blank override",
                env_map([
                    ("OPENAI_API_KEY", "test"),
                    ("DOCKER_AGENT_ENV_GOOGLE_API_KEY", " "),
                ]),
            ),
        ] {
            let (_dir, path) = write(r#"{safe: "", unsafe: ""}"#);
            let os_provider: DynProvider = Arc::new(MapEnvProvider::new(os_env));
            let file_provider: DynProvider = Arc::new(MapEnvProvider::new(env_map([(
                "GOOGLE_API_KEY",
                "from-file",
            )])));
            let (output, err) = execute_doctor(
                &[&path],
                vec![
                    with_doctor_test_env(BTreeMap::new(), vec![], None),
                    Box::new(move |f: &mut DoctorFlags| {
                        f.sources_for_tests = Some(vec![
                            Source {
                                name: "environment".to_string(),
                                provider: os_provider.clone(),
                            },
                            Source {
                                name: "env-file".to_string(),
                                provider: file_provider.clone(),
                            },
                        ]);
                    }),
                ],
            );
            assert!(err.is_err(), "{name}: {output:?}");
            assert_contains(&output, "GOOGLE_API_KEY");
        }

        // invalid option key
        let (_dir, path) = write(r#"{" safe": "", unsafe: ""}"#);
        let (output, err) = execute_doctor(
            &["--json", &path],
            vec![with_doctor_test_env(
                env_map([("OPENAI_API_KEY", "test"), ("GEMINI_API_KEY", "test")]),
                vec![],
                None,
            )],
        );
        assert!(err.is_err());
        let report: DoctorReport = serde_json::from_str(&output).unwrap();
        assert!(
            report
                .issues
                .iter()
                .any(|i| i
                    == "evaluators.risk: choice name \" safe\" is not a valid Gemini option key"),
            "{:?}",
            report.issues
        );
    }

    #[test]
    fn doctor_evaluator_resolution_errors() {
        for (name, provider_yaml, want) in [
            (
                "missing provider",
                None,
                r#"unsupported evaluator provider "corporate""#.to_string(),
            ),
            (
                "unsupported backend",
                Some("provider: anthropic"),
                r#"unsupported evaluator provider "anthropic""#.to_string(),
            ),
            (
                "chat api type",
                Some(
                    "provider: typesafe\nbase_url: https://example.com\napi_type: openai_responses",
                ),
                "evaluator providers do not support auth or api_type".to_string(),
            ),
            (
                "invalid inherited url",
                Some("provider: typesafe\nbase_url: https://user:private-secret@example.com"),
                "base_url must be an HTTP(S) URL without credentials, query, or fragment"
                    .to_string(),
            ),
        ] {
            let (_dir, path) = write_temp_file(
                "agent.yaml",
                r#"
evaluators:
  risk:
    provider: corporate
    model: jev-latest
    type: boolean
    instructions: Assess risk.
agents:
  root:
    model: openai/gpt-5-mini
    hooks:
      tool_guard:
        - hooks:
            - type: evaluator
              evaluator: risk
              evaluator_policy:
                decisions: {"true": ask}
                min_probability: 0.9
                fallback: ask
"#,
            );
            let providers = provider_yaml.map(|y| {
                BTreeMap::from([(
                    "corporate".to_string(),
                    serde_yaml::from_str::<serde_yaml::Value>(y).unwrap(),
                )])
            });
            let (output, err) = execute_doctor(
                &["--json", &path],
                vec![
                    with_doctor_test_env(env_map([("OPENAI_API_KEY", "test")]), vec![], None),
                    Box::new(move |f: &mut DoctorFlags| {
                        let providers = providers.clone();
                        f.load_user_config = Some(Arc::new(move || {
                            Ok(userconfig::Config {
                                providers: providers.clone().unwrap_or_default(),
                                ..Default::default()
                            })
                        }));
                    }),
                ],
            );
            assert!(err.is_err(), "{name}");
            let report: DoctorReport = serde_json::from_str(&output).unwrap();
            assert!(
                report
                    .issues
                    .iter()
                    .any(|i| i == &(("evaluators.risk: ").to_string() + &want)),
                "{name}: {:?}",
                report.issues
            );
            assert_not_contains(&output, "private-secret");
        }
    }

    #[tokio::test]
    async fn doctor_evaluator_gateway_credentials() {
        for backend in ["typesafe", "openai"] {
            let mut cfg = latest::Config::default();
            cfg.evaluators.insert(
                "risk".to_string(),
                latest::EvaluatorConfig {
                    provider: backend.to_string(),
                    model: "model".to_string(),
                    r#type: "boolean".to_string(),
                    instructions: "Assess risk.".to_string(),
                    token_key: "CUSTOM_EVALUATOR_KEY".to_string(),
                    ..Default::default()
                },
            );
            cfg.agents.0.push(latest::AgentConfig {
                name: "root".to_string(),
                model: "openai/gpt-5-mini".to_string(),
                ..Default::default()
            });
            let hooks = latest::HooksConfig {
                tool_guard: latest::HookMatcherConfigs(vec![latest::HookMatcherConfig {
                    hooks: latest::HookDefinitions(vec![latest::HookDefinition {
                        r#type: "evaluator".to_string(),
                        evaluator: "risk".to_string(),
                        evaluator_policy: Some(latest::EvaluatorPolicy {
                            decisions: BTreeMap::from([("true".to_string(), "ask".to_string())]),
                            min_probability: 0.9,
                            fallback: "ask".to_string(),
                        }),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }]),
                ..Default::default()
            };
            merge_agent_hooks(&mut cfg, Some(&hooks));

            let mut flags = DoctorFlags::default();
            flags.run_config.models_gateway = "http://localhost:7777".to_string();
            let env: DynProvider = Arc::new(ruagent_platform::environment::NoEnvProvider::new());
            let mut report = DoctorReport::default();
            flags
                .check_agent_file(
                    &Context::background(),
                    "agent.yaml",
                    &mut cfg,
                    &env,
                    &[],
                    &mut report,
                )
                .await;
            let af = report.agent_file.expect("agent file status");
            assert!(af.requirements.is_empty(), "{backend}");
            assert!(report.issues.is_empty(), "{backend}");
        }
    }
}
