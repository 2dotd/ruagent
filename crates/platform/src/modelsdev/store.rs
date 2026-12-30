//! Port of docker-agent `pkg/modelsdev/store.go`: lazy cache → fetch →
//! fallback catalogue loading, `Refresh`, `Fetch` and model lookup.
//!
//! Deviations:
//! - Lookups stay synchronous (Go's are too; existing modelinfo/provider call
//!   sites rely on it). The default fetcher therefore runs the async HTTP GET
//!   on a short-lived runtime on another thread, so it also works when the
//!   caller is inside a Tokio runtime.
//! - `all_models` hands out borrows, so its flat view is memoized on first
//!   use; [`Store::get_database`] always reflects the current catalogue.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use ruagent_core::Context;

use super::types::{CachedData, Database, Model as CatalogModel, Provider};
use super::{canonical_provider_id, date_pattern, id_string, new_id, Id, Limit, Modalities, Model};

/// Go `APIHost`: sandbox callers allowlist it for the catalogue fetch.
pub const API_HOST: &str = "models.dev";
/// Go `ModelsDevAPIURL`.
pub const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
/// Go `CacheFileName`.
pub const CACHE_FILE_NAME: &str = "models_dev.json";
const REFRESH_INTERVAL_HOURS: i64 = 24;
const FETCH_TIMEOUT: StdDuration = StdDuration::from_secs(30);

/// Go `fetcher`: `Ok((None, etag))` is a 304 Not Modified.
pub type Fetcher = Arc<dyn Fn(&str) -> Result<(Option<Database>, String), String> + Send + Sync>;
/// Go `WithFallback`: evaluated lazily and never memoized as authoritative.
pub type Fallback = Arc<dyn Fn() -> Option<Database> + Send + Sync>;
/// Go `WithKnownProvider`.
pub type KnownProvider = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Go `storeOptions` (`WithCache`, `WithFetcher`, `WithFallback`,
/// `WithKnownProvider`).
#[derive(Default, Clone)]
pub struct StoreOptions {
    pub cache_file: Option<PathBuf>,
    pub fetcher: Option<Fetcher>,
    pub fallback: Option<Fallback>,
    pub known_provider: Option<KnownProvider>,
}

#[derive(Default)]
struct StoreState {
    /// Authoritative catalogue from the fetch-eligible load path.
    db: Option<Arc<Database>>,
    /// Cache-only snapshot for fetch-disallowed lookups; never promoted.
    cache_db: Option<Arc<Database>>,
}

struct StoreInner {
    cache_file: Option<PathBuf>,
    fetcher: Fetcher,
    fallback: Option<Fallback>,
    known_provider: Option<KnownProvider>,
    refresh: Mutex<()>,
    state: Mutex<StoreState>,
    flat: OnceLock<Vec<(String, String, Model)>>,
}

/// Go `Store`. Clones share the loaded catalogue.
#[derive(Clone)]
pub struct Store {
    inner: Arc<StoreInner>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let loaded = self.state().db.is_some();
        f.debug_struct("Store")
            .field("cache_file", &self.inner.cache_file)
            .field("loaded", &loaded)
            .finish()
    }
}

