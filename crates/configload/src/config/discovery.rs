//! Port of `pkg/config/discovery.go`: credential-based provider discovery for
//! model listing purposes only. Unlike [`super::auto::available_providers`]
//! (Go `AvailableProviders`), which drives auto model selection and applies a
//! gateway-specific default, this deliberately ignores any configured models
//! gateway: it backs the fallback taken by `docker agent models` and the
//! runtime model picker when gateway discovery fails or none is configured,
//! so a gateway must neither suppress directly-configured providers nor
//! require a Docker token.
//!
//! The credential-detection helpers Go declares here
//! (`apiCredentialIndicators`, `credentialConfigured`) live in
//! [`super::auto`] next to their other consumer and are `pub(crate)`-shared
//! with this module.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::catalog;
use ruagent_platform::environment::{refs, DynProvider};

use super::auto::{api_credential_indicators, cloud_provider_env_vars, credential_configured};

/// Go `DiscoveryAvailableProviders`.
///
/// A provider is available when one of its known credential env vars is set
/// (the same detection table auto-selection uses), or when it is a provider
/// alias whose token variable is set and whose (possibly templated) base URL
/// resolves from the environment. Local providers that need no credentials
/// (DMR, ollama) are left to the caller, as is any config-derived
/// availability (e.g. non-API-key auth schemes).
///
/// Go returns `map[string]bool` and only ever stores `true`; the port returns
/// the equivalent set (same mapping as the first_available selector sets).
pub async fn discovery_available_providers(ctx: &Context, env: &DynProvider) -> BTreeSet<String> {
    let cloud = cloud_provider_env_vars();

    let mut names: Vec<String> = Vec::with_capacity(64);
    for p in &cloud {
        names.extend(p.env_vars.iter().cloned());
    }
    for alias in catalog::providers().values() {
        names.extend(alias.token_env_vars.iter().cloned());
        names.extend(api_credential_indicators(&alias.api_type));
        // A templated base URL (e.g. Cloudflare's account/gateway-scoped
        // endpoint) also needs the vars it references.
        names.extend(refs(&alias.base_url));
    }

    let values = lookup_environment_values(ctx, env, names).await;

    let mut available = BTreeSet::new();
    for p in &cloud {
        for env_var in &p.env_vars {
            if credential_configured(env_var, resolved(&values, env_var)) {
                available.insert(p.provider.clone());
                break;
            }
        }
    }

    for (name, alias) in catalog::providers() {
        let mut keys = alias.token_env_vars.clone();
        keys.extend(api_credential_indicators(&alias.api_type));
        if !keys
            .iter()
            .any(|key| credential_configured(key, resolved(&values, key)))
        {
            continue;
        }
        // Without the vars its base URL references the alias resolves to a
        // broken URL, so don't advertise it (mirrors the preflight check in
        // gather).
        if !alias_base_url_resolves(&alias.base_url, &values) {
            continue;
        }
        available.insert(name.clone());
    }

    available
}

/// Go `aliasBaseURLResolves`: reports whether every environment variable
/// referenced by a (possibly templated) alias base URL was resolved to a
/// non-empty value.
fn alias_base_url_resolves(base_url: &str, values: &BTreeMap<String, String>) -> bool {
    refs(base_url)
        .iter()
        .all(|name| values.get(name).is_some_and(|v| !v.is_empty()))
}

/// Go `lookupEnvironmentValues`: resolves the named variables concurrently:
/// env provider chains may consult slow sources (Docker Desktop, secret
/// helpers), so sequential lookups would make listings noticeably laggy.
/// Unset or empty variables are omitted from the result.
///
/// Go's `sync.WaitGroup` + `concurrent.Map` maps to tokio's `JoinSet` +
/// `BTreeMap` (tokio is already a dependency): the same per-name concurrency,
/// empty names skipped, duplicates resolved once.
async fn lookup_environment_values(
    ctx: &Context,
    env: &DynProvider,
    names: Vec<String>,
) -> BTreeMap<String, String> {
    let mut unique = BTreeSet::new();
    for name in names {
        if name.is_empty() {
            continue;
        }
        unique.insert(name);
    }

    let mut tasks = tokio::task::JoinSet::new();
    for name in unique {
        let env = Arc::clone(env);
        let ctx = ctx.clone();
        tasks.spawn(async move {
            match env.get(&ctx, &name).await {
                Some(value) if !value.is_empty() => Some((name, value)),
                _ => None,
            }
        });
    }

    let mut values = BTreeMap::new();
    while let Some(result) = tasks.join_next().await {
        // An unrecovered provider panic aborts the process in Go too.
        if let Some((name, value)) = result.expect("env lookup task panicked") {
            values.insert(name, value);
        }
    }
    values
}

/// Go map-index semantics: a missing key reads as `""` (and
/// `lookup_environment_values` never stores empty values anyway).
fn resolved<'map>(values: &'map BTreeMap<String, String>, name: &str) -> &'map str {
    values.get(name).map(String::as_str).unwrap_or_default()
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
