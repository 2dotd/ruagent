//! Port of `builtins/unload.go`: on agent switch, ask the previous agent's
//! Docker Model Runner engines to release their models.

use std::time::Duration;

use anyhow::{anyhow, bail};
use ruagent_core::context::Context;
use url::Url;

use super::BuiltinResult;
use crate::types::{Input, ModelEndpoint};

pub const UNLOAD: &str = "unload";

/// Go `dmrmodels.ProviderType`.
const DMR_PROVIDER: &str = "dmr";
const UNLOAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Interim port of `dmrmodels.UnloadURL` (not in ruagent-model yet).
pub(crate) fn unload_url(base_url: &str, unload_api: &str) -> anyhow::Result<String> {
    if unload_api.starts_with("http://") || unload_api.starts_with("https://") {
        return Ok(unload_api.to_string());
    }
    if base_url.is_empty() && unload_api.is_empty() {
        return Ok(String::new());
    }
    let mut u = Url::parse(base_url)
        .ok()
        .filter(|u| u.has_host())
        .ok_or_else(|| anyhow!("base_url {base_url:?} is not absolute; cannot resolve unload endpoint"))?;
    let path = if unload_api.is_empty() {
        let p = u.path().trim_end_matches('/');
        format!("{}/_unload", p.strip_suffix("/v1").unwrap_or(p))
    } else if unload_api.starts_with('/') {
        unload_api.to_string()
    } else {
        format!("/{unload_api}")
    };
    u.set_path(&path);
    Ok(u.to_string())
}

/// POSTs `{"model": id}` to each DMR model's unload endpoint. Failures are
/// logged, never returned: agent switching must not block on an engine.
pub(crate) async fn unload(ctx: Context, input: Input, _: Vec<String>) -> BuiltinResult {
    if input.from_agent.is_empty() || input.from_agent == input.to_agent {
        return Ok(None);
    }
    // The target is an operator-configured, usually loopback, engine, so the
    // SSRF-safe client of http_post would refuse it by design.
    let client = reqwest::Client::new();
    for m in input.from_agent_models.iter().filter(|m| m.provider == DMR_PROVIDER) {
        if let Err(e) = unload_one(&ctx, &client, m).await {
            tracing::warn!(agent = %input.from_agent, model = %m.model, error = %e, "unload: failed");
        }
    }
    Ok(None)
}

async fn unload_one(ctx: &Context, client: &reqwest::Client, m: &ModelEndpoint) -> anyhow::Result<()> {
    let endpoint = unload_url(&m.base_url, &m.unload_api)?;
    if endpoint.is_empty() {
        return Ok(());
    }
    tracing::debug!(url = %endpoint, model = %m.model, "Unloading model");
    let req = client
        .post(&endpoint)
        .timeout(UNLOAD_TIMEOUT)
        .json(&serde_json::json!({"model": m.model}))
        .send();
    let resp = tokio::select! {
        r = req => r.map_err(|e| anyhow!("calling unload endpoint {endpoint}: {e}"))?,
        _ = ctx.cancelled() => bail!("context canceled"),
    };
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let body: String = body.chars().take(4096).collect();
        bail!("unload endpoint returned {}: {}", status.as_u16(), body.trim());
    }
    let _ = resp.bytes().await;
    Ok(())
}
