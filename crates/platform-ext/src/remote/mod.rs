//! Port of docker-agent `pkg/remote` (`pull.go`, `push.go`): pulls agent
//! artifacts from an OCI registry into the content store and pushes them
//! back. Every pull starts anonymous and falls back to keychain credentials
//! once when the registry answers 401, 403 or 429.
//!
//! Deviation: Go routes registry calls through `desktop/transport` (Docker
//! Desktop proxy); [`Registry`] talks over a plain `reqwest::Client`, so
//! requests go direct. [`new_transport`] exposes the Desktop-aware
//! transport. Transient errors are retried (see [`registry`]).

pub mod name;
pub mod registry;

use std::sync::Arc;

use ruagent_core::Context;

use crate::content::{self, Image};
pub use name::{parse_reference, Reference};
pub use registry::{
    Auth, DockerConfigKeychain, Keychain, Registry, RegistryError, StaticKeychain, TransportError,
};

/// Go `NewTransport` (deprecated there in favour of `desktop/transport.New`):
/// the Docker Desktop proxy when available, direct connections otherwise.
pub async fn new_transport(
    ctx: &Context,
) -> Arc<dyn ruagent_platform::httpclient::desktop_transport::RoundTripper> {
    ruagent_platform::desktop::transport::new(ctx).await
}

/// Go `FullyQualifiedReference`.
pub fn fully_qualified_reference(r: &str) -> Result<String, String> {
    parse_reference(r)
        .map(|r| r.name())
        .map_err(|e| format!("parsing registry reference {r}: {e}"))
}

/// Go `IsDigestReference`.
pub fn is_digest_reference(r: &str) -> bool {
    parse_reference(r).is_ok_and(|r| r.is_digest())
}

/// Go `crane.Option`s the callers use.
#[derive(Clone)]
pub struct Options {
    /// Content store; `None` opens the default store.
    pub store: Option<content::Store>,
    pub keychain: Arc<dyn Keychain>,
    /// Go `crane.Insecure`: plain HTTP to any registry.
    pub insecure: bool,
    pub http: reqwest::Client,
    /// Go `remote.WithRetryBackoff`: first delay between transient retries.
    pub retry_backoff: std::time::Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            store: None,
            keychain: Arc::new(DockerConfigKeychain),
            insecure: false,
            http: reqwest::Client::new(),
            retry_backoff: registry::DEFAULT_RETRY_BACKOFF,
        }
    }
}

impl Options {
    fn store(&self) -> Result<content::Store, String> {
        match &self.store {
            Some(s) => Ok(s.clone()),
            None => content::Store::new().map_err(|e| format!("creating content store: {e}")),
        }
    }
    fn parse(&self, r: &str) -> Result<Reference, String> {
        let mut p =
            parse_reference(r).map_err(|e| format!("parsing registry reference {r}: {e}"))?;
        p.insecure = self.insecure;
        Ok(p)
    }
}

/// Go `shouldRetryWithCredentials`.
pub fn should_retry_with_credentials(err: &RegistryError) -> bool {
    matches!(err, RegistryError::Transport(t) if matches!(t.status, 401 | 403 | 429))
}

/// Go `hasCagentAnnotation`.
pub fn has_cagent_annotation(a: &std::collections::BTreeMap<String, String>) -> bool {
    a.contains_key("io.docker.agent.version") || a.contains_key("io.docker.cagent.version")
}

/// Go `session`: one registry session, anonymous first.
pub struct Session {
    opts: Options,
    reference: Reference,
    reg: Registry,
    fell_back: bool,
}

impl Session {
    pub fn new(opts: &Options, reference: &Reference) -> Self {
        Self {
            opts: opts.clone(),
            reference: reference.clone(),
            reg: Registry::new(opts.http.clone(), Auth::Anonymous).with_backoff(opts.retry_backoff),
            fell_back: false,
        }
    }

    pub fn fell_back(&self) -> bool {
        self.fell_back
    }

    pub fn registry(&self) -> &Registry {
        &self.reg
    }

    fn retry_with_credentials(&mut self) {
        if self.fell_back {
            return;
        }
        let auth = self.opts.keychain.resolve(&self.reference);
        self.reg =
            Registry::new(self.opts.http.clone(), auth).with_backoff(self.opts.retry_backoff);
        self.fell_back = true;
    }

