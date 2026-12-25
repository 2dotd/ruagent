//! Port of `pkg/config/ocisource`: loads agent configs from OCI artifacts.
//! The registry is the source of truth; the local content store is a cache
//! and offline fallback.
//!
//! The content store and registry pull sit behind [`ContentStore`] and
//! [`Puller`]; by default they are `ruagent_platform_ext::{content, remote}`.
//! [`set_default_backend`] / [`OciSource::with_backend`] replace them (tests,
//! embedders). `pkg/protect` is not ported yet: [`VerificationKey`] is a seam.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_platform_ext::{content, remote};
use ruagent_support::memoize::Memoizer;
use tracing::{debug, warn};

use super::source::Source;
use crate::error::{Error, Result};
use crate::name;

/// Go `content.ArtifactMetadata` (the fields ocisource reads).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtifactMetadata {
    pub reference: String,
    pub digest: String,
    pub annotations: BTreeMap<String, String>,
}

/// Errors of the content store that callers distinguish.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StoreError {
    /// Go `content.ErrStoreCorrupted`.
    #[error("local artifact store corrupted")]
    Corrupted,
    /// Go `configsize.ErrTooLarge` from an oversized layer.
    #[error("{0}")]
    TooLarge(String),
    #[error("{0}")]
    Other(String),
}

/// The subset of Go `*content.Store` ocisource needs.
pub trait ContentStore: Send + Sync {
    fn get_artifact(&self, key: &str) -> std::result::Result<String, StoreError>;
    fn get_artifact_metadata(&self, key: &str) -> std::result::Result<ArtifactMetadata, StoreError>;
}

/// Go `remote.Pull` (checks the remote digest, downloads when changed).
#[async_trait]
pub trait Puller: Send + Sync {
    async fn pull(&self, ctx: &Context, reference: &str, force: bool) -> std::result::Result<String, String>;
}

/// Go `protect.Key` as used for verification.
pub trait VerificationKey: Send + Sync {
    /// Distinguishes keys (and private/public halves) in the read cache.
    fn identity(&self) -> String;
    /// Go `VerifyAnnotations` followed by `CheckSubject(reference)`.
    fn verify(
        &self,
        annotations: &BTreeMap<String, String>,
        data: &[u8],
        reference: &str,
    ) -> std::result::Result<(), String>;
}

type StoreFactory = Arc<dyn Fn() -> std::result::Result<Arc<dyn ContentStore>, String> + Send + Sync>;

#[derive(Clone)]
struct Backend {
    store: StoreFactory,
    puller: Arc<dyn Puller>,
}

fn backend() -> &'static RwLock<Option<Backend>> {
    static B: OnceLock<RwLock<Option<Backend>>> = OnceLock::new();
    B.get_or_init(|| RwLock::new(None))
}

/// Installs the content store factory (Go `content.NewStore`) and puller
/// (Go `remote.Pull`) used by sources built with [`new`].
pub fn set_default_backend(
    store: impl Fn() -> std::result::Result<Arc<dyn ContentStore>, String> + Send + Sync + 'static,
    puller: Arc<dyn Puller>,
) {
    *backend().write().unwrap() = Some(Backend {
        store: Arc::new(store),
        puller,
    });
}

/// Go `ociReadMemoizer`: successful registry-validated reads are cached for a
/// minute, keyed by fully-qualified reference (+ key identity).
fn default_memoizer() -> Arc<Memoizer<Vec<u8>>> {
    static M: OnceLock<Arc<Memoizer<Vec<u8>>>> = OnceLock::new();
    M.get_or_init(|| Arc::new(Memoizer::new(Some(Duration::from_secs(60)))))
        .clone()
}

impl ContentStore for content::Store {
    fn get_artifact(&self, key: &str) -> std::result::Result<String, StoreError> {
        content::Store::get_artifact(self, key).map_err(store_error)
    }
    fn get_artifact_metadata(&self, key: &str) -> std::result::Result<ArtifactMetadata, StoreError> {
        content::Store::get_artifact_metadata(self, key)
            .map(|m| ArtifactMetadata {
                reference: m.reference,
                digest: m.digest,
                annotations: m.annotations,
            })
            .map_err(store_error)
    }
}

