//! Port of docker-agent `pkg/config/latest/types.go` (+ the struct parts of
//! auth.go, evaluators.go, lifecycle.go, routing.go). Field names and YAML/JSON
//! keys match the Go tags. Struct skeletons were generated from the Go AST;
//! types with custom (un)marshalling live in `flex.rs`.

#![allow(clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::flex::*;
use crate::types::Commands;

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

pub(crate) fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// AuthConfig configures a non-API-key authentication method for a model
/// provider. The Type field is a discriminator: today only
/// "workload_identity_federation" is supported (Anthropic), but the shape
/// leaves room for future schemes.
///
/// AuthConfig may be set on a [ProviderConfig] (shared by every model that
/// references the provider) or directly on a [ModelConfig] (model-level value
/// always wins). It is mutually exclusive with the legacy
/// `token_key` / `ANTHROPIC_API_KEY` env-var path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AuthConfig {
    /// Type discriminates which authentication scheme to use.
    /// Currently supported: "workload_identity_federation".
    #[serde(default)]
    pub r#type: String,
    /// Federation holds the parameters for the workload_identity_federation
    /// scheme. Required when Type == "workload_identity_federation".
    #[serde(
        rename = "workload_identity_federation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub federation: Option<FederationAuthConfig>,
}

/// FederationAuthConfig describes an Anthropic OIDC Federation Rule and the
/// source of the JWT identity token to be exchanged for a short-lived access
/// token.
///
/// See https://platform.claude.com/docs/en/build-with-claude/workload-identity-federation
/// for the underlying concepts (federation rules, organization IDs, service
/// accounts, target_type=USER vs SERVICE_ACCOUNT).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FederationAuthConfig {
    /// FederationRuleID identifies the Anthropic OidcFederationRule that
    /// governs token exchange. Required; must start with "fdrl_".
    #[serde(default)]
    pub federation_rule_id: String,
    /// OrganizationID is the UUID of the Anthropic organization that owns
    /// the federation rule. Required.
    #[serde(default)]
    pub organization_id: String,
    /// ServiceAccountID is the optional expected-target check for federation
    /// rules with target_type=SERVICE_ACCOUNT. Must start with "svac_". Omit
    /// for target_type=USER rules where the principal is derived from the
    /// JWT.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service_account_id: String,
    /// IdentityToken describes how to obtain a fresh JWT for each exchange.
    /// Required.
    #[serde(default)]
    pub identity_token: Option<IdentityTokenSourceConfig>,
}

/// IdentityTokenSourceConfig describes one of several ways to obtain a JWT
/// identity token for OIDC federation. Exactly one of File, Env, Command, or
/// URL must be set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IdentityTokenSourceConfig {
    /// File reads the token from a file path. The file is re-read on every
    /// federation exchange (suitable for K8s projected SA tokens, SPIFFE
    /// helpers, Vault sidecars and other rotating-on-disk credentials).
    /// Surrounding whitespace is trimmed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// Env reads the token from the named environment variable. The variable
    /// is resolved through the runtime environment.Provider, so it works
    /// with the standard process env, .env files, and Docker Desktop secret
    /// providers. Surrounding whitespace is trimmed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub env: String,
    /// Command executes a subprocess and uses its stdout as the token.
    /// The first element is the executable; the remainder are arguments.
    /// The command is re-run on every federation exchange. Stderr is logged.
    /// Surrounding whitespace is trimmed from stdout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// URL fetches the token from an HTTP(S) endpoint via GET. ${VAR}
    /// references in the URL are expanded against the runtime environment.
    /// Useful for cloud metadata servers (GCP, Azure IMDS) and the
    /// GitHub Actions OIDC token endpoint.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Headers are sent with the URL request. Values support ${VAR}
    /// expansion against the runtime environment, which lets you inject a
    /// short-lived bearer token (e.g. ACTIONS_ID_TOKEN_REQUEST_TOKEN) without
    /// putting it in the YAML.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// ResponseField, when set, parses the URL response as JSON and reads
    /// the named top-level field. When empty, the entire response body
    /// (with surrounding whitespace trimmed) is used as the token.
    /// Examples: GitHub Actions returns {"value":"<jwt>"} → "value";
    /// GCP metadata returns the raw JWT → leave empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response_field: String,
}

/// EvaluatorConfig defines a reusable assessment, independent of its consumers' policies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvaluatorConfig {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_key: String,
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub choices: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub timeout: Duration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostConfig>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bypass_models_gateway: bool,
}

/// EvaluatorPolicy maps categorical assessments to tool-guard decisions.
/// Boolean assessments use the keys "true" and "false".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvaluatorPolicy {
    #[serde(default)]
    pub decisions: BTreeMap<String, String>,
    #[serde(default)]
    pub min_probability: f64,
    #[serde(default)]
    pub fallback: String,
}

/// LifecycleConfig configures how the agent supervises a long-running
/// toolset process (MCP server, remote MCP, LSP server).
///
/// All fields are optional. The simplest usage is to pick a Profile that
/// matches your taste:
///
///   - "resilient" (default): auto-restart on failure with exponential
///     backoff, optional toolset (a missing MCP doesn't block the agent).
///     This matches the historical docker-agent behaviour.
///   - "strict": fail fast — Required=true, no auto-restart. Use this in
///     CI/headless runs where you want the agent to refuse to start if a
///     dependency is unavailable.
///   - "best-effort": single attempt, no restart, optional. Use for
///     experimental MCPs whose flakiness you don't want to amplify with
///     restart loops.
///
/// Explicit fields override the profile's defaults, so a user can write:
///
/// ```text
/// lifecycle:
///   profile: resilient
///   max_restarts: 10
/// ```
///
/// to get resilient behaviour with a higher restart budget.
///
/// YAML example with all knobs:
///
/// ```text
/// lifecycle:
///   profile: resilient        # strict | resilient | best-effort
///   required: false           # block agent startup if not Ready in startup_timeout
///   startup_timeout: 30s      # max wait for initial Connect+initialize
///   call_timeout: 60s         # enforced per-call timeout; 0/unset = none
///   restart: on_failure       # never | on_failure | always
///   max_restarts: 5           # consecutive attempts; 0 = profile default; -1 = unlimited
///   backoff:
///     initial: 1s
///     max: 32s
///     multiplier: 2.0
///     jitter: 0.2             # 0..1, 0 disables (default)
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LifecycleConfig {
    /// Profile is a shorthand that picks defaults for all the other fields.
    /// Empty means "resilient". Explicit fields override the profile.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// Required, when set, indicates the toolset is critical to the agent.
    ///
    /// NOTE: this field is currently informational — the runtime does NOT
    /// yet block agent startup on it. The wiring lives behind a planned
    /// eager-startup commit; until then, callers can read the effective
    /// value via IsRequired() but the supervisor itself does not act on it.
    ///
    /// nil pointer means "use the profile default" (true under "strict",
    /// false otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// StartupTimeout caps the duration of the initial Connect call.
    ///
    /// Enforced by the supervisor: on expiry the initial Start returns
    /// ErrInitTimeout and the toolset stays stopped (the runtime retries on
    /// the next turn). This bounds a server that hangs mid-handshake rather
    /// than returning an error.
    ///
    /// Zero means "no timeout". The "strict" profile defaults to 30s; other
    /// profiles default to 0.
    #[serde(default, skip_serializing_if = "is_default")]
    pub startup_timeout: Duration,
    /// CallTimeout caps the duration of an individual tool call, including
    /// the one reconnect-retry the toolset may perform on a dropped
    /// session. Enforced by the toolset: on expiry the call is cancelled
    /// and surfaced to the model as a tool error; the shared connection is
    /// not torn down.
    ///
    /// Zero means "no timeout" (use the caller's context, i.e. bounded
    /// only by the session/run deadline). There is no profile default —
    /// call_timeout is opt-in only.
    #[serde(default, skip_serializing_if = "is_default")]
    pub call_timeout: Duration,
    /// Restart controls how the supervisor reacts to an unexpected
    /// disconnect: "never", "on_failure" (default), or "always".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub restart: String,
    /// MaxRestarts is the maximum number of consecutive restart attempts
    /// after a disconnect. 0 = use profile default (5). -1 = unlimited.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_restarts: i64,
    /// Backoff controls the wait between restart attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff: Option<BackoffConfig>,
}