impl std::fmt::Display for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let models = self
            .state()
            .db
            .as_ref()
            .map_or(0, |db| db.providers.values().map(|p| p.models.len()).sum());
        write!(f, "Store({models} models)")
    }
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    /// Empty in-memory store (Go `NewDatabaseStore` with an empty catalogue).
    pub fn new() -> Self {
        new_database_store(&Database::default())
    }

    /// Adds one model to an in-memory store (test/config builder).
    pub fn with_model(self, id: Id, model: Model) -> Self {
        let mut db = self.state().db.as_deref().cloned().unwrap_or_default();
        db.providers
            .entry(id.provider)
            .or_default()
            .models
            .insert(id.model, to_catalog_model(model));
        Store {
            inner: Arc::new(StoreInner {
                cache_file: self.inner.cache_file.clone(),
                fetcher: self.inner.fetcher.clone(),
                fallback: self.inner.fallback.clone(),
                known_provider: self.inner.known_provider.clone(),
                refresh: Mutex::new(()),
                state: Mutex::new(StoreState {
                    db: Some(Arc::new(db)),
                    cache_db: None,
                }),
                flat: OnceLock::new(),
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Go `GetDatabase`.
    pub fn get_database(&self) -> Result<Arc<Database>, String> {
        Ok(self.load(true))
    }

    /// Go `getDatabase`.
    fn load(&self, allow_fetch: bool) -> Arc<Database> {
        let mut state = self.state();
        if let Some(db) = &state.db {
            return db.clone();
        }
        let inner = &self.inner;
        if !allow_fetch {
            if state.cache_db.is_none() {
                let (db, _) = load_database(
                    inner.cache_file.as_deref(),
                    false,
                    &inner.fetcher,
                    inner.fallback.as_ref(),
                );
                state.cache_db = Some(db);
            }
            return state.cache_db.clone().unwrap_or_default();
        }
        let (db, authoritative) = load_database(
            inner.cache_file.as_deref(),
            true,
            &inner.fetcher,
            inner.fallback.as_ref(),
        );
        // The fallback snapshot is not pinned so a later lookup retries.
        if authoritative {
            state.db = Some(db.clone());
        }
        db
    }

    fn allow_fetch(&self, provider: &str) -> bool {
        self.inner
            .known_provider
            .as_ref()
            .is_none_or(|known| known(provider))
    }

    /// Go `Refresh`: forced fetch (ETag still sent); replaces the in-memory
    /// and on-disk catalogue.
    pub fn refresh(&self) -> Result<(), String> {
        let Some(cache_file) = self.inner.cache_file.as_deref() else {
            return Err("models.dev catalog refresh is unavailable for an in-memory store".into());
        };
        let _serial = self.inner.refresh.lock().unwrap_or_else(|e| e.into_inner());
        let cached = load_from_cache(cache_file).ok();
        let etag = cached.as_ref().map_or("", |c| c.etag.as_str());
        let (db, new_etag) = (self.inner.fetcher)(etag)
            .map_err(|e| format!("failed to refresh models.dev catalog: {e}"))?;
        let (db, new_etag) = match db {
            Some(db) => (db, new_etag),
            None => {
                let cached = cached.ok_or_else(|| {
                    "models.dev returned not modified without a cached catalog".to_string()
                })?;
                (cached.database, cached.etag)
            }
        };
        let mut state = self.state();
        if let Err(error) = save_to_cache(cache_file, &db, &new_etag) {
            tracing::warn!(%error, "Failed to save refreshed catalog to cache");
        }
        state.db = Some(Arc::new(db));
        state.cache_db = None;
        Ok(())
    }

    /// Go `getProvider`.
    fn get_provider(&self, provider_id: &str) -> Result<(Arc<Database>, String), String> {
        let db = self.load(self.allow_fetch(provider_id));
        if db.providers.contains_key(provider_id) {
            return Ok((db, provider_id.to_owned()));
        }
        let canonical = canonical_provider_id(provider_id);
        if db.providers.contains_key(canonical) {
            return Ok((db, canonical.to_owned()));
        }
        Err(format!("provider {provider_id:?} not found"))
    }

    /// Go `GetModel`: an owned copy carrying the catalogue cost fixes.
    pub fn get_model(&self, id: &Id) -> Result<Model, String> {
        if id.provider.is_empty() || id.model.is_empty() {
            return Err(format!("invalid model ID: {:?}", id_string(id)));
        }
        let db = self.load(self.allow_fetch(&id.provider));
        let provider = db.providers.get(&id.provider);
        let mut exists = provider.is_some();
        if let Some(model) = lookup_model(provider, id) {
            return Ok(with_fast_pricing(model, &db, id));
        }

        if id.provider == "google" {
            if let Some((base, _)) = id.model.split_once('@').filter(|(b, _)| !b.is_empty()) {
                let vertex = db.providers.get("google-vertex");
                // Exact regional Vertex entry first to keep regional pricing.
                for (prov, cand) in [
                    (vertex, new_id("google-vertex", &id.model)),
                    (provider, new_id("google", base)),
                    (vertex, new_id("google-vertex", base)),
                ] {
                    if let Some(model) = lookup_model(prov, &cand) {
                        return Ok(with_fast_pricing(model, &db, &cand));
                    }
                }
            }
        }

        let canonical = canonical_provider_id(&id.provider);
        if canonical != id.provider {
            let aliased = db.providers.get(canonical);
            exists = exists || aliased.is_some();
            if let Some(model) = lookup_model(aliased, &new_id(canonical, &id.model)) {
                return Ok(model);
            }
        }

        if !exists {
            return Err(format!("provider {:?} not found", id.provider));
        }
        Err(format!(
            "model {:?} not found in provider {:?}",
            id.model, id.provider
        ))
    }

    /// Go `db.Providers` walk (`cmd/root/models.go` collectModels): every
    /// catalogued model as `(provider, model, model)`, sorted.
    pub fn all_models(&self) -> Vec<(&str, &str, &Model)> {
        self.inner
            .flat
            .get_or_init(|| {
                let db = self.load(true);
                let mut out = Vec::new();
                for (provider, entry) in &db.providers {
                    for (model_id, model) in &entry.models {
                        let id = new_id(provider, model_id);
                        out.push((
                            provider.clone(),
                            model_id.clone(),
                            from_catalog_model(&id, model),
                        ));
                    }
                }
                out
            })
            .iter()
            .map(|(p, m, model)| (p.as_str(), m.as_str(), model))
            .collect()
    }

    /// Go `ResolveModelAlias`: an alias "(latest)" model resolves to its
    /// date-pinned sibling with the same base display name. Deviation: Go
    /// returns the first random map match; the smallest ID keeps it stable.
    pub fn resolve_model_alias(&self, provider: &str, model: &str) -> String {
        if provider.is_empty() || model.is_empty() || date_pattern().is_match(model) {
            return model.to_owned();
        }
        let Ok((db, provider_key)) = self.get_provider(provider) else {
            return model.to_owned();
        };
        let entry = &db.providers[&provider_key];
        let Some(alias) = entry.models.get(model) else {
            return model.to_owned();
        };
        if !alias.name.contains("(latest)") {
            return model.to_owned();
        }
        let base = alias.name.strip_suffix(" (latest)").unwrap_or(&alias.name);
        entry
            .models
            .iter()
            .filter(|(id, m)| {
                id.as_str() != model
                    && !m.name.contains("(latest)")
                    && m.name == base
                    && date_pattern().is_match(id)
            })
            .map(|(id, _)| id.as_str())
            .min()
            .unwrap_or(model)
            .to_owned()
    }
}

/// Go `NewStore`: disk-cached store, default cache under the cache dir.
pub fn new_store(options: StoreOptions) -> Result<Store, String> {
    let cache_file = options
        .cache_file
        .unwrap_or_else(|| ruagent_support::paths::get_cache_dir().join(CACHE_FILE_NAME));
    if let Some(parent) = cache_file.parent() {
        create_private_dir(parent).map_err(|e| format!("failed to create cache directory: {e}"))?;
    }
    Ok(Store {
        inner: Arc::new(StoreInner {
            cache_file: Some(cache_file),
            fetcher: options.fetcher.unwrap_or_else(default_fetcher),
            fallback: options.fallback,
            known_provider: options.known_provider,
            refresh: Mutex::new(()),
            state: Mutex::new(StoreState::default()),
            flat: OnceLock::new(),
        }),
    })
}

/// Go `NewDatabaseStore`: memory-only, never fetches or touches disk.
pub fn new_database_store(database: &Database) -> Store {
    Store {
        inner: Arc::new(StoreInner {
            cache_file: None,
            fetcher: default_fetcher(),
            fallback: None,
            known_provider: None,
            refresh: Mutex::new(()),
            state: Mutex::new(StoreState {
                db: Some(Arc::new(database.clone())),
                cache_db: None,
            }),
            flat: OnceLock::new(),
        }),
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn default_fetcher() -> Fetcher {
    Arc::new(|etag: &str| {
        let etag = etag.to_owned();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("failed to fetch from API: {e}"))?
                .block_on(fetch_from_api(&Context::background(), &etag))
        })
        .join()
        .map_err(|_| "models.dev fetch panicked".to_string())?
    })
}

/// Go `Fetch`: the live catalogue, bypassing cache and snapshot; failures
/// are returned, never degraded.
pub async fn fetch(ctx: &Context) -> Result<Database, String> {
    match fetch_from_api(ctx, "").await? {
        (Some(db), _) => Ok(db),
        (None, _) => Err("models.dev fetch returned no data".into()),
    }
}

/// Go `fetchFromAPI`: conditional GET through the Desktop-aware transport.
pub async fn fetch_from_api(
    ctx: &Context,
    etag: &str,
) -> Result<(Option<Database>, String), String> {
    use crate::httpclient::desktop_transport::ReqwestTransport;

    let mut req = reqwest::Request::new(
        reqwest::Method::GET,
        MODELS_DEV_API_URL
            .parse()
            .map_err(|e| format!("failed to create request: {e}"))?,
    );
    *req.timeout_mut() = Some(FETCH_TIMEOUT);
    if !etag.is_empty() {
        let value = reqwest::header::HeaderValue::from_str(etag)
            .map_err(|e| format!("failed to create request: {e}"))?;
        req.headers_mut()
            .insert(reqwest::header::IF_NONE_MATCH, value);
    }
    let transport = crate::desktop::transport::new_with_direct_transport(
        ctx,
        Arc::new(ReqwestTransport::with_environment_proxy()),
    )
    .await;
    let resp = transport
        .round_trip(ctx, req)
        .await
        .map_err(|e| format!("failed to fetch from API: {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        tracing::debug!("models.dev data not modified (304)");
        return Ok((None, etag.to_owned()));
    }
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!("API returned status {}", resp.status().as_u16()));
    }
    let new_etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read response body: {e}"))?;
    let providers =
        serde_json::from_slice(&body).map_err(|e| format!("failed to decode response: {e}"))?;
    Ok((Some(Database { providers }), new_etag))
}

/// Go `loadDatabase`: `(db, authoritative)`; authoritative means it came
/// from the cache or a live fetch rather than the fallback.
fn load_database(
    cache_file: Option<&Path>,
    allow_fetch: bool,
    fetcher: &Fetcher,
    fallback: Option<&Fallback>,
) -> (Arc<Database>, bool) {
    let cached = cache_file.and_then(|path| load_from_cache(path).ok());
    if let Some(c) = &cached {
        let fresh = Utc::now().signed_duration_since(c.last_refresh)
            < Duration::hours(REFRESH_INTERVAL_HOURS);
        if !allow_fetch || fresh {
            return (Arc::new(c.database.clone()), true);
        }
    }
    if !allow_fetch {
        return (fallback_database(fallback), false);
    }

    let etag = cached.as_ref().map_or("", |c| c.etag.as_str());
    match fetcher(etag) {
        Err(error) => match cached {
            Some(c) => {
                tracing::debug!(%error, "API fetch failed, using stale cache");
                (Arc::new(c.database), true)
            }
            None => {
                tracing::debug!(%error, "API fetch failed and no cache available, using fallback catalog");
                (fallback_database(fallback), false)
            }
        },
        Ok((None, _)) if cached.is_some() => {
            let c = cached.expect("checked above");
            if let Some(path) = cache_file {
                if let Err(error) = save_to_cache(path, &c.database, &c.etag) {
                    tracing::warn!(%error, "Failed to update cache timestamp");
                }
            }
            (Arc::new(c.database), true)
        }
        // Go saves the nil database here and returns it; an empty catalogue
        // is the closest non-nil equivalent.
        Ok((database, new_etag)) => {
            let database = database.unwrap_or_default();
            if let Some(path) = cache_file {
                if let Err(error) = save_to_cache(path, &database, &new_etag) {
                    tracing::warn!(%error, "Failed to save to cache");
                }
            }
            (Arc::new(database), true)
        }
    }
}

/// Go `fallbackDatabase`.
fn fallback_database(fallback: Option<&Fallback>) -> Arc<Database> {
    Arc::new(fallback.and_then(|load| load()).unwrap_or_default())
}

/// Go `loadFromCache`.
fn load_from_cache(path: &Path) -> Result<CachedData, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("failed to read cache file: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("failed to decode cached data: {e}"))
}

/// Go `saveToCache`: pretty JSON written atomically with 0600 perms.
fn save_to_cache(path: &Path, database: &Database, etag: &str) -> Result<(), String> {
    let cached = CachedData {
        database: database.clone(),
        last_refresh: Utc::now(),
        etag: etag.to_owned(),
    };
    let data = serde_json::to_vec_pretty(&cached)
        .map_err(|e| format!("failed to marshal cached data: {e}"))?;
    ruagent_support::atomicfile::write(path, &data[..], 0o600)
        .map_err(|e| format!("failed to write cache file: {e}"))
}

/// Go `lookupModel`.
fn lookup_model(provider: Option<&Provider>, id: &Id) -> Option<Model> {
    let models = &provider?.models;
    let mut model = models.get(&id.model);
    if model.is_none() && id.provider == "amazon-bedrock" {
        // Cross-region inference profile prefixes are absent from the catalogue.
        if let Some((prefix, rest)) = id.model.split_once('.') {
            if matches!(prefix, "us" | "eu" | "apac" | "global") {
                model = models.get(rest);
            }
        }
    }
    if model.is_none() && id.provider == "ovhcloud" {
        model = models.get(&id.model.to_lowercase());
    }
    model.map(|m| from_catalog_model(id, m))
}

fn with_fast_pricing(mut model: Model, db: &Database, id: &Id) -> Model {
    model.cost = model
        .cost
        .map(|cost| cost.with_fast_pricing(db, id).into_owned());
    model
}

fn from_catalog_model(id: &Id, model: &CatalogModel) -> Model {
    Model {
        id: id.model.clone(),
        name: model.name.clone(),
        family: model.family.clone(),
        cost: model.cost.as_ref().map(|c| c.for_model(id).into_owned()),
        reasoning: model.reasoning,
        tool_call: model.tool_call,
        limit: Limit {
            context: model.limit.context,
            output: model.limit.output,
        },
        modalities: Modalities {
            input: model.modalities.input.clone(),
            output: model.modalities.output.clone(),
        },
    }
}

fn to_catalog_model(model: Model) -> CatalogModel {
    CatalogModel {
        name: model.name,
        family: model.family,
        cost: model.cost,
        limit: super::types::Limit {
            context: model.limit.context,
            output: model.limit.output,
        },
        modalities: super::types::Modalities {
            input: model.modalities.input,
            output: model.modalities.output,
        },
        reasoning: model.reasoning,
        tool_call: model.tool_call,
        ..Default::default()
    }
}
