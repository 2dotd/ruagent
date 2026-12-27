//! Port of docker-agent `pkg/creator/agent.go`: the agent-builder team that
//! generates new agent configurations interactively.
//!
//! Deviations from Go:
//! - Go's `Load` composes `loaderdefaults.Opts()`, which registers the full
//!   default toolset registry (~30 types), the legacy config versions, a JS
//!   instruction expander, code-mode/toon wrapping and deferred tools. The
//!   ruagent toolset catalog is docs-only so far (see
//!   `docs/port/teamloader.md`), so the registry carries just the two
//!   toolsets the generated YAML declares (`shell`, `filesystem`); the
//!   remaining defaults stay at [`LoadOptions::new()`]'s (env expander, no
//!   source resolver, no code mode/toon/deferred). Legacy config versions
//!   are registered as in Go.
//! - `build_instructions` is async: Go's `config.AvailableProviders` is
//!   sync, the Rust port resolves credentials through an async env provider.

use anyhow::{Context as _, Result};
use ruagent_config::latest::parse_model_ref;
use ruagent_config::legacy;
use ruagent_configload::config::{
    available_providers, default_models, new_bytes_source, preferred_max_tokens, RuntimeConfig,
};
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use serde_yaml::{Mapping, Value};

use crate::load::load_with_config;
use crate::loader::{LoadOptions, LoadResult};
use crate::toolsets::new_default_toolset_registry;

/// Go `agentBuilderInstructions` (`go:embed instructions.txt`).
const AGENT_BUILDER_INSTRUCTIONS: &str = include_str!("creator/instructions.txt");

// Constants for the creator agent configuration.
const CREATOR_AGENT_NAME: &str = "root";
const CREATOR_AGENT_MODEL: &str = "auto";
const CREATOR_WELCOME_MESSAGE: &str = "Hello! I'm here to create agents for you.\n\nCan you explain to me what the agent will be used for?";

/// Go `Load`: creates and returns the agent-builder team load result.
/// The agent builder helps users create their own agent configurations
/// interactively.
///
/// # Parameters
///
/// - `ctx`: context for the operation
/// - `run_config`: runtime configuration including working directory and
///   environment
/// - `model_name_override`: optional model override (empty string uses
///   auto-selection)
///
/// Returns the configured team or an error if configuration fails.
pub async fn load(
    ctx: &Context,
    run_config: &RuntimeConfig,
    model_name_override: &str,
) -> Result<LoadResult> {
    let instructions = build_instructions(ctx, run_config, model_name_override).await;

    let config_yaml =
        build_creator_config_yaml(&instructions).context("building creator config")?;

    let opts = LoadOptions::new()
        .with_toolset_registry(new_default_toolset_registry())
        .with_provider_registry(Some(new_default_registry()))
        .with_config_versions(Some(legacy::register))
        // Go passes the override list even when the flag is empty; empty
        // strings are no-ops in `apply_model_overrides`.
        .with_model_overrides(vec![model_name_override.to_string()]);

    load_with_config(
        ctx,
        &new_bytes_source("creator", config_yaml),
        run_config,
        opts,
    )
    .await
}

/// Go `buildInstructions`: creates the full instruction set for the creator
/// agent, including provider-specific model configuration examples.
async fn build_instructions(
    ctx: &Context,
    run_config: &RuntimeConfig,
    model_name_override: &str,
) -> String {
    let env = run_config.env_provider();
    let usable_providers = available_providers(ctx, &run_config.models_gateway, &env).await;

    let mut b = String::new();
    b.push_str(AGENT_BUILDER_INSTRUCTIONS);
    b.push_str("\n\nPreferred model providers to use: ");
    b.push_str(&usable_providers.join(", "));
    b.push_str(". You must always use one or more of the following model configurations: \n");

    for provider in &usable_providers {
        let model = default_models().get(provider).cloned().unwrap_or_default();
        // Go dereferences `*maxTokens` (a panic on nil); the Rust port is
        // total, so the expect is unreachable by construction.
        let max_tokens = preferred_max_tokens(provider).expect("preferred_max_tokens is total");
        b.push_str(&format!(
            "\n\t\tmodels:\n\t\t\t{provider}:\n\t\t\t\tprovider: {provider}\n\t\t\t\tmodel: {model}\n\t\t\t\tmax_tokens: {max_tokens}\n"
        ));
    }

    append_custom_provider_instructions(ctx, &mut b, run_config, model_name_override).await;

    b
}