fn store_error(e: content::ContentError) -> StoreError {
    match e {
        content::ContentError::StoreCorrupted => StoreError::Corrupted,
        content::ContentError::TooLarge(m) => StoreError::TooLarge(m),
        other => StoreError::Other(other.to_string()),
    }
}

/// Go `remote.Pull` with default options (default store, Docker keychain).
pub struct RemotePuller;

#[async_trait]
impl Puller for RemotePuller {
    async fn pull(&self, ctx: &Context, reference: &str, force: bool) -> std::result::Result<String, String> {
        remote::pull(ctx, reference, force, &remote::Options::default()).await
    }
}

/// Go `remote.FullyQualifiedReference`.
pub fn fully_qualified_reference(r: &str) -> Result<String> {
    name::parse_reference(r)
        .map(|r| r.name())
        .map_err(|e| Error::msg(format!("parsing registry reference {r}: {e}")))
}

/// Go `remote.IsDigestReference`.
pub fn is_digest_reference(r: &str) -> bool {
    name::parse_reference(r).is_ok_and(|r| r.is_digest())
}

/// Go `ociSource`.
pub struct OciSource {
    reference: String,
    verify_key: Option<Arc<dyn VerificationKey>>,
    store: Option<StoreFactory>,
    puller: Option<Arc<dyn Puller>>,
    memoizer: Arc<Memoizer<Vec<u8>>>,
}

/// Go `ocisource.Option` (`WithVerificationKey`) as builder methods.
impl OciSource {
    /// Go `WithVerificationKey`: verify the artifact protection on every read;
    /// unprotected or tampered artifacts fail to load.
    pub fn with_verification_key(mut self, key: Arc<dyn VerificationKey>) -> Self {
        self.verify_key = Some(key);
        self
    }

    /// Overrides the backend for this source (tests, embedders).
    pub fn with_backend(mut self, store: Arc<dyn ContentStore>, puller: Arc<dyn Puller>) -> Self {
        self.store = Some(Arc::new(move || Ok(store.clone())));
        self.puller = Some(puller);
        self
    }

    /// Uses a private read cache instead of the process-wide one.
    pub fn with_memoizer(mut self, m: Arc<Memoizer<Vec<u8>>>) -> Self {
        self.memoizer = m;
        self
    }

    fn resolve_backend(&self) -> Result<(Arc<dyn ContentStore>, Arc<dyn Puller>)> {
        let global = backend().read().unwrap().clone();
        let store_factory = self
            .store
            .clone()
            .or_else(|| global.as_ref().map(|b| b.store.clone()));
        let puller = self.puller.clone().or_else(|| global.map(|b| b.puller));
        match (store_factory, puller) {
            (Some(f), Some(p)) => {
                let store = f().map_err(|e| Error::msg(format!("failed to create content store: {e}")))?;
                Ok((store, p))
            }
            (store, puller) => {
                let store = match store {
                    Some(f) => f(),
                    None => content::Store::new()
                        .map(|s| Arc::new(s) as Arc<dyn ContentStore>)
                        .map_err(|e| e.to_string()),
                }
                .map_err(|e| Error::msg(format!("failed to create content store: {e}")))?;
                Ok((store, puller.unwrap_or_else(|| Arc::new(RemotePuller))))
            }
        }
    }