/// BackoffConfig controls the exponential backoff used between restart
/// attempts. Zero fields fall back to profile defaults (Initial=1s,
/// Max=32s, Multiplier=2.0, Jitter=0).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BackoffConfig {
    #[serde(default, skip_serializing_if = "is_default")]
    pub initial: Duration,
    #[serde(default, skip_serializing_if = "is_default")]
    pub max: Duration,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub multiplier: f64,
    /// Jitter is a 0..1 fraction of the computed delay applied as a
    /// uniform random offset. 0 disables jitter (the default).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub jitter: f64,
}

/// AgentRouting declares the local agents an agent's control hooks may select.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentRouting {
    /// AllowedAgents lists every agent a hook on this agent may route to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_agents: Vec<String>,
    /// DefaultAgent receives the route when an evaluator assessment is uncertain or fails.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_agent: String,
}

/// RoutingPolicy maps a choice evaluator's outcomes to agents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutingPolicy {
    /// Routes maps every evaluator choice to an allowed agent.
    #[serde(default)]
    pub routes: BTreeMap<String, String>,
    /// MinProbability is the lowest selected-choice probability that routes via Routes.
    #[serde(default)]
    pub min_probability: f64,
}

/// Config represents the entire configuration file
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub agents: Agents,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ModelConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub evaluators: BTreeMap<String, EvaluatorConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcps: BTreeMap<String, MCPToolset>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rag: BTreeMap<String, RAGToolset>,
    /// Commands and Skills are reusable, named groups shared across agents.
    /// An agent opts into a group by listing its name in AgentConfig.UseCommands
    /// or AgentConfig.UseSkills; the group is merged into the agent during config
    /// resolution (see resolveCommandDefinitions / resolveSkillDefinitions). This
    /// mirrors the top-level MCPs/RAG reference-by-name convention.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, Commands>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, SkillsConfig>,
    /// Toolsets is a map of reusable, named toolset definitions shared across
    /// agents. An agent opts in by listing a name in AgentConfig.UseToolsets;
    /// the named toolset is appended to the agent during config resolution
    /// (see resolveToolsetDefinitions). This mirrors the top-level MCPs/RAG
    /// reference-by-name convention but works for any toolset type.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub toolsets: BTreeMap<String, Toolset>,
    #[serde(default)]
    pub metadata: Metadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionsConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeDefaults>,
    /// Budget caps the whole run, regardless of which agent spends. It is
    /// the simple case: one ceiling for everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetConfig>,
    /// Budgets are reusable, named budget definitions. An agent opts into
    /// one by listing its name in AgentConfig.Budgets, mirroring the
    /// top-level MCPs/RAG/Toolsets reference-by-name convention.
    ///
    /// A named budget is a single shared pot: when several agents reference
    /// the same name they draw from the *same* ceiling rather than each
    /// getting a copy of it. That is what keeps a budget meaningful when an
    /// agent fans out — ten sub-agents on one "tight" budget still cannot
    /// spend more than "tight" allows. Give agents distinct budget names
    /// when you want independent pots.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub budgets: BTreeMap<String, BudgetConfig>,
    /// Flavors are named YAML patches applied to the raw document at load
    /// time when enabled (e.g. `docker agent run --flavor x`), in request
    /// order; names not defined here are ignored with a debug log. The field
    /// only carries the section so it round-trips — see config.applyFlavors
    /// for the merge semantics.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flavors: BTreeMap<String, BTreeMap<String, Value>>,
    /// Loader-owned model-override bookkeeping (Go `modelOverrideState`);
    /// never serialized.
    #[serde(skip)]
    pub(crate) model_override_state: super::methods::InternalState,
}

/// BudgetConfig caps what a single run may consume before the agent is
/// stopped. Every limit is optional; a zero/unset limit is unlimited, and
/// an absent budget block disables the whole mechanism.
///
/// The budget is scoped to a run — one root RunStream — and is shared by
/// every sub-session spawned inside it (task transfers, sub-agents,
/// skills). Delegated work therefore spends against the same wallet as
/// its parent, rather than each child receiving a fresh allowance. Per-run
/// (not per-session) is the only accounting that makes a cost ceiling
/// meaningful when an agent can fan out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetConfig {
    /// MaxCost is the maximum spend for the run, in USD.
    ///
    /// Only responses the runtime can price count towards it: a model with
    /// no pricing data (an unknown ID, or a custom endpoint without a
    /// model-level `cost:` block) contributes nothing, because there is no
    /// honest number to add. Such a run emits a warning rather than
    /// silently behaving as if it were free — see [CostConfig] to price a
    /// custom endpoint explicitly.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_cost: f64,
    /// MaxTokens is the maximum cumulative input+output tokens for the run.
    ///
    /// This counts every token the run sends and receives over its whole
    /// lifetime. It is deliberately not the session's token counters, which
    /// compaction resets — those measure current context length, not spend.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_tokens: i64,
    /// MaxTime is the maximum working time for the run — the cumulative
    /// sum of turn durations, not wall-clock since the session opened.
    /// Idle time while the user reads and types does not count. In Go
    /// duration format ("10m", "30s", "1h30m").
    ///
    /// It is checked at turn boundaries, so a run stops at the first
    /// boundary after the deadline rather than interrupting an in-flight
    /// model call or tool. Expect overshoot up to the length of one turn.
    #[serde(default, skip_serializing_if = "is_default")]
    pub max_time: Duration,
}

/// RuntimeDefaults captures execution-time defaults the agent author
/// wants applied when this config is run. The values act as defaults
/// only: an explicit CLI flag or user-config setting always wins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuntimeDefaults {
    /// StreamIdleTimeout defaults the silence limit for every model in this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout: Option<StreamIdleTimeout>,
    /// Sandbox, when true, runs the agent inside a Docker sandbox by
    /// default — equivalent to passing --sandbox on the command line.
    /// Useful for agents that always need filesystem/network isolation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sandbox: bool,
    /// Safety is the safety mode new sessions default to when the user
    /// has not chosen one (no --safety/--yolo flag, no alias option, no
    /// user-config setting). It never overrides a user choice and never
    /// replaces the mode stored on a resumed session. A per-agent
    /// AgentConfig.Safety takes precedence over this config-wide default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub safety: SafetyMode,
    /// NetworkAllowlist is the list of hosts that should be added to
    /// the sandbox's default-deny network proxy when this agent runs in
    /// a sandbox. Each entry is a hostname with an optional ":port"
    /// suffix (e.g. "api.example.com", "registry.npmjs.org:443"). The
    /// list is unioned with the gateway and tool-install hosts the
    /// runner already opens automatically; commas and whitespace are
    /// rejected to keep a single entry from smuggling several rules
    /// into the policy engine.
    ///
    /// Use this when an agent's tools call hosts the auto-installer
    /// can't infer (custom MCP endpoints, third-party APIs, registries
    /// not covered by the aqua resolver, etc.) instead of relying on
    /// the wider fallback host set the kit uses on resolution failures.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_allowlist: Vec<String>,
}

