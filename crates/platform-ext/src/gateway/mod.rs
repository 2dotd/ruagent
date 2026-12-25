//! Port of docker-agent `pkg/gateway` (`types.go`, `catalog.go`): the Docker
//! MCP catalog, fetched once per [`Loader`] with an ETag-conditional request
//! and an on-disk cache fallback.
//!
//! Deviation: Go fetches through `desktop/transport.New` (Docker Desktop
//! proxy); that package is not ported, so the fetch uses a plain reqwest
//! client. The fetch goes through [`fetch_and_cache_from`] so tests target a
//! mock server instead of swapping process globals.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use ruagent_core::Context;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

pub const DOCKER_CATALOG_URL: &str = "https://desktop.docker.com/mcp/catalog/v3/catalog.yaml";
/// The URL actually fetched (JSON parses faster than YAML).
pub const CATALOG_JSON_URL: &str = "https://desktop.docker.com/mcp/catalog/v3/catalog.json";
const CATALOG_CACHE_FILE_NAME: &str = "mcp_catalog.json";
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Go `Catalog` (sorted map for stable JSON).
pub type Catalog = BTreeMap<String, Server>;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Server {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<Secret>,
    #[serde(default)]
    pub remote: Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Remote {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub transport_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Secret {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub env: String,
    #[serde(default)]
    pub example: String,
}

#[derive(Deserialize)]
struct TopLevel {
    #[serde(rename = "registry", default)]
    catalog: Catalog,
}

/// Go `cachedCatalog`: the on-disk cache format.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CachedCatalog {
    #[serde(default)]
    pub catalog: Option<Catalog>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub etag: String,
}

type Fetch = Arc<dyn Fn(Context) -> BoxFuture<'static, Result<Option<Catalog>, String>> + Send + Sync>;

/// Go `Loader`: fetches at most once and memoizes the result (errors too).
pub struct Loader {
    fetch: Fetch,
    cached: OnceCell<Result<Option<Catalog>, String>>,
}

impl Loader {
    /// Go `NewLoader`: network fetch with disk-cache fallback.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            fetch: Arc::new(|ctx| Box::pin(async move { fetch_and_cache(&ctx).await })),
            cached: OnceCell::new(),
        })
    }

    /// Go `NewStaticLoader`: serves `catalog` with no network access.
    pub fn new_static(catalog: Catalog) -> Arc<Self> {
        Self::with_fetch(move |_| {
            let c = catalog.clone();
            Box::pin(async move { Ok(Some(c)) })
        })
    }

    pub fn with_fetch(
        f: impl Fn(Context) -> BoxFuture<'static, Result<Option<Catalog>, String>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            fetch: Arc::new(f),
            cached: OnceCell::new(),
        })
    }

    /// The first caller's cancellation is detached so it cannot cache a
    /// cancellation error for everyone.
    async fn load(&self, ctx: &Context) -> Result<Option<Catalog>, String> {
        let detached = ctx.without_cancel();
        self.cached
            .get_or_init(|| (self.fetch)(detached))
            .await
            .clone()
    }
}

fn default_loader() -> Arc<Loader> {
    static L: std::sync::OnceLock<Arc<Loader>> = std::sync::OnceLock::new();
    L.get_or_init(Loader::new).clone()
}

/// Context value for [`with_loader`].
#[derive(Clone)]
struct LoaderKey(Arc<Loader>);

/// Go `WithLoader`.
pub fn with_loader(ctx: &Context, loader: Arc<Loader>) -> Context {
    ctx.with_value(LoaderKey(loader))
}

fn loader_from(ctx: &Context) -> Arc<Loader> {
    ctx.value::<LoaderKey>()
        .map(|k| k.0.clone())
        .unwrap_or_else(default_loader)
}

/// Go `ServerSpec`.
pub async fn server_spec(ctx: &Context, server_name: &str) -> Result<Server, String> {
    let catalog = loader_from(ctx).load(ctx).await?.unwrap_or_default();
    catalog
        .get(server_name)
        .cloned()
        .ok_or_else(|| format!("MCP server {server_name:?} not found in MCP catalog"))
}

