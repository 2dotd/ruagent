//! A minimal OCI distribution client (the parts of go-containerregistry
//! `remote`/`transport`/`authn` that `pkg/remote` uses): manifest HEAD/GET,
//! blob GET, blob upload and manifest PUT, with Basic and Bearer-token
//! challenges and a Docker-config keychain.
//!
//! Transient failures are retried like go-containerregistry's default
//! transport: 3 attempts, backoff 1s x3 (no jitter), on 408/429/5xx
//! gateway statuses and connect/timeout errors.
//!
//! Deviations: no `/v2/` ping (auth is negotiated on the first 401), no
//! cross-repo mounts or chunked uploads, no platform index resolution (no
//! docker-agent caller sets a platform).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use ruagent_core::Context;
use serde::Deserialize;

use super::name::Reference;
use crate::content::image::{sha256_digest, Image, Layer, Manifest};

/// go-containerregistry `defaultRetryBackoff` (Duration 1s, Factor 3,
/// Steps 3; Go's 10% jitter is dropped).
pub const DEFAULT_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_secs(1);
const RETRY_FACTOR: u32 = 3;
const RETRY_STEPS: u32 = 3;
/// go-containerregistry `defaultRetryStatusCodes`.
const RETRY_STATUS_CODES: [u16; 6] = [408, 429, 500, 502, 503, 504];

pub const ACCEPT_MANIFESTS: &str = "application/vnd.oci.image.manifest.v1+json,application/vnd.docker.distribution.manifest.v2+json,application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json";

/// Go `transport.Error`: a registry response with a non-success status.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{method} {url}: unexpected status code {status}: {body}")]
pub struct TransportError {
    pub method: String,
    pub url: String,
    pub status: u16,
    pub body: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("{0}")]
    Other(String),
}

impl From<reqwest::Error> for RegistryError {
    fn from(e: reqwest::Error) -> Self {
        RegistryError::Other(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, RegistryError>;

/// Go `authn.Authenticator` (resolved credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    Anonymous,
    Basic {
        username: String,
        password: String,
    },
    /// A pre-issued registry token.
    Bearer(String),
}

/// Go `authn.Keychain`.
pub trait Keychain: Send + Sync {
    fn resolve(&self, r: &Reference) -> Auth;
}

/// Go `authn.DefaultKeychain`: `$DOCKER_CONFIG/config.json` (or
/// `~/.docker/config.json`) `auths`, then `credHelpers`/`credsStore`.
pub struct DockerConfigKeychain;

#[derive(Deserialize, Default)]
struct DockerConfig {
    #[serde(default)]
    auths: BTreeMap<String, AuthEntry>,
    #[serde(default, rename = "credHelpers")]
    cred_helpers: BTreeMap<String, String>,
    #[serde(default, rename = "credsStore")]
    creds_store: String,
}

#[derive(Deserialize, Default)]
struct AuthEntry {
    #[serde(default)]
    auth: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default, rename = "identitytoken")]
    identity_token: String,
}

fn docker_config_path() -> std::path::PathBuf {
    match std::env::var_os("DOCKER_CONFIG") {
        Some(d) => std::path::PathBuf::from(d).join("config.json"),
        None => ruagent_support::paths::get_home_dir()
            .join(".docker")
            .join("config.json"),
    }
}