/// ProviderConfig represents a reusable provider definition.
/// It allows users to define providers with default settings that models can inherit.
/// Models referencing a provider by name will inherit any settings not explicitly overridden.
///
/// The Provider field specifies the underlying provider type (e.g., "openai", "anthropic",
/// "google", "amazon-bedrock"). When not set, it defaults to "openai" for backward compatibility.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Provider specifies the underlying provider type. Supported values include:
    /// "openai", "anthropic", "google", "amazon-bedrock", "dmr", and any built-in alias.
    /// Defaults to "openai" when not set, preserving backward compatibility.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// APIType specifies which API schema to use. Only applicable for OpenAI-compatible providers.
    /// Supported values:
    /// - "openai_chatcompletions" (default for openai): Use the OpenAI Chat Completions API
    /// - "openai_responses": Use the OpenAI Responses API
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_type: String,
    /// BaseURL is the base URL for the provider's API endpoint
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    /// UnloadAPI is the path (or absolute URL) to the provider's
    /// model-unload endpoint. When the agent wires the [unload] builtin
    /// into its `on_agent_switch` hook chain, the previous agent's
    /// models are POSTed `{"model": "<id>"}` here at every switch.
    /// Cloud providers should leave this unset.
    ///
    /// [unload]: https://pkg.go.dev/github.com/docker/docker-agent/pkg/hooks/builtins#Unload
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unload_api: String,
    /// TokenKey is the environment variable name containing the API token
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_key: String,
    /// Temperature is the default sampling temperature for models using this provider
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// MaxTokens is the default maximum number of tokens for models using this provider
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    /// TopP is the default top-p sampling parameter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// FrequencyPenalty is the default frequency penalty
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    /// PresencePenalty is the default presence penalty
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    /// ParallelToolCalls controls whether parallel tool calls are enabled by default
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    /// ProviderOpts allows provider-specific options
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_opts: BTreeMap<String, Value>,
    /// TrackUsage controls whether token usage tracking is enabled by default
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_usage: Option<bool>,
    /// ThinkingBudget controls reasoning effort/budget for models using this provider
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget: Option<ThinkingBudget>,
    /// TaskBudget caps the total tokens a model can spend across an agentic task.
    /// Forwarded to Anthropic as `output_config.task_budget` for every Claude
    /// model — docker-agent does not gate by model name. At the time of writing,
    /// only Claude Opus 4.7 actually honors it; other models will reject the
    /// field. Accepts an integer token count or a {type: tokens, total: N} object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_budget: Option<TaskBudget>,
    /// Auth selects a non-API-key authentication scheme for this provider
    /// (currently: Anthropic Workload Identity Federation). When set, the
    /// provider's regular API-key path is bypassed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    /// CompactionModel is the default compaction (summary generation) model for
    /// agents whose model uses this provider. The value can be a model name from
    /// the models section or an inline "provider/model" spec. It is the lowest
    /// priority in the resolution chain: an agent-level `compaction_model` wins,
    /// then a model-level one, then this provider-level default. When all are
    /// unset, compaction reuses the agent's own model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
}

/// FallbackConfig represents fallback model configuration for an agent.
/// Controls which models to try when the primary fails and how retries/cooldowns work.
/// Most users only need to specify Models — the defaults handle common scenarios automatically.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FallbackConfig {
    /// Models is a list of fallback models to try in order if the primary fails.
    /// Each entry can be a model name from the models section or an inline provider/model format.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Retries is the number of retries per model with exponential backoff.
    /// Default is 2 (giving 3 total attempts per model). Use -1 to disable retries entirely.
    /// Retries only apply to retryable errors (5xx, timeouts); non-retryable errors (429, 4xx)
    /// skip immediately to the next model.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: i64,
    /// Cooldown is the duration to stick with a successful fallback model before
    /// retrying the primary. Only applies after a non-retryable error (e.g., 429).
    /// Default is 1 minute. Use Go duration format (e.g., "1m", "30s", "2m30s").
    #[serde(default)]
    pub cooldown: Duration,
}

/// HarnessConfig configures an agent that delegates execution to an external
/// coding-agent CLI through github.com/rumpl/harness instead of using a
/// docker-agent model provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HarnessConfig {
    /// Type identifies the external harness provider: claude-code, codex, pi, or opencode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub r#type: String,
    /// Model is passed to harnesses that accept a model flag. When omitted,
    /// docker-agent lets the external CLI use its own default model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Effort is forwarded to Claude Code's --effort flag.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// Agent is forwarded to opencode's --agent flag.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Thinking enables opencode's --thinking flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub thinking: bool,
}

/// AgentConfig represents a single agent configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// The agent's key in the `agents` map; set while decoding [`Agents`].
    #[serde(default, skip_serializing)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<FallbackConfig>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub welcome_message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolsets: Vec<Toolset>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
    /// InstructionFile names one or more files, relative to the config file's
    /// directory, whose contents are loaded into Instruction when the config is
    /// loaded. It accepts either a single path (`instruction_file: prompt.md`)
    /// or a list (`instruction_file: [intro.md, rules.md]`); when several files
    /// are given their contents are concatenated in order, separated by a blank
    /// line. It keeps long behavioral prompts out of the YAML, letting
    /// infrastructure configuration and instruction content evolve in separate
    /// files. Mutually exclusive with Instruction. Only file-based config
    /// sources are supported (not OCI/URL/bytes sources, which have no directory
    /// to resolve against). The field is cleared once resolved so the in-memory
    /// config stays self-contained (see config.Load).
    #[serde(default, skip_serializing_if = "is_default")]
    pub instruction_file: InstructionFiles,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sub_agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoffs: Vec<String>,
    /// ForceHandoff names an agent that unconditionally receives the
    /// conversation whenever this agent produces a final response,
    /// bypassing the LLM's tool-calling entirely. Unlike Handoffs (which
    /// rely on the model choosing to call the handoff tool), the runtime
    /// intercepts the natural stop and routes deterministically, making
    /// strict pipelines reliable. The full conversation context carries
    /// over to the target agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub force_handoff: String,
    /// Routing declares which agents this agent's before_agent_run and
    /// after_agent_complete hooks may route to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<AgentRouting>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub add_date: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub add_environment_info: bool,
    /// ReadOnly makes every one of the agent's toolsets read-only: only
    /// tools whose annotations carry a read-only hint are listed and
    /// callable. Equivalent to setting `readonly: true` on each toolset.
    #[serde(rename = "readonly", default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// Safety is the safety mode new sessions started on this agent
    /// default to when the user has not chosen one (no --safety/--yolo
    /// flag, no alias option, no user-config setting). It never overrides
    /// a user choice and never replaces the mode stored on a resumed
    /// session. Takes precedence over the config-wide RuntimeDefaults.Safety.
    #[serde(default, skip_serializing_if = "is_default")]
    pub safety: SafetyMode,
    /// RedactSecrets enables every leg of the redact_secrets feature:
    /// the tool_input_transform builtin (scrubs tool arguments before
    /// approval), the before_llm_call hook (scrubs outgoing chat
    /// content), and the tool_response_transform hook (scrubs tool
    /// output before it reaches event consumers, the persisted session,
    /// the post_tool_use hook, or the next LLM call). Equivalent to
    /// writing all three hook entries by hand — the runtime auto-injects
    /// them when this flag is true. See
    /// pkg/hooks/builtins/redact_secrets.go for the hook-side
    /// implementation.
    ///
    /// Pointer (tri-state) so we can distinguish "unset" (nil → default
    /// on) from "explicitly disabled" (false). Use
    /// [AgentConfig.RedactSecretsEnabled] to read the effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redact_secrets: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub code_mode_tools: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub add_description_parameter: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_iterations: i64,
    /// Budgets names the top-level `budgets` entries this agent spends
    /// against. Every listed budget must exist. An agent may list several,
    /// in which case all of them apply and the first to be exhausted stops
    /// the run. Agents sharing a name share one pot — see [Config.Budgets].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_consecutive_tool_calls: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_old_tool_call_tokens: i64,
    /// MaxToolResultTokens caps each textual tool result when it enters the
    /// session. Oversized results are middle-out truncated (head and tail kept,
    /// middle replaced with a marker); textual documents attached to the result
    /// share the same budget. Tokens are approximated as len/4.
    /// Disabled by default; only positive values enable the cap.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_tool_result_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub num_history_items: i64,
    /// SessionCompaction toggles automatic session compaction for this agent:
    /// the proactive threshold trigger and the post-overflow auto-recovery.
    /// Manual /compact stays available regardless. Pointer (tri-state) so
    /// "unset" (nil → default on) is distinguishable from an explicit
    /// `session_compaction: false`. Use [AgentConfig.SessionCompactionEnabled]
    /// to read the effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_compaction: Option<bool>,
    /// CompactionThreshold is the fraction of the context window at which
    /// proactive auto-compaction triggers for this agent. Must be greater than
    /// 0 and at most 1; defaults to 0.9 when unset. Cannot be combined with
    /// `compaction_threshold_tokens` on the same agent. A threshold set on the
    /// agent's model takes precedence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold: Option<f64>,
    /// CompactionThresholdTokens is the absolute token count at which proactive
    /// auto-compaction triggers for this agent (capped at the model's context
    /// window). Must be greater than 0 and cannot be combined with
    /// `compaction_threshold` on the same agent. A threshold set on the agent's
    /// model takes precedence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold_tokens: Option<i64>,
    /// CompactionModel names the model used to summarize the conversation when
    /// this agent's session is compacted. The value can be a model name from
    /// the models section or an inline "provider/model" spec. It has the
    /// highest priority: it wins over a `compaction_model` set on the agent's
    /// model or provider; when all are unset, compaction reuses the agent's
    /// own model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_prompt_files: Vec<String>,
    /// AddPromptFilesDepth also lists, by path only, the AddPromptFiles names
    /// found up to that many directory levels below the working directory
    /// (1 = direct subdirectories). Contents are not loaded; the agent reads
    /// the ones it needs. 0 (default) disables the scan.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub add_prompt_files_depth: i64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub commands: Commands,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<StructuredOutput>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub skills: SkillsConfig,
    /// UseCommands and UseSkills reference reusable groups defined in the
    /// top-level Config.Commands / Config.Skills sections. The referenced
    /// groups are merged into Commands / Skills during config resolution;
    /// inline entries on the agent take precedence on name conflicts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub use_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub use_skills: Vec<String>,
    /// UseToolsets references reusable toolset definitions defined in the
    /// top-level Config.Toolsets section. The referenced toolsets are appended
    /// to the agent's own Toolsets during config resolution (see
    /// resolveToolsetDefinitions). Inline toolsets on the agent come first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub use_toolsets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HooksConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheConfig>,
}