/// Go `appendCustomProviderInstructions`: documents the user-defined custom
/// providers (from the user config) that have usable credentials, so the
/// generated agent can target them. Each one is emitted with its `providers`
/// section so the generated YAML stays self-contained and portable.
async fn append_custom_provider_instructions(
    ctx: &Context,
    b: &mut String,
    run_config: &RuntimeConfig,
    model_name_override: &str,
) {
    let env = run_config.env_provider();
    // Go ranges over the (nil-safe) `runConfig.Providers` map; `None` mirrors
    // a nil Go map.
    let Some(providers) = run_config.providers.as_ref() else {
        return;
    };

    let mut names: Vec<String> = Vec::new();
    for (name, prov_cfg) in providers {
        if !prov_cfg.token_key.is_empty() {
            let token = env.get(ctx, &prov_cfg.token_key).await.unwrap_or_default();
            if token.is_empty() {
                continue;
            }
        }
        names.push(name.clone());
    }
    if names.is_empty() {
        return;
    }
    names.sort();

    b.push_str("\nThe user also defined the following custom providers. When one is used, copy its `providers` entry verbatim into the generated YAML and reference it from a model definition:\n");

    for name in &names {
        let prov_cfg = &providers[name];

        let mut model = "REPLACE_WITH_MODEL_ID".to_string();
        if let Ok(parsed) = parse_model_ref(model_name_override) {
            if parsed.provider == *name {
                model = parsed.model;
            }
        }

        b.push_str(&format!("\n\t\tproviders:\n\t\t\t{name}:\n"));
        if !prov_cfg.provider.is_empty() {
            b.push_str(&format!("\t\t\t\tprovider: {}\n", prov_cfg.provider));
        }
        if !prov_cfg.base_url.is_empty() {
            b.push_str(&format!("\t\t\t\tbase_url: {}\n", prov_cfg.base_url));
        }
        if !prov_cfg.api_type.is_empty() {
            b.push_str(&format!("\t\t\t\tapi_type: {}\n", prov_cfg.api_type));
        }
        if !prov_cfg.token_key.is_empty() {
            b.push_str(&format!("\t\t\t\ttoken_key: {}\n", prov_cfg.token_key));
        }
        b.push_str(&format!(
            "\t\tmodels:\n\t\t\t{name}:\n\t\t\t\tprovider: {name}\n\t\t\t\tmodel: {model}\n"
        ));
        if model == "REPLACE_WITH_MODEL_ID" {
            // Deviation: Go says `docker agent models --provider`; the ruagent
            // CLI (and the `models` command) is renamed.
            b.push_str(&format!(
                "\t\tAsk the user which model ID to use with {name:?} (they can list them with `ruagent models --provider {name}`).\n"
            ));
        }
    }
}

/// Go `buildCreatorConfigYAML`: generates the YAML configuration for the
/// creator agent. Go uses `yaml.MapSlice` to ensure key order and proper
/// indentation of multi-line strings; `serde_yaml::Mapping` is
/// insertion-ordered (IndexMap-backed) as well.
fn build_creator_config_yaml(instructions: &str) -> Result<Vec<u8>> {
    // Define available toolsets for the creator agent
    let toolsets = Value::Sequence(vec![
        mapping([("type", Value::String("shell".into()))]),
        mapping([("type", Value::String("filesystem".into()))]),
    ]);

    // Build the root agent configuration
    let root_agent = mapping([
        ("model", Value::String(CREATOR_AGENT_MODEL.into())),
        (
            "welcome_message",
            Value::String(CREATOR_WELCOME_MESSAGE.into()),
        ),
        ("instruction", Value::String(instructions.into())),
        ("toolsets", toolsets),
    ]);

    // Build the full config structure
    let agents = mapping([(CREATOR_AGENT_NAME, root_agent)]);
    let full_config = mapping([("agents", agents)]);

    Ok(serde_yaml::to_string(&full_config)?.into_bytes())
}

/// One insertion-ordered YAML mapping from static-keyed pairs.
fn mapping(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut m = Mapping::new();
    for (k, v) in pairs {
        m.insert(Value::String(k.to_string()), v);
    }
    Value::Mapping(m)
}

#[cfg(test)]
#[path = "creator_tests.rs"]
mod tests;