fn helper_get(helper: &str, server: &str) -> Option<Auth> {
    use std::io::Write;
    let mut child = std::process::Command::new(format!("docker-credential-{helper}"))
        .arg("get")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(server.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    #[derive(Deserialize)]
    struct Cred {
        #[serde(rename = "Username")]
        username: String,
        #[serde(rename = "Secret")]
        secret: String,
    }
    let c: Cred = serde_json::from_slice(&out.stdout).ok()?;
    Some(if c.username == "<token>" {
        Auth::Bearer(c.secret)
    } else {
        Auth::Basic {
            username: c.username,
            password: c.secret,
        }
    })
}

impl DockerConfigKeychain {
    fn resolve_in(cfg: &DockerConfig, key: &str) -> Auth {
        if let Some(h) = cfg.cred_helpers.get(key) {
            if let Some(a) = helper_get(h, key) {
                return a;
            }
        }
        let entry = cfg.auths.get(key).or_else(|| {
            cfg.auths
                .iter()
                .find(|(k, _)| {
                    k.trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .trim_end_matches('/')
                        == key
                })
                .map(|(_, v)| v)
        });
        if let Some(e) = entry {
            if !e.identity_token.is_empty() {
                return Auth::Bearer(e.identity_token.clone());
            }
            if !e.username.is_empty() {
                return Auth::Basic {
                    username: e.username.clone(),
                    password: e.password.clone(),
                };
            }
            if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(&e.auth) {
                if let Some((u, p)) = String::from_utf8_lossy(&raw).split_once(':') {
                    return Auth::Basic {
                        username: u.into(),
                        password: p.into(),
                    };
                }
            }
        }
        if !cfg.creds_store.is_empty() {
            if let Some(a) = helper_get(&cfg.creds_store, key) {
                return a;
            }
        }
        Auth::Anonymous
    }
}

impl Keychain for DockerConfigKeychain {
    fn resolve(&self, r: &Reference) -> Auth {
        let cfg: DockerConfig = std::fs::read(docker_config_path())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        Self::resolve_in(&cfg, &r.auth_key())
    }
}

/// A fixed keychain (tests, embedders).
pub struct StaticKeychain(pub Auth);
impl Keychain for StaticKeychain {
    fn resolve(&self, _: &Reference) -> Auth {
        self.0.clone()
    }
}

/// A remote manifest: bytes, media type and digest.
#[derive(Debug, Clone)]
pub struct RemoteManifest {
    pub raw: Vec<u8>,
    pub media_type: String,
    pub digest: String,
}

/// One authenticated registry session (Go `remote.Puller`/`Pusher`): the
/// negotiated token is reused across requests.
pub struct Registry {
    http: reqwest::Client,
    auth: Auth,
    token: Mutex<Option<String>>,
    backoff: std::time::Duration,
    /// Requests that reached the registry (observability for tests).
    pub requests: Arc<std::sync::atomic::AtomicUsize>,
}

struct Challenge {
    scheme: String,
    params: BTreeMap<String, String>,
}

fn parse_challenge(h: &str) -> Challenge {
    let (scheme, rest) = h.split_once(' ').unwrap_or((h, ""));
    let mut params = BTreeMap::new();
    for part in rest.split(',') {
        if let Some((k, v)) = part.trim().split_once('=') {
            params.insert(
                k.trim().to_ascii_lowercase(),
                v.trim().trim_matches('"').to_string(),
            );
        }
    }
    Challenge {
        scheme: scheme.to_ascii_lowercase(),
        params,
    }
}

impl Registry {
    pub fn new(http: reqwest::Client, auth: Auth) -> Self {
        Self {
            http,
            auth,
            token: Mutex::new(None),
            backoff: DEFAULT_RETRY_BACKOFF,
            requests: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Initial retry delay (Go `remote.WithRetryBackoff`); tests shrink it.
    pub fn with_backoff(mut self, backoff: std::time::Duration) -> Self {
        self.backoff = backoff;
        self
    }

    /// Go `transport.NewRetry`: resends on transient statuses and errors.
    async fn send_retrying(
        &self,
        ctx: &Context,
        build: &impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response> {
        let mut delay = self.backoff;
        for attempt in 1..=RETRY_STEPS {
            let result = tokio::select! {
                r = self.apply_auth(build()).send() => r,
                _ = ctx.cancelled() => return Err(RegistryError::Other("context canceled".into())),
            };
            let transient = match &result {
                Ok(resp) => RETRY_STATUS_CODES.contains(&resp.status().as_u16()),
                Err(e) => e.is_connect() || e.is_timeout(),
            };
            if result.is_ok() {
                self.count();
            }
            if !transient || attempt == RETRY_STEPS {
                return Ok(result?);
            }
            tracing::warn!(attempt, "retrying transient registry failure");
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = ctx.cancelled() => return Err(RegistryError::Other("context canceled".into())),
            }
            delay *= RETRY_FACTOR;
        }
        unreachable!("the last attempt returns")
    }

    fn base(r: &Reference) -> String {
        format!("{}://{}/v2/{}", r.scheme(), r.registry, r.repository)
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(t) = self.token.lock().unwrap().clone() {
            return req.bearer_auth(t);
        }
        match &self.auth {
            Auth::Anonymous => req,
            Auth::Basic { username, password } => req.basic_auth(username, Some(password)),
            Auth::Bearer(t) => req.bearer_auth(t),
        }
    }

    async fn fetch_token(
        &self,
        ctx: &Context,
        ch: &Challenge,
        r: &Reference,
        actions: &str,
    ) -> Result<bool> {
        let Some(realm) = ch.params.get("realm") else {
            return Ok(false);
        };
        let mut q = vec![(
            "scope".to_string(),
            format!("repository:{}:{actions}", r.repository),
        )];
        if let Some(s) = ch.params.get("service") {
            q.push(("service".into(), s.clone()));
        }
        let mut req = self.http.get(realm).query(&q);
        if let Auth::Basic { username, password } = &self.auth {
            req = req.basic_auth(username, Some(password));
        }
        let resp = send(ctx, req).await?;
        self.count();
        if !resp.status().is_success() {
            return Err(transport_error("GET", realm, resp).await.into());
        }
        #[derive(Deserialize)]
        struct Tok {
            #[serde(default)]
            token: String,
            #[serde(default)]
            access_token: String,
        }
        let t: Tok = resp.json().await?;
        let t = if t.token.is_empty() {
            t.access_token
        } else {
            t.token
        };
        *self.token.lock().unwrap() = Some(t);
        Ok(true)
    }

    fn count(&self) {
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Sends `build()`, answering one Bearer challenge.
    async fn do_request(
        &self,
        ctx: &Context,
        r: &Reference,
        actions: &str,
        build: impl Fn() -> reqwest::RequestBuilder,
    ) -> Result<reqwest::Response> {
        let resp = self.send_retrying(ctx, &build).await?;
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED
            || self.token.lock().unwrap().is_some()
        {
            return Ok(resp);
        }
        let ch = resp
            .headers()
            .get("WWW-Authenticate")
            .and_then(|v| v.to_str().ok())
            .map(parse_challenge);
        match ch {
            Some(ch) if ch.scheme == "bearer" && self.fetch_token(ctx, &ch, r, actions).await? => {
                self.send_retrying(ctx, &build).await
            }
            _ => Ok(resp),
        }
    }

    async fn checked(
        &self,
        method: &str,
        url: &str,
        resp: reqwest::Response,
    ) -> Result<reqwest::Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        Err(transport_error(method, url, resp).await.into())
    }

    /// Go `remote.Head`: the manifest digest.
    pub async fn head(&self, ctx: &Context, r: &Reference) -> Result<String> {
        let url = format!("{}/manifests/{}", Self::base(r), r.identifier());
        let resp = self
            .do_request(ctx, r, "pull", || {
                self.http.head(&url).header("Accept", ACCEPT_MANIFESTS)
            })
            .await?;
        let resp = self.checked("HEAD", &url, resp).await?;
        resp.headers()
            .get("Docker-Content-Digest")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| {
                RegistryError::Other("HEAD response missing Docker-Content-Digest".into())
            })
    }

    /// Go `remote.Get`.
    pub async fn get_manifest(&self, ctx: &Context, r: &Reference) -> Result<RemoteManifest> {
        let url = format!("{}/manifests/{}", Self::base(r), r.identifier());
        let resp = self
            .do_request(ctx, r, "pull", || {
                self.http.get(&url).header("Accept", ACCEPT_MANIFESTS)
            })
            .await?;
        let resp = self.checked("GET", &url, resp).await?;
        let media_type = resp
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let header_digest = resp
            .headers()
            .get("Docker-Content-Digest")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let raw = resp.bytes().await?.to_vec();
        let digest = sha256_digest(&raw);
        if let Some(h) = header_digest.filter(|h| h.starts_with("sha256:")) {
            if h != digest {
                return Err(RegistryError::Other(format!(
                    "manifest digest mismatch: header {h}, content {digest}"
                )));
            }
        }
        if r.is_digest() && r.identifier() != digest {
            return Err(RegistryError::Other(format!(
                "manifest digest {digest} does not match requested {}",
                r.identifier()
            )));
        }
        Ok(RemoteManifest {
            raw,
            media_type,
            digest,
        })
    }

    /// Blob by digest, verified.
    pub async fn get_blob(&self, ctx: &Context, r: &Reference, digest: &str) -> Result<Vec<u8>> {
        let url = format!("{}/blobs/{digest}", Self::base(r));
        let resp = self
            .do_request(ctx, r, "pull", || self.http.get(&url))
            .await?;
        let resp = self.checked("GET", &url, resp).await?;
        let data = resp.bytes().await?.to_vec();
        if sha256_digest(&data) != digest {
            return Err(RegistryError::Other(format!(
                "blob {digest}: content digest mismatch"
            )));
        }
        Ok(data)
    }

    /// Go `desc.Image()`: downloads config and layers of a manifest.
    pub async fn image(&self, ctx: &Context, r: &Reference, m: &RemoteManifest) -> Result<Image> {
        let man: Manifest = serde_json::from_slice(&m.raw)
            .map_err(|e| RegistryError::Other(format!("parsing manifest: {e}")))?;
        let config = self.get_blob(ctx, r, &man.config.digest).await?;
        let mut layers = Vec::new();
        for l in &man.layers {
            let blob = self.get_blob(ctx, r, &l.digest).await?;
            let gzip = l.media_type.contains("gzip") || blob.starts_with(&[0x1f, 0x8b]);
            layers.push(Layer {
                media_type: l.media_type.clone(),
                blob,
                gzip,
            });
        }
        Ok(Image {
            media_type: if man.media_type.is_empty() {
                m.media_type.clone()
            } else {
                man.media_type
            },
            config_media_type: man.config.media_type,
            config,
            layers,
            annotations: man.annotations,
            artifact_type: man.artifact_type,
            subject: man.subject,
            raw: Some(m.raw.clone()),
        })
    }

    async fn push_blob(&self, ctx: &Context, r: &Reference, data: &[u8]) -> Result<()> {
        let digest = sha256_digest(data);
        let head_url = format!("{}/blobs/{digest}", Self::base(r));
        let resp = self
            .do_request(ctx, r, "pull,push", || self.http.head(&head_url))
            .await?;
        if resp.status().is_success() {
            return Ok(());
        }
        let start = format!("{}/blobs/uploads/", Self::base(r));
        let resp = self
            .do_request(ctx, r, "pull,push", || self.http.post(&start))
            .await?;
        let resp = self.checked("POST", &start, resp).await?;
        let loc = resp
            .headers()
            .get("Location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| RegistryError::Other("upload response missing Location".into()))?;
        let mut url = reqwest::Url::parse(&start)
            .and_then(|b| b.join(loc))
            .map_err(|e| RegistryError::Other(e.to_string()))?;
        url.query_pairs_mut().append_pair("digest", &digest);
        let body = data.to_vec();
        let resp = self
            .do_request(ctx, r, "pull,push", || {
                self.http
                    .put(url.clone())
                    .header("Content-Type", "application/octet-stream")
                    .body(body.clone())
            })
            .await?;
        self.checked("PUT", url.as_str(), resp).await?;
        Ok(())
    }

    /// Go `crane.Push`: blobs, then the manifest under the reference.
    pub async fn push(&self, ctx: &Context, r: &Reference, img: &Image) -> Result<String> {
        self.push_blob(ctx, r, &img.config).await?;
        for l in &img.layers {
            self.push_blob(ctx, r, &l.blob).await?;
        }
        let raw = img.raw_manifest();
        let url = format!("{}/manifests/{}", Self::base(r), r.identifier());
        let resp = self
            .do_request(ctx, r, "pull,push", || {
                self.http
                    .put(&url)
                    .header("Content-Type", img.media_type.clone())
                    .body(raw.clone())
            })
            .await?;
        self.checked("PUT", &url, resp).await?;
        Ok(sha256_digest(&raw))
    }
}

async fn send(ctx: &Context, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    tokio::select! {
        r = req.send() => Ok(r?),
        _ = ctx.cancelled() => Err(RegistryError::Other("context canceled".into())),
    }
}

async fn transport_error(method: &str, url: &str, resp: reqwest::Response) -> TransportError {
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    TransportError {
        method: method.into(),
        url: url.into(),
        status,
        body: body.chars().take(512).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_config_auths_resolve() {
        let cfg: DockerConfig = serde_json::from_value(serde_json::json!({
            "auths": {
                "https://index.docker.io/v1/": {"auth": base64::engine::general_purpose::STANDARD.encode("hub:pw")},
                "ghcr.io": {"username": "g", "password": "p"},
                "https://quay.io/": {"identitytoken": "tok"},
            }
        }))
        .unwrap();
        assert_eq!(
            DockerConfigKeychain::resolve_in(&cfg, "https://index.docker.io/v1/"),
            Auth::Basic {
                username: "hub".into(),
                password: "pw".into()
            }
        );
        assert_eq!(
            DockerConfigKeychain::resolve_in(&cfg, "ghcr.io"),
            Auth::Basic {
                username: "g".into(),
                password: "p".into()
            }
        );
        assert_eq!(
            DockerConfigKeychain::resolve_in(&cfg, "quay.io"),
            Auth::Bearer("tok".into())
        );
        assert_eq!(
            DockerConfigKeychain::resolve_in(&cfg, "other.io"),
            Auth::Anonymous
        );
    }

    #[test]
    fn challenge_parsing() {
        let c = parse_challenge(
            r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:a:pull""#,
        );
        assert_eq!(c.scheme, "bearer");
        assert_eq!(c.params["realm"], "https://auth.docker.io/token");
        assert_eq!(c.params["service"], "registry.docker.io");
    }
}