/// CacheConfig configures the agent's response cache. When set and Enabled
/// is true, the agent stores the assistant response produced for a given
/// user question and replays it when the same question is asked again,
/// skipping the model entirely.
///
/// Two normalization options control what "same question" means:
///   - CaseSensitive: when false (the default), question matching is
///     case-insensitive ("Hello" == "hello").
///   - TrimSpaces: when true, leading and trailing whitespace is stripped
///     before comparison ("  hello  " == "hello").
///
/// Storage is in-memory by default. Set Path to persist entries to a JSON
/// file that is reloaded on startup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheConfig {
    #[serde(default, skip_serializing_if = "is_false")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_sensitive: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub trim_spaces: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// InlineSkill is a skill defined directly in the agent config rather than
/// loaded from the filesystem or a remote URL. It supports the subset of the
/// SKILL.md format that can be expressed in YAML; the skill body lives in
/// Instructions instead of a Markdown file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InlineSkill {
    /// Name is the skill identifier used by read_skill / run_skill and the
    /// /<name> slash command. Required.
    #[serde(default)]
    pub name: String,
    /// Description is injected into the system prompt so the model knows when
    /// the skill applies. Required.
    #[serde(default)]
    pub description: String,
    /// Instructions is the skill body (equivalent to the Markdown content
    /// below the SKILL.md frontmatter). Required.
    #[serde(default)]
    pub instructions: String,
    /// Context, when set to "fork", runs the skill as an isolated sub-agent
    /// (exposed via run_skill) instead of inlining it in the conversation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// Model optionally overrides the model used while a fork-mode skill runs.
    /// Ignored for non-fork skills.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// AllowedTools optionally records the tools the skill expects. It mirrors
    /// the SKILL.md `allowed-tools` field. For a fork-mode skill it is enforced
    /// as an allow-list over the parent agent's inherited tools while the skill
    /// runs in its sub-session: only tools whose names match an entry are kept.
    /// Entries are matched with filepath.Match-style globs (e.g. "read_*"),
    /// falling back to an exact match. Ignored for non-fork skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    /// Toolsets lists names of reusable toolset definitions (from the top-level
    /// `toolsets` section) to expose to the skill while it runs in its fork
    /// sub-session, in addition to the parent agent's tools. Ignored for
    /// non-fork skills.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolsets: Vec<String>,
}

/// ModelConfig represents the configuration for a model
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// StreamIdleTimeout overrides the agent-file stream silence limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_idle_timeout: Option<StreamIdleTimeout>,
    /// Name is the manifest model name (map key), populated at runtime.
    /// Not serialized — set by teamloader/model_switcher when resolving models.
    #[serde(skip)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Description is an optional human-readable summary of the model's
    /// purpose or strengths (e.g. "fast and cheap, good for summaries").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// DisplayModel holds the original model name from the YAML config, before alias resolution.
    /// When set, provider.ID() returns Provider + "/" + DisplayModel instead of the resolved name.
    /// This ensures the UI shows the user-configured name (e.g., "claude-haiku-4-5")
    /// while the API uses the resolved name (e.g., "claude-haiku-4-5-20251001").
    #[serde(skip)]
    pub display_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_key: String,
    /// BypassModelsGateway, when true, forces this model to connect directly to
    /// its provider, ignoring any configured models gateway (the --models-gateway
    /// flag / DOCKER_AGENT_MODELS_GATEWAY env var). The model then authenticates with
    /// the provider's own credentials (e.g. OPENAI_API_KEY, ANTHROPIC_API_KEY, or
    /// token_key) instead of routing through the gateway.
    ///
    /// A custom base_url (set on the model or inherited from a custom provider
    /// definition) implies the bypass even when this flag is false: user-chosen
    /// endpoints are never routed through the models gateway.
    ///
    /// Security note: a model that bypasses the gateway sends the provider's
    /// ambient credentials directly to its endpoint. A malicious base_url thus
    /// lets a config exfiltrate those credentials to an arbitrary host, so only
    /// run configs you trust. For a router model the bypass propagates to its
    /// fallback and every routed target.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bypass_models_gateway: bool,
    /// ProviderOpts allows provider-specific options.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_opts: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_usage: Option<bool>,
    /// ThinkingBudget controls reasoning effort/budget.
    /// Accepts an integer token count or a string effort level.
    /// See [effort.ValidNames] for the full list of accepted strings.
    /// Provider-specific mappings are in the effort package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_budget: Option<ThinkingBudget>,
    /// TaskBudget caps the total tokens a model can spend across an agentic task.
    /// Forwarded to Anthropic as `output_config.task_budget` for every Claude
    /// model — docker-agent does not gate by model name. At the time of writing,
    /// only Claude Opus 4.7 actually honors it; other models will reject the
    /// field. Accepts an integer token count or a {type: tokens, total: N} object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_budget: Option<TaskBudget>,
    /// Auth selects a non-API-key authentication scheme for this model
    /// (currently: Anthropic Workload Identity Federation). When set, it
    /// takes precedence over both the provider's API-key path and any
    /// auth defined on the referenced ProviderConfig.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthConfig>,
    /// Routing defines rules for routing requests to different models.
    /// When routing is configured, this model becomes a rule-based router:
    /// - The provider/model fields define the fallback model
    /// - Each routing rule maps to a different model based on examples
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing: Vec<RoutingRule>,
    /// FirstAvailable lists candidate model references, in priority order.
    /// At load time docker-agent selects the first candidate whose credentials
    /// are configured. Candidates may be named models or inline "provider/model"
    /// specs. Local providers (dmr, ollama) need no credentials and make reliable
    /// final fallbacks. When set, other model configuration fields must be empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_available: Option<Vec<String>>,
    /// TitleModel names the model used to generate session titles when an agent
    /// runs with this model. It lets a heavyweight primary model delegate the
    /// cheap title-generation call to a smaller/faster model. The value can be a
    /// model name from the models section or an inline "provider/model" spec.
    /// When empty, title generation reuses the agent's own model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title_model: String,
    /// CompactionModel names the model used to summarize the conversation when
    /// this model's session is compacted (manual /compact, the proactive
    /// threshold trigger, or post-overflow recovery). The summary call ingests
    /// the whole conversation, so it is the slowest and most expensive call in a
    /// session; pointing this at a smaller/faster model makes compaction cheaper
    /// and more reliable without changing the model that runs the conversation.
    /// The value can be a model name from the models section or an inline
    /// "provider/model" spec. The agent-level `compaction_model` takes
    /// precedence over this one, which in turn takes precedence over a
    /// provider-level default; when all are empty, compaction reuses the agent's
    /// own model. If the compaction model has a smaller context window than the
    /// primary, compaction is triggered against the smaller window so the
    /// summary call can always ingest the conversation it must compact.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compaction_model: String,
    /// CompactionThreshold overrides, for agents running this model, the
    /// fraction of the context window at which proactive auto-compaction
    /// triggers. Must be greater than 0 and at most 1. Cannot be combined with
    /// `compaction_threshold_tokens` or `first_available`. Takes precedence over
    /// any agent-level threshold; when both are unset the default of 0.9 applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold: Option<f64>,
    /// CompactionThresholdTokens overrides, for agents running this model, the
    /// absolute token count at which proactive auto-compaction triggers (capped
    /// at the model's context window). Must be greater than 0. Cannot be
    /// combined with `compaction_threshold` or `first_available`. Takes
    /// precedence over any agent-level threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_threshold_tokens: Option<i64>,
    /// Capabilities optionally declares the model's attachment (input)
    /// capabilities, overriding the automatic models.dev-based detection. See
    /// [CapabilitiesConfig].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<CapabilitiesConfig>,
    /// OutputCapabilities optionally overrides the model's generative *output*
    /// capabilities. Explicit false takes precedence over explicit true; an
    /// omitted Image flag (including an empty block) falls back to the exact
    /// models.dev record, and unknown or unavailable metadata stays disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_capabilities: Option<OutputCapabilitiesConfig>,
    /// Cost optionally declares the model's token pricing explicitly,
    /// overriding the models.dev catalogue. See [CostConfig].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CostConfig>,
    /// ContextWindow declares the model's context window in tokens. It is
    /// metadata only: it drives context accounting, compaction thresholds and
    /// max_tokens clamping, and is never sent as a request parameter nor used
    /// to configure the DMR engine. It is the only context-window setting for
    /// non-DMR providers; provider_opts.context_size is DMR-only. See
    /// [ModelConfig.ContextWindow] for the precedence rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
}