/// Go `RequiredEnvVars`: remote servers use OAuth, so none are required.
pub async fn required_env_vars(ctx: &Context, server_name: &str) -> Result<Vec<Secret>, String> {
    let s = server_spec(ctx, server_name).await?;
    if s.kind == "remote" {
        return Ok(Vec::new());
    }
    Ok(s.secrets)
}

/// Go `ParseServerRef`.
pub fn parse_server_ref(r: &str) -> &str {
    r.strip_prefix("docker:").unwrap_or(r)
}

/// Go `Prefetch`: starts resolving the catalog in the background.
pub fn prefetch(ctx: &Context) {
    let l = loader_from(ctx);
    let ctx = ctx.clone();
    tokio::spawn(async move {
        let _ = l.load(&ctx).await;
    });
}

fn cache_file_path() -> PathBuf {
    ruagent_support::paths::get_cache_dir().join(CATALOG_CACHE_FILE_NAME)
}

/// Go `loadFromDisk`: missing or malformed caches read as empty.
pub fn load_from_disk(path: &Path) -> CachedCatalog {
    std::fs::read(path)
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

/// Go `saveToDisk`: best effort, 0600.
pub fn save_to_disk(path: &Path, catalog: &Catalog, etag: &str) {
    let data = match serde_json::to_vec(&CachedCatalog {
        catalog: Some(catalog.clone()),
        etag: etag.into(),
    }) {
        Ok(d) => d,
        Err(e) => return tracing::warn!(error = %e, "Failed to marshal MCP catalog cache"),
    };
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            return tracing::warn!(error = %e, "Failed to create MCP catalog cache directory");
        }
    }
    if let Err(e) = ruagent_support::atomicfile::write(path, data.as_slice(), 0o600) {
        tracing::warn!(error = %e, "Failed to write MCP catalog cache file");
    }
}

/// Go `fetchAndCache`.
pub async fn fetch_and_cache(ctx: &Context) -> Result<Option<Catalog>, String> {
    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    fetch_and_cache_from(ctx, &client, CATALOG_JSON_URL, &cache_file_path()).await
}

/// [`fetch_and_cache`] with an explicit client, URL and cache file. A 304
/// without a cache yields `Ok(None)`, as Go's nil catalog.
pub async fn fetch_and_cache_from(
    ctx: &Context,
    client: &reqwest::Client,
    url: &str,
    cache_file: &Path,
) -> Result<Option<Catalog>, String> {
    let cached = load_from_disk(cache_file);
    match fetch_from_network(ctx, client, url, &cached.etag).await {
        Err(e) => {
            tracing::debug!(error = %e, "Failed to fetch MCP catalog from network, using cache");
            match cached.catalog {
                Some(c) => Ok(Some(c)),
                None => Err(format!("fetching MCP catalog: {e} (no cached copy available)")),
            }
        }
        Ok(None) => Ok(cached.catalog),
        Ok(Some((c, etag))) => {
            save_to_disk(cache_file, &c, &etag);
            Ok(Some(c))
        }
    }
}

/// Go `fetchFromNetwork`: `Ok(None)` on 304 Not Modified.
async fn fetch_from_network(
    ctx: &Context,
    client: &reqwest::Client,
    url: &str,
    etag: &str,
) -> Result<Option<(Catalog, String)>, String> {
    let mut req = client.get(url).timeout(FETCH_TIMEOUT);
    if !etag.is_empty() {
        req = req.header("If-None-Match", etag);
    }
    let resp = tokio::select! {
        r = req.send() => r.map_err(|e| e.to_string())?,
        _ = ctx.cancelled() => return Err("context canceled".into()),
    };
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    if status != reqwest::StatusCode::OK {
        return Err(format!("unexpected status fetching MCP catalog: {status}"));
    }
    let new_etag = resp
        .headers()
        .get("ETag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = resp.bytes().await.map_err(|e| e.to_string())?;
    let top: TopLevel = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(Some((top.catalog, new_etag)))
}

#[cfg(test)]
mod tests;