    /// Go `session.digest`: HEAD, falling back to GET.
    pub async fn digest(&mut self, ctx: &Context) -> Result<String, RegistryError> {
        let r = self.reference.clone();
        match self.reg.head(ctx, &r).await {
            Ok(d) => return Ok(d),
            Err(e) if !self.fell_back && should_retry_with_credentials(&e) => {
                self.retry_with_credentials();
                if let Ok(d) = self.reg.head(ctx, &r).await {
                    return Ok(d);
                }
            }
            Err(_) => {}
        }
        Ok(self.get(ctx).await?.digest)
    }

    async fn get(&mut self, ctx: &Context) -> Result<registry::RemoteManifest, RegistryError> {
        let r = self.reference.clone();
        match self.reg.get_manifest(ctx, &r).await {
            Err(e) if !self.fell_back && should_retry_with_credentials(&e) => {
                self.retry_with_credentials();
                self.reg.get_manifest(ctx, &r).await
            }
            other => other,
        }
    }

    /// Go `session.image`: manifest plus blobs, with the credential
    /// fallback also covering blob downloads.
    pub async fn image(&mut self, ctx: &Context) -> Result<Image, RegistryError> {
        let m = self.get(ctx).await?;
        let r = self.reference.clone();
        match self.reg.image(ctx, &r, &m).await {
            Err(e) if !self.fell_back && should_retry_with_credentials(&e) => {
                self.retry_with_credentials();
                let m = self.get(ctx).await?;
                self.reg.image(ctx, &r, &m).await
            }
            other => other,
        }
    }
}

fn not_pushed_by_us(local_ref: &str, in_store: bool) -> String {
    if in_store {
        format!("artifact {local_ref} found in store wasn't created by `docker agent share push`\nTry to push again with `docker agent share push`")
    } else {
        format!("artifact {local_ref} wasn't created by `docker agent share push`\nTry to push again with `docker agent share push`")
    }
}

/// Go `Pull`: returns the digest stored locally under the fully qualified
/// reference. Unchanged remote digests short-circuit unless `force`.
pub async fn pull(
    ctx: &Context,
    registry_ref: &str,
    force: bool,
    opts: &Options,
) -> Result<String, String> {
    let r = opts.parse(registry_ref)?;
    let local_ref = r.name();
    let mut s = Session::new(opts, &r);
    let remote_digest = s
        .digest(ctx)
        .await
        .map_err(|e| format!("resolving remote digest for {registry_ref}: {e}"))?;
    let store = opts.store()?;
    if !force {
        if let Ok(meta) = store.get_artifact_metadata(&local_ref) {
            if meta.digest == remote_digest {
                if !has_cagent_annotation(&meta.annotations) {
                    return Err(not_pushed_by_us(&local_ref, true));
                }
                return Ok(meta.digest);
            }
        }
    }
    let img = s
        .image(ctx)
        .await
        .map_err(|e| format!("pulling image from registry {registry_ref}: {e}"))?;
    if !has_cagent_annotation(&img.annotations) {
        return Err(not_pushed_by_us(&local_ref, false));
    }
    let stored = store
        .store_artifact(&img, &local_ref)
        .map_err(|e| format!("storing artifact in content store: {e}"))?;
    Ok(stored)
}

/// Go `Push`: loads the artifact from the store, restores its annotations,
/// marks it as an agent artifact and pushes it.
pub async fn push(ctx: &Context, reference: &str, opts: &Options) -> Result<(), String> {
    let store = opts.store()?;
    let key = fully_qualified_reference(reference)?;
    let img = store
        .get_artifact_image(&key)
        .map_err(|e| format!("loading artifact from store: {e}"))?;
    let meta = store
        .get_artifact_metadata(&key)
        .map_err(|e| format!("loading artifact metadata: {e}"))?;
    let mut img = img;
    if !meta.annotations.is_empty() {
        img.media_type = content::image::OCI_MANIFEST_SCHEMA1.into();
        img = img.with_annotations(meta.annotations);
    }
    let img = img.with_artifact_type("application/vnd.docker.agent.config.v1+json");
    let r = opts.parse(reference)?;
    let reg = Registry::new(opts.http.clone(), opts.keychain.resolve(&r))
        .with_backoff(opts.retry_backoff);
    reg.push(ctx, &r, &img)
        .await
        .map_err(|e| format!("pushing image to registry {reference}: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests;