/// CostConfig declares a model's token pricing explicitly, in USD per one
/// million tokens. When set it takes precedence over the models.dev catalogue
/// for per-turn cost computation, session cost tracking, and the after_llm_call
/// hook's cost field. It also makes an uncatalogued model "priced", so custom
/// endpoints (base_url providers, local models, private deployments) can carry
/// accurate spend accounting instead of billing $0.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CostConfig {
    /// Input is the USD price per 1M input tokens.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input: f64,
    /// Output is the USD price per 1M output tokens.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub output: f64,
    /// CacheRead is the USD price per 1M cached input tokens.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read: f64,
    /// CacheWrite is the USD price per 1M cache-write tokens.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write: f64,
}

/// CapabilitiesConfig declares a model's attachment capabilities explicitly,
/// overriding docker-agent's automatic detection (which queries the models.dev
/// catalogue). It exists for models the catalogue does not describe correctly:
/// custom OpenAI-compatible providers, local models (e.g. Ollama), and model
/// versions that have been dropped from the catalogue. Without it, such models
/// fall back to text-only and their image/PDF/audio/video attachments are
/// silently dropped.
///
/// When set, the declared flags are authoritative and no models.dev lookup is
/// performed. When nil (the default), capabilities are detected from models.dev.
/// The declared flags must match what the underlying endpoint actually accepts;
/// claiming an unsupported modality results in a provider-side API error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CapabilitiesConfig {
    /// Image reports whether the model accepts image attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub image: bool,
    /// PDF reports whether the model accepts PDF (application/pdf) attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pdf: bool,
    /// Audio reports whether the model accepts audio attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub audio: bool,
    /// Video reports whether the model accepts video attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub video: bool,
}

/// OutputCapabilitiesConfig overrides model generative *output* capabilities.
/// A nil flag defers to models.dev, while an explicit true or false is
/// authoritative. Custom models not found in the catalogue conservatively
/// resolve as unable to generate image output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OutputCapabilitiesConfig {
    /// Image reports whether the model can generate image output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<bool>,
}

/// RoutingRule defines a single routing rule for model selection.
/// Each rule maps example phrases to a target model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoutingRule {
    /// Model is a reference to another model in the models section or an inline model spec (e.g., "openai/gpt-4o")
    #[serde(default)]
    pub model: String,
    /// Examples are phrases that should trigger routing to this model
    #[serde(default)]
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub readme: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// ScriptShellToolConfig represents a custom shell tool configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptShellToolConfig {
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub description: String,
    /// Args is directly passed as "properties" in the JSON schema
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
    /// Required is directly passed as "required" in the JSON schema
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct APIToolConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// OutputSchema optionally describes the API response as JSON Schema for MCP/Code Mode consumers; runtime still returns the raw string body.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub output_schema: BTreeMap<String, Value>,
}

/// WebhookToolConfig configures the `webhook` toolset: where a notification is
/// delivered and how it authenticates.
///
/// The destination is deployment configuration, not something the model chooses:
/// every provider's webhook URL is itself a credential (Slack and Mattermost
/// embed a secret path, Discord a token, IFTTT a key, Telegram a bot token), so
/// the agent only supplies the message. URL and Headers are expanded at call
/// time, so secrets are referenced as ${env.VAR} and never stored in the config.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WebhookToolConfig {
    /// Provider selects the payload shape: slack, discord, ifttt, telegram,
    /// mattermost, rocketchat, googlechat, teams, or generic (default).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// URL is the webhook endpoint. It usually embeds a secret, so prefer
    /// ${env.VAR} over a literal.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Headers are sent with the request, for endpoints that authenticate with a
    /// token instead of a secret URL (e.g. Authorization: Bearer ${env.TOKEN}).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// ChatID is the destination chat for provider: telegram.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat_id: String,
}

/// PostEditConfig represents a post-edit command configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PostEditConfig {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub cmd: String,
}