    /// Go `read`; `Ok((data, true))` is a degraded read served from the local
    /// store because the registry was unreachable.
    async fn read_uncached(&self, ctx: &Context) -> Result<(Vec<u8>, bool)> {
        let (store, puller) = self.resolve_backend()?;
        let store_key = fully_qualified_reference(&self.reference)
            .map_err(|e| e.wrap(format!("normalizing OCI reference {}", self.reference)))?;

        // Digest references are immutable: a local copy needs no network.
        if is_digest_reference(&self.reference) {
            if let Ok(data) = self.load_artifact(&*store, &store_key) {
                debug!(r#ref = %self.reference, "Serving digest-pinned OCI artifact from cache");
                return Ok((data, false));
            }
        }

        let has_local = store.get_artifact_metadata(&store_key).is_ok();
        let mut degraded = false;
        if let Err(e) = puller.pull(ctx, &self.reference, false).await {
            if !has_local {
                return Err(Error::msg(format!(
                    "failed to pull OCI image {}: {e}",
                    self.reference
                )));
            }
            debug!(r#ref = %self.reference, error = %e, "Failed to check for OCI reference updates, using cached version");
            degraded = true;
        }

        match self.load_artifact(&*store, &store_key) {
            Ok(data) => return Ok((data, degraded)),
            Err(LoadError::Store(StoreError::Corrupted)) => {}
            Err(e) => return Err(e.into_error(&self.reference)),
        }

        warn!(r#ref = %self.reference, "Local OCI store corrupted, forcing re-pull");
        if let Err(e) = puller.pull(ctx, &self.reference, true).await {
            return Err(Error::msg(format!(
                "failed to force re-pull OCI image {}: {e}",
                self.reference
            )));
        }
        self.load_artifact(&*store, &store_key)
            .map(|d| (d, false))
            .map_err(|e| e.into_error(&self.reference))
    }

    /// Go `loadArtifact`: reads the YAML and, with a key, verifies it.
    fn load_artifact(&self, store: &dyn ContentStore, key: &str) -> std::result::Result<Vec<u8>, LoadError> {
        let data = store.get_artifact(key).map_err(LoadError::Store)?.into_bytes();
        let Some(k) = &self.verify_key else {
            return Ok(data);
        };
        let meta = store.get_artifact_metadata(key).map_err(LoadError::Store)?;
        // Also rejects a validly signed copy published at another reference.
        k.verify(&meta.annotations, &data, &self.reference)
            .map_err(LoadError::Verify)?;
        Ok(data)
    }
}

enum LoadError {
    Store(StoreError),
    Verify(String),
}

impl LoadError {
    fn into_error(self, reference: &str) -> Error {
        match self {
            LoadError::Store(StoreError::TooLarge(m)) => Error::TooLarge(format!(
                "failed to load agent from OCI source {reference}: {m}"
            )),
            LoadError::Store(e) => Error::msg(format!(
                "failed to load agent from OCI source {reference}: {e}"
            )),
            LoadError::Verify(e) => Error::msg(format!(
                "failed to load agent from OCI source {reference}: verifying {reference}: {e}"
            )),
        }
    }
}

/// Go `ocisource.New`.
pub fn new(reference: impl Into<String>) -> OciSource {
    OciSource {
        reference: reference.into(),
        verify_key: None,
        store: None,
        puller: None,
        memoizer: default_memoizer(),
    }
}

/// Carries a degraded (served-from-local-store) read out of the memoized
/// closure as an error so it is not cached (Go `degradedReadError`).
enum ReadOutcome {
    Degraded(Vec<u8>),
    Failed(Error),
}

#[async_trait]
impl Source for OciSource {
    fn name(&self) -> String {
        self.reference.clone()
    }

    fn parent_dir(&self) -> String {
        String::new()
    }

    /// Concurrent readers of one reference share a single in-flight read;
    /// failed and degraded reads are never cached.
    async fn read(&self, ctx: &Context) -> Result<Vec<u8>> {
        // Registry host is part of the key: different registries are
        // different trust boundaries. So is the key identity.
        let mut cache_key = fully_qualified_reference(&self.reference)
            .map_err(|e| e.wrap(format!("normalizing OCI reference {}", self.reference)))?;
        if let Some(k) = &self.verify_key {
            cache_key = format!("{cache_key}#{}", k.identity());
        }
        let res = self
            .memoizer
            .memoize(&cache_key, || async {
                match self.read_uncached(ctx).await {
                    Ok((data, false)) => Ok(data),
                    Ok((data, true)) => Err(ReadOutcome::Degraded(data)),
                    Err(e) => Err(ReadOutcome::Failed(e)),
                }
            })
            .await;
        match res {
            Ok(data) => Ok(data),
            Err(ReadOutcome::Degraded(data)) => Ok(data),
            Err(ReadOutcome::Failed(e)) => Err(e),
        }
    }
}

#[cfg(test)]
#[path = "ocisource_tests.rs"]
mod tests;