/// Toolset represents a tool configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Toolset {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub r#type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub toon: String,
    /// ReadOnly restricts the toolset to tools whose annotations carry a
    /// read-only hint. Every other tool is filtered out, so the agent can
    /// list and call only the non-mutating subset of the toolset.
    #[serde(rename = "readonly", default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// Model overrides the LLM used for the turn that processes tool results
    /// from this toolset, enabling per-toolset model routing. Value can be a
    /// model name from the models section or "provider/model" (e.g. "openai/gpt-4o-mini").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub defer: DeferConfig,
    /// For the `mcp` tool
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub r#ref: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub remote: Remote,
    #[serde(default, skip_serializing_if = "is_default")]
    pub config: Value,
    /// For `mcp` and `lsp` tools - version/package reference for auto-installation.
    /// Format: "owner/repo" or "owner/repo@version"
    /// When empty and auto-install is enabled, docker agent auto-detects from the command name.
    /// Set to "false" or "off" to disable auto-install for this toolset.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// For the `a2a`, `api`, `openapi` and `fetch` tools
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// For `shell`, `background_jobs`, `script`, `mcp` or `lsp` tools
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// For the `todo` tool
    #[serde(default, skip_serializing_if = "is_false")]
    pub shared: bool,
    /// For the `memory` and `tasks` tools
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// For the `script` tool
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shell: BTreeMap<String, ScriptShellToolConfig>,
    /// For the `filesystem` and `file` tools - post-edit commands
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post_edit: Vec<PostEditConfig>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub api_config: APIToolConfig,
    /// For the `webhook` tool - destination and credentials.
    #[serde(default, skip_serializing_if = "is_default")]
    pub webhook_config: WebhookToolConfig,
    /// For the `filesystem` tool - VCS integration
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_vcs: Option<bool>,
    /// For the `filesystem` and `file` tools - allow-list of directories the tools are
    /// permitted to access. Each entry may be "." (the agent's working
    /// directory), "~" or "~/..." (the user's home directory), an absolute
    /// path, or a relative path (anchored at the working directory). When
    /// non-empty, every read/write operation is rejected unless its target
    /// resolves under one of the listed roots. Symlinks are followed before
    /// the containment check so they cannot be used to escape the allow-list.
    /// An empty or omitted list preserves the default behaviour (any path
    /// reachable by the process is allowed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_list: Vec<String>,
    /// For the `filesystem` and `file` tools - deny-list of directories the tools are
    /// forbidden to access. Same expansion and matching rules as `allow_list`.
    /// The deny-list takes precedence over `allow_list`: a path that matches
    /// both is rejected. An empty or omitted list disables the deny-list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_list: Vec<String>,
    /// For the `mcp_catalog` tool - allow-list of catalog server ids that
    /// are offered by default. When non-empty, only these servers are
    /// searchable and enableable; every other catalog entry is hidden. An
    /// empty or omitted list offers the full catalog. Combine with
    /// `blocked_servers` to subtract individual ids from the allowed set
    /// (block takes precedence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_servers: Vec<String>,
    /// For the `mcp_catalog` tool - block-list of catalog server ids that
    /// are removed from the offered set. Applied after `allowed_servers`,
    /// so a server listed in both is blocked. An empty or omitted list
    /// disables the block-list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_servers: Vec<String>,
    /// For the `lsp` tool
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_types: Vec<String>,
    /// HTTP timeout in seconds for `fetch`, `api`, `openapi`, and `a2a` toolsets.
    /// Defaults to 30 seconds when omitted.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout: i64,
    /// MaxOutputBytes caps OpenAPI text output in bytes; nil defaults to 30000, 0 disables the cutoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_bytes: Option<i64>,
    /// EscapeHTML restores legacy HTML escaping in fetch's multi-URL JSON results.
    /// Defaults to false; single-URL results are unaffected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escape_html: Option<bool>,
    /// For the `fetch` tool - allow-list of domains the tool is permitted to fetch.
    /// A pattern matches the host exactly (case-insensitive) and any of its subdomains;
    /// e.g. "example.com" matches "example.com" and "docs.example.com" but not
    /// "badexample.com". A leading dot (".example.com") restricts the match to
    /// strict subdomains. Mutually exclusive with `blocked_domains`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    /// For the `fetch` tool - deny-list of domains the tool is forbidden to fetch.
    /// Uses the same matching rules as `allowed_domains`. Mutually exclusive with
    /// `allowed_domains`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_domains: Vec<String>,
    /// For the `fetch`, `api`, `openapi`, `a2a` and remote `mcp` toolsets — opt in
    /// to dialling non-public IP addresses.
    ///
    /// By default, on the direct path (Docker Desktop unavailable, disabled, or
    /// target host is not in the Docker-owned allowlist), protected HTTP clients
    /// refuse connections — after DNS resolution, defeating DNS rebinding — to
    /// loopback (127/8, ::1), RFC1918 private ranges, link-local — including the
    /// cloud metadata endpoint at 169.254.169.254 — multicast and the unspecified
    /// address. When Docker Desktop is running, only Docker-owned hostnames
    /// (docker.com, docker.io families) go through its PAC proxy; dial-time
    /// enforcement does not apply on that path. Set this to true to permit
    /// non-public addresses, which is required when an agent legitimately needs to
    /// call internal services.
    ///
    /// For `fetch`, `allowed_domains` and `blocked_domains` are evaluated
    /// independently of this flag: even with `allow_private_ips: true`, an
    /// entry in `blocked_domains` (or absence from `allowed_domains`) still
    /// rejects the request before any network call.
    /// nil means the field was omitted and may inherit from a referenced definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_private_ips: Option<bool>,
    /// For the `shell` toolset — opt in to a sudo privilege escalation flow.
    /// When enabled, sudo commands prompt the user for their password (masked)
    /// through the host UI via SUDO_ASKPASS; in non-interactive runs the prompt
    /// is declined automatically and sudo fails as before. No effect on Windows.
    /// nil/false keeps the default behaviour (sudo has no TTY and fails fast).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sudo_askpass: Option<bool>,
    /// For the `background_jobs` toolset — opt in to background-job recall. When
    /// enabled, run_background_job exposes a recall boolean parameter. If the
    /// agent sets recall:true on a background job, the runtime injects a steering
    /// message with a short completion sentence and the job output when the job
    /// finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall: Option<bool>,
    /// For the `rag` tool
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rag_config: Option<RAGConfig>,
    /// For the `model_picker` tool
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// For `mcp` and `lsp` tools - optional working directory override.
    /// When set, the toolset process is started from this directory.
    /// Relative paths are resolved relative to the agent's working directory.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    /// For `mcp` and `lsp` tools — lifecycle policy controlling startup,
    /// restart, and backoff behaviour. nil means "use the resilient defaults"
    /// (auto-restart on failure, 5 attempts, 1s..32s exponential backoff).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Remote {
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub transport_type: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<RemoteOAuthConfig>,
    /// StandaloneSSE opens the streamable-HTTP standalone SSE GET stream, which
    /// carries server-initiated messages (pings, tools/list_changed).
    #[serde(default, skip_serializing_if = "is_false")]
    pub standalone_sse: bool,
}

/// RemoteOAuthConfig tunes the OAuth flow for remote MCP servers. ClientID
/// (and optional ClientSecret) supply explicit credentials for servers that
/// do not support Dynamic Client Registration (RFC 7591); when ClientID is
/// omitted, docker-agent falls back to DCR or an interactive prompt while
/// still honoring CallbackPort, Scopes and CallbackRedirectURL.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteOAuthConfig {
    #[serde(rename = "clientId", default)]
    pub client_id: String,
    #[serde(
        rename = "clientSecret",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub client_secret: String,
    #[serde(rename = "callbackPort", default, skip_serializing_if = "is_zero")]
    pub callback_port: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// CallbackRedirectURL, when set, is used as the OAuth redirect URI
    /// instead of the default http://127.0.0.1:{callbackPort}/callback.
    /// This allows inserting a public-facing proxy (e.g. a URL shortener or
    /// a pre-registered static redirect) in front of the local callback
    /// server — useful for authorization servers that require the redirect
    /// URI to be HTTPS or pre-registered.
    ///
    /// The literal placeholder ${callbackPort} is replaced with the actual
    /// port the local callback server is listening on (either CallbackPort
    /// when set, or a random free port otherwise). The external URL is
    /// expected to redirect the browser back to
    /// http://127.0.0.1:{callbackPort}/callback preserving the OAuth query
    /// parameters.
    #[serde(
        rename = "callbackRedirectURL",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub callback_redirect_url: String,
}

/// StructuredOutput defines a JSON schema for structured output
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StructuredOutput {
    /// Name is the name of the response format
    #[serde(default)]
    pub name: String,
    /// Description is optional description of the response format
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Schema is a JSON schema object defining the structure
    #[serde(default)]
    pub schema: BTreeMap<String, Value>,
    /// Strict enables strict schema adherence (OpenAI only)
    #[serde(default, skip_serializing_if = "is_false")]
    pub strict: bool,
    /// Mode selects how the schema is enforced: "native" (or empty, the
    /// default) uses the provider's native structured-output support;
    /// "tool" makes the runtime expose an internal tool the model calls
    /// with the final JSON, validated against Schema.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mode: String,
}

/// RAGToolConfig represents tool-specific configuration for a RAG source
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RAGToolConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
}

/// RAGConfig represents a RAG (Retrieval-Augmented Generation) configuration
/// Uses a unified strategies array for flexible, extensible configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RAGConfig {
    #[serde(default)]
    pub tool: RAGToolConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respect_vcs: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strategies: Vec<RAGStrategyConfig>,
    #[serde(default = "default_rag_results_config")]
    pub results: RAGResultsConfig,
    /// IndexingTimeout bounds a single Initialize run started by the toolset's
    /// Start, detached from the caller's own (much shorter) start-wait budget.
    /// nil means the default (30m); an explicit "0s" means no bound. Completed
    /// files are persisted per file, so an expired run resumes where it left
    /// off on the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indexing_timeout: Option<Duration>,
}

/// RAGFusionConfig represents configuration for combining multi-strategy results
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RAGFusionConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub strategy: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub k: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub weights: BTreeMap<String, f64>,
}

/// PermissionsConfig configures custom per-tool rules that layer on
/// top of the session's safety mode (strict / balanced / restricted /
/// autonomous):
///   - Allow: matching tools auto-approve, even under strict
///   - Deny: matching tools are rejected, even under autonomous
///   - Ask: matching tools require user approval. Rules from this config
///     (the agent-author tier) yield to a user-chosen balanced/restricted/
///     autonomous mode; session-scoped ask rules always prompt.
///
/// Patterns support glob-style matching (e.g., "shell", "read_*",
/// "mcp:github:*", "shell:cmd=git status*"). Within a config the
/// evaluation order is Deny, then Allow, then Ask; when no rule
/// matches, the (safety mode × safety label) table decides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PermissionsConfig {
    /// Allow lists tool name patterns that are auto-approved without user confirmation
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Ask lists tool name patterns that require user confirmation even for
    /// tools that are normally auto-approved (e.g. read-only tools). Allow
    /// rules are evaluated before ask rules, so an ask pattern shadowed by a
    /// matching allow pattern never prompts; config-level ask rules also yield
    /// to balanced, restricted and autonomous modes (only session-level ask
    /// rules are enforced there).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
    /// Deny lists tool name patterns that are always rejected
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}

/// HooksConfig represents the hooks configuration for an agent.
/// Hooks allow running shell commands at various points in the agent lifecycle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HooksConfig {
    /// PromptFileGuard checks loaded and retained prompt-file instructions before use.
    #[serde(default, skip_serializing_if = "is_default")]
    pub prompt_file_guard: HookDefinitions,
    /// SkillContentGuard checks raw skill text before command expansion or delivery.
    #[serde(default, skip_serializing_if = "is_default")]
    pub skill_content_guard: HookDefinitions,
    /// PreToolUse hooks run before tool execution
    #[serde(default, skip_serializing_if = "is_default")]
    pub pre_tool_use: HookMatcherConfigs,
    /// PostToolUse hooks run after a tool completes — both success and
    /// failure: a failed tool call still fires this event, with the
    /// failure surfaced in tool_response (notably the is_error flag and
    /// any error text). Use post_tool_use to react to either outcome
    /// (logging, audits, circuit-breakers); branch on tool_response.is_error
    /// in the handler when you only want to act on one of them.
    #[serde(default, skip_serializing_if = "is_default")]
    pub post_tool_use: HookMatcherConfigs,
    /// PermissionRequest hooks run just before the runtime would prompt
    /// the user to approve a tool call (i.e. when neither --yolo nor a
    /// permissions rule short-circuited the decision). Hooks may auto-allow
    /// or auto-deny via hook_specific_output.permission_decision so the
    /// user is not prompted; otherwise the runtime falls through to the
    /// usual interactive confirmation. Tool-matched, like pre_tool_use.
    #[serde(default, skip_serializing_if = "is_default")]
    pub permission_request: HookMatcherConfigs,
    /// SessionStart hooks run when a session begins
    #[serde(default, skip_serializing_if = "is_default")]
    pub session_start: HookDefinitions,
    /// UserPromptSubmit hooks run once per user message, after the user
    /// has submitted their prompt and before the first model call of the
    /// turn. The submitted text is passed in the prompt field. Hooks can
    /// block submission (decision="block" / continue=false / exit code 2)
    /// or contribute additional_context that is spliced into the
    /// conversation as a transient system message for that turn only.
    /// Sub-sessions (transferred tasks, background agents) do not fire
    /// this event because their kick-off message is synthesised by the
    /// runtime, not authored by the user.
    #[serde(default, skip_serializing_if = "is_default")]
    pub user_prompt_submit: HookDefinitions,
    /// UserSteeringMessagesSubmit hooks run once each time the runtime
    /// drains the steering queue and appends the queued user messages to
    /// the session — i.e. messages the user submitted while the agent was
    /// already working (mid-turn, after the model stopped, or while idle
    /// before the first model call). The drained messages are passed in
    /// the steering_messages field. Like user_prompt_submit, hooks can
    /// block the run (decision="block" / continue=false / exit code 2) or
    /// contribute additional_context that is spliced into the conversation
    /// as a transient system message for the steered turn only — it is NOT
    /// persisted to the session.
    #[serde(default, skip_serializing_if = "is_default")]
    pub user_steering_messages_submit: HookDefinitions,
    /// UserFollowupSubmit hooks run once each time the runtime dequeues a
    /// follow-up message at the end of a turn and starts a fresh turn for
    /// it. Follow-ups are user messages queued for end-of-turn processing
    /// (the FollowUp API / queue), as opposed to mid-turn steering. The
    /// follow-up text is passed in the prompt field. Like
    /// user_prompt_submit, hooks can block the run (decision="block" /
    /// continue=false / exit code 2) or contribute additional_context that
    /// is spliced into the conversation as a transient system message for
    /// the follow-up turn only — it is NOT persisted to the session.
    #[serde(default, skip_serializing_if = "is_default")]
    pub user_followup_submit: HookDefinitions,
    /// TurnStart hooks run at the start of every agent turn (each model
    /// call). Their AdditionalContext is appended as transient system
    /// messages for that turn only — it is NOT persisted to the session,
    /// so per-turn signals (date, prompt files, ...) are recomputed every
    /// turn instead of bloating the message history on every resume.
    #[serde(default, skip_serializing_if = "is_default")]
    pub turn_start: HookDefinitions,
    /// TurnEnd hooks run once per agent turn when the turn finishes —
    /// the symmetric counterpart of TurnStart. Fires no matter why the
    /// turn ended: a normal stop, an error, a hook-driven shutdown, the
    /// loop detector, or context cancellation. The reason is reported
    /// in the hook input's reason field ("normal", "continue",
    /// "steered", "error", "canceled", "hook_blocked",
    /// "loop_detected"). Observational; output is ignored.
    #[serde(default, skip_serializing_if = "is_default")]
    pub turn_end: HookDefinitions,
    /// BeforeLLMCall hooks run just before each model call (after
    /// turn_start). Use this for observability, cost guardrails, or
    /// auditing without contributing system messages — turn_start is the
    /// right event for the latter.
    #[serde(default, skip_serializing_if = "is_default")]
    pub before_llm_call: HookDefinitions,
    /// AfterLLMCall hooks run just after each successful model call,
    /// before the response is recorded into the session and tool calls
    /// are dispatched. Receives the assistant text content in
    /// stop_response.
    #[serde(default, skip_serializing_if = "is_default")]
    pub after_llm_call: HookDefinitions,
    /// SessionEnd hooks run when a session ends
    #[serde(default, skip_serializing_if = "is_default")]
    pub session_end: HookDefinitions,
    /// PreCompact hooks run just before the runtime compacts the session
    /// transcript into a summary. The trigger is reported in the source
    /// field: "manual" (user-initiated /compact), "auto" (proactive
    /// threshold), "overflow" (context-overflow recovery), or
    /// "tool_overflow" (proactive after tool results pushed past the
    /// threshold). Hooks may block compaction (decision="block" /
    /// continue=false / exit code 2) or contribute additional_context
    /// that is appended to the compaction prompt — useful for steering
    /// the summary without modifying the agent's instruction.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pre_compact: HookDefinitions,
    /// SubagentStop hooks run when a sub-agent (transferred task,
    /// background agent, skill sub-session) finishes. The sub-agent's
    /// name is passed in agent_name and its final assistant message in
    /// stop_response. Useful for handoff auditing and per-sub-agent
    /// metrics, separately from the parent's stop event.
    #[serde(default, skip_serializing_if = "is_default")]
    pub subagent_stop: HookDefinitions,
    /// OnUserInput hooks run when the agent needs user input
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_user_input: HookDefinitions,
    /// Stop hooks run when the model finishes responding and is about to hand control back to the user
    #[serde(default, skip_serializing_if = "is_default")]
    pub stop: HookDefinitions,
    /// Notification hooks run when the agent sends a notification (error, warning) to the user
    #[serde(default, skip_serializing_if = "is_default")]
    pub notification: HookDefinitions,
    /// OnError hooks run when the runtime hits an error during a turn
    /// (model failures, repetitive tool-call loops). Fires alongside
    /// Notification with level="error".
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_error: HookDefinitions,
    /// OnMaxIterations hooks run when the runtime reaches its configured
    /// max_iterations limit. Fires alongside Notification with
    /// level="warning".
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_max_iterations: HookDefinitions,
    /// OnAgentSwitch hooks run whenever the runtime moves the active
    /// agent to a new one — transfer_task, handoff, force_handoff, or
    /// the return after a transferred task completes. Observational;
    /// useful for audit, transcript, and metrics pipelines.
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_agent_switch: HookDefinitions,
    /// OnSessionResume hooks run when the user explicitly approves the
    /// runtime to continue past its configured max_iterations limit.
    /// Observational; useful for alerting on extended-runtime sessions.
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_session_resume: HookDefinitions,
    /// OnToolApprovalDecision hooks run after the runtime's tool
    /// approval chain resolves a verdict for a tool call. Observational;
    /// gives audit pipelines a structured "who approved what" record
    /// without re-implementing the chain.
    #[serde(default, skip_serializing_if = "is_default")]
    pub on_tool_approval_decision: HookDefinitions,
    /// BeforeCompaction hooks run immediately before a session compaction.
    /// Hooks may veto compaction (Decision: "block") or supply a custom
    /// summary via HookSpecificOutput.summary, in which case the runtime
    /// applies that summary verbatim and skips the LLM call. Hooks receive
    /// the current input/output token counts, the model context limit, and
    /// a compaction_reason of "threshold", "overflow", or "manual".
    #[serde(default, skip_serializing_if = "is_default")]
    pub before_compaction: HookDefinitions,
    /// AfterCompaction hooks run after a successful compaction (a summary
    /// was applied to the session). The Input.summary field carries the
    /// produced summary text. AfterCompaction is purely observational.
    #[serde(default, skip_serializing_if = "is_default")]
    pub after_compaction: HookDefinitions,
    /// ToolResponseTransform hooks run between a tool's exec and the
    /// runtime's emission/record of the response. Hooks may rewrite the
    /// tool's textual output by returning a non-empty
    /// HookSpecificOutput.updated_tool_response — the runtime applies
    /// the rewrite before the response fans out to event consumers, the
    /// recorded chat message, and the post_tool_use hook input. This is
    /// the third leg of the redact_secrets feature: pre_tool_use scrubs
    /// arguments, before_llm_call scrubs outgoing chat content, and
    /// tool_response_transform scrubs tool output. Tool-matched, like
    /// pre_tool_use / post_tool_use.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_response_transform: HookMatcherConfigs,
    /// ToolInputTransform hooks run before every tool call, ahead of the
    /// deterministic approval pipeline (safety mode, permission rules,
    /// --yolo) and of tool_guard. Hooks run sequentially and may patch
    /// tool arguments via HookSpecificOutput.updated_input, exactly like
    /// pre_tool_use; the approval pipeline and every later hook see the
    /// rewritten arguments. Verdicts belong on tool_guard. Failures follow
    /// on_error (default warn). Tool-matched; preempt_yolo is rejected
    /// here because the event always preempts approval.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_input_transform: HookMatcherConfigs,
    /// ToolGuard hooks run after tool_input_transform and before the
    /// deterministic approval pipeline, so their verdict cannot be
    /// bypassed by any safety mode or permission allow-rule. Hooks run
    /// concurrently; permission_decision verdicts aggregate to the most
    /// restrictive (deny > ask > allow). Deny rejects the call, ask forces
    /// the user prompt even when the session already allowed the tool,
    /// allow is advisory. metadata is merged into the confirmation
    /// prompt. updated_input is ignored — use tool_input_transform. Hook
    /// failures fail closed (deny). Tool-matched; preempt_yolo is
    /// rejected here because the event always preempts approval.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tool_guard: HookMatcherConfigs,
    /// BeforeAgentRun hooks run once per agent activation, before the agent's
    /// model is selected or its response cache is consulted. The hook may
    /// return a route transition to replace the activation with another agent
    /// from the agent's routing allowlist. At most one hook is allowed.
    #[serde(default, skip_serializing_if = "is_default")]
    pub before_agent_run: HookDefinitions,
    /// AfterAgentComplete hooks run once after an agent completes
    /// successfully, before the run decides whether it has finished. The hook
    /// may return a route transition to continue the same conversation with
    /// another agent from the routing allowlist. At most one hook is allowed,
    /// and it cannot be combined with force_handoff.
    #[serde(default, skip_serializing_if = "is_default")]
    pub after_agent_complete: HookDefinitions,
    /// WorktreeCreate hooks run once, just after `docker agent run
    /// --worktree` creates a git worktree and before the session starts.
    /// They execute inside the new worktree (their working directory is
    /// the fresh checkout) with the worktree path, branch, and source
    /// repository root passed in worktree_path / worktree_branch /
    /// worktree_source_dir. Use them to prepare the checkout — copy
    /// untracked files like .env from the source dir, install
    /// dependencies, warm caches. A hook may abort the run by blocking
    /// (decision="block" / continue=false / exit code 2); stdout is added
    /// as context.
    #[serde(default, skip_serializing_if = "is_default")]
    pub worktree_create: HookDefinitions,
}

/// HookMatcherConfig represents a hook matcher with its hooks.
/// Used for tool-related hooks (PreToolUse, PostToolUse).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookMatcherConfig {
    /// Matcher is a regex pattern to match tool names (e.g., "shell|edit_file")
    /// Use "*" to match all tools. Case-sensitive.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub matcher: String,
    /// Hooks are the hooks to execute when the matcher matches
    #[serde(default)]
    pub hooks: HookDefinitions,
    /// PreemptYolo opts a pre_tool_use entry into firing BEFORE the
    /// deterministic approval pipeline (custom allow/ask/deny rules +
    /// safety mode). A deny/ask verdict from a preempting hook cannot
    /// be bypassed by any safety mode (including Autonomous) or by
    /// permission allow-rules; an allow verdict is advisory (the
    /// pipeline still runs Decide() and the rest of pre_tool_use).
    /// Default pre_tool_use entries fire AFTER Decide(), as before.
    /// Only valid on pre_tool_use; rejected on every other event.
    ///
    /// Set it on hooks that implement a security-critical check that
    /// must not be bypassed by auto-approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preempt_yolo: Option<bool>,
}

/// HookDefinition represents a single hook configuration
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookDefinition {
    /// Name gives the hook a friendly label for logs and runtime events.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Type specifies the hook type. Supported values:
    ///   - "command":  run a shell command (default)
    ///   - "builtin":  invoke a named, in-process Go function (the name
    ///                 lives in Command). The set of registered builtins
    ///                 is owned by the runtime; the docker-agent runtime
    ///                 ships add_context, add_date, add_environment_info,
    ///                 add_prompt_files, redact_secrets (see also the
    ///                 redact_secrets agent flag), and several others
    ///                 documented in pkg/hooks/builtins.
    ///   - "evaluator": assess tool input (tool_guard) or agent work
    ///                 (before_agent_run, after_agent_complete) using a named
    ///                 evaluator and a separate policy.
    ///   - "model":    ask an LLM and translate its reply into the hook's
    ///                 native output. See Model / Prompt / Schema. Used to
    ///                 implement "LLM as a judge" pre_tool_use hooks,
    ///                 turn-start summarizers, etc., with no Go code.
    #[serde(default)]
    pub r#type: String,
    /// Evaluator references a top-level assessment used by a tool_guard hook.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evaluator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluator_policy: Option<EvaluatorPolicy>,
    /// RoutingPolicy maps a choice evaluator's outcomes to agents on
    /// before_agent_run and after_agent_complete hooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_policy: Option<RoutingPolicy>,
    /// Command is the shell command (Type==command) or the builtin name
    /// (Type==builtin) to invoke.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// Args are arbitrary string arguments passed to the hook handler.
    /// Builtin handlers receive them as the args parameter; future handler
    /// kinds (http, mcp, ...) can adopt the same field. Empty for command
    /// hooks today (the shell command stays self-contained). The add_context
    /// builtin renders each argument as a Go template against the hook input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Timeout is the execution timeout in seconds (default: 60)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout: i64,
    /// Env adds or overrides environment variables for this hook only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// WorkingDir overrides the runtime working directory for this hook.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub working_dir: String,
    /// OnError controls non-fail-closed hook failures: warn (default), ignore, or block.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub on_error: String,
    /// StrictOutput requires JSON output and validates event-specific capabilities.
    #[serde(default, skip_serializing_if = "is_false")]
    pub strict_output: bool,
    /// Model is the model spec ("provider/model", e.g. "openai/gpt-4o-mini")
    /// invoked by Type==model hooks. Required for that type, ignored
    /// otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Prompt is the user-message template rendered for each invocation
    /// of a Type==model hook. It is parsed as a Go text/template with the
    /// hook [Input] as the data context (so {{ .ToolName }},
    /// {{ .ToolInput }}, etc. work). Required for Type==model.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// SystemPrompt overrides the model hook's default system message. Not templated.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    /// Schema selects a well-known response interpretation for Type==model
    /// hooks. The empty value means "return the model's reply as
    /// additional_context". Other values (registered by the runtime) ask
    /// the provider for strict-JSON output and translate the result into
    /// the right Output shape (e.g. "pre_tool_use_decision" produces a
    /// permission_decision verdict).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema: String,
    /// AutoInjected marks a hook definition synthesized by the runtime rather
    /// than read from configuration (currently the redaction passes that
    /// bracket configured tool_response_transform hooks). It is deliberately
    /// not representable in YAML or JSON, so a user-authored hook cannot
    /// duplicate an auto-injected hook's identity; the hook executor uses it
    /// to keep those passes out of deduplication. Callers must leave it false
    /// when building hooks from configuration.
    #[serde(skip)]
    pub auto_injected: bool,
}
