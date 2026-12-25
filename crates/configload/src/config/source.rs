//! Port of `pkg/config/sources.go`: the `Source` contract and the file, bytes
//! and URL sources. (Module named `source` because `sources` is the Go
//! `pkg/config/sources` sub-package.)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_core::Context;
use ruagent_platform::environment::{
    is_trusted_docker_url, DynProvider, DOCKER_DESKTOP_TOKEN_ENV,
};
use ruagent_support::{configsize, paths};
use sha2::{Digest, Sha256};
use tracing::{debug, warn};
use url::Url;

use super::ssrf::{self, ENCRYPTED_CONFIG_BODY_FIELD, ENCRYPTED_CONFIG_DIGEST_HEADER};
use crate::error::{chain, Error, Result};

/// Go `config.Source`.
#[async_trait]
pub trait Source: Send + Sync {
    fn name(&self) -> String;
    /// Directory relative paths resolve against; empty for non-file sources.
    fn parent_dir(&self) -> String;
    async fn read(&self, ctx: &Context) -> Result<Vec<u8>>;
    /// Go type assertion to [`EncryptedConfigSource`].
    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        None
    }
}

/// Go `EncryptedConfigSource`: the encrypted config captured on the most
/// recent successful read, or "" if none was seen.
pub trait EncryptedConfigSource: Send + Sync {
    fn encrypted_config(&self) -> String;
}

pub type DynSource = Arc<dyn Source>;

/// Go `config.Sources` (sorted for deterministic iteration).
pub type Sources = BTreeMap<String, DynSource>;

/// Go `fileSource`.
#[derive(Debug, Clone)]
pub struct FileSource {
    path: String,
}

/// Go `NewFileSource`.
pub fn new_file_source(path: impl Into<String>) -> DynSource {
    Arc::new(FileSource { path: path.into() })
}

/// Go `filepath.Dir`.
pub(crate) fn dir_of(path: &str) -> String {
    match Path::new(path).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
        _ if Path::new(path).has_root() => path.to_string(),
        _ => ".".to_string(),
    }
}

#[async_trait]
impl Source for FileSource {
    fn name(&self) -> String {
        self.path.clone()
    }

    fn parent_dir(&self) -> String {
        dir_of(&self.path)
    }

    async fn read(&self, _: &Context) -> Result<Vec<u8>> {
        let parent = self.parent_dir();
        let file_name = Path::new(&self.path)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        // cap-std confines the read to the directory like os.OpenRoot, so a
        // symlinked config cannot escape it.
        let dir = cap_std::fs::Dir::open_ambient_dir(&parent, cap_std::ambient_authority())
            .map_err(|e| Error::msg(format!("opening filesystem {parent}: {e}")))?;
        dir.read(&file_name)
            .map_err(|e| Error::msg(format!("reading config file {file_name}: {e}")))
    }
}

/// Go `bytesSource`.
#[derive(Debug, Clone)]
pub struct BytesSource {
    name: String,
    data: Vec<u8>,
}

/// Go `NewBytesSource`.
pub fn new_bytes_source(name: impl Into<String>, data: impl Into<Vec<u8>>) -> DynSource {
    Arc::new(BytesSource {
        name: name.into(),
        data: data.into(),
    })
}

#[async_trait]
impl Source for BytesSource {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn parent_dir(&self) -> String {
        String::new()
    }

    async fn read(&self, _: &Context) -> Result<Vec<u8>> {
        Ok(self.data.clone())
    }
}

/// Go `urlSource`.
pub struct UrlSource {
    url: String,
    env_provider: Option<DynProvider>,
    /// Disables the HTTPS-only and SSRF checks; set only by tests, which serve
    /// plain HTTP on 127.0.0.1.
    unsafe_: bool,
    /// Test override for `getURLCacheDir` so tests need not mutate the
    /// process-global data dir.
    cache_dir: Option<PathBuf>,
    encrypted_config: Arc<Mutex<Option<String>>>,
}

/// Go `NewURLSource`. `env_provider` supplies GITHUB_TOKEN / DOCKER_TOKEN.
pub fn new_url_source(raw_url: impl Into<String>, env_provider: Option<DynProvider>) -> DynSource {
    Arc::new(UrlSource::new(raw_url, env_provider))
}

impl UrlSource {
    pub fn new(raw_url: impl Into<String>, env_provider: Option<DynProvider>) -> Self {
        Self {
            url: raw_url.into(),
            env_provider,
            unsafe_: false,
            cache_dir: None,
            encrypted_config: Arc::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(raw_url: &str, env: Option<DynProvider>, cache_dir: &Path) -> Self {
        let mut s = Self::new(raw_url, env);
        s.unsafe_ = true;
        s.cache_dir = Some(cache_dir.to_path_buf());
        s
    }

    #[cfg(test)]
    pub(crate) fn with_cache_dir(mut self, cache_dir: &Path) -> Self {
        self.cache_dir = Some(cache_dir.to_path_buf());
        self
    }

    pub(crate) fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone().unwrap_or_else(url_cache_dir)
    }

    fn store_encrypted_config(&self, enc: &str, enc_path: &Path) {
        *self.encrypted_config.lock().unwrap() = Some(enc.to_string());
        if let Some(dir) = enc_path.parent() {
            if let Err(e) = create_private_dir(dir) {
                debug!(url = %self.url, error = %e, "Failed to create cache dir for encrypted agent config");
                return;
            }
        }
        if let Err(e) = write_private_file(enc_path, enc.as_bytes()) {
            debug!(url = %self.url, error = %e, "Failed to cache encrypted agent config");
        }
    }

    fn clear_encrypted_config(&self) {
        *self.encrypted_config.lock().unwrap() = None;
    }

    /// Go `adoptCachedEncryptedConfig`.
    fn adopt_cached_encrypted_config(&self, enc_path: &Path, want_digest: &str) -> bool {
        if !is_trusted_docker_url(&self.url) {
            return false;
        }
        let enc = match std::fs::read(enc_path) {
            Ok(d) if !d.is_empty() => String::from_utf8_lossy(&d).into_owned(),
            _ => return false,
        };
        if !want_digest.is_empty() && encrypted_config_digest(&enc) != want_digest {
            debug!(url = %self.url, "Cached encrypted agent config does not match server digest; discarding");
            return false;
        }
        *self.encrypted_config.lock().unwrap() = Some(enc);
        debug!(url = %self.url, "Recovered encrypted agent config from cache");
        true
    }

    /// Go `captureEncryptedConfigFromBody`.
    fn capture_encrypted_config_from_body(&self, body: Vec<u8>, enc_path: &Path) -> Vec<u8> {
        if !is_trusted_docker_url(&self.url) {
            return body;
        }
        let Ok(serde_yaml::Value::Mapping(doc)) = serde_yaml::from_slice::<serde_yaml::Value>(&body)
        else {
            return body;
        };
        let mut enc = String::new();
        let mut stripped = serde_yaml::Mapping::new();
        for (k, v) in doc {
            if k.as_str() == Some(ENCRYPTED_CONFIG_BODY_FIELD) {
                if let Some(s) = v.as_str() {
                    enc = s.to_string();
                }
                continue;
            }
            stripped.insert(k, v);
        }
        if enc.is_empty() {
            return body;
        }
        self.store_encrypted_config(&enc, enc_path);
        debug!(url = %self.url, "Captured encrypted agent config from Docker source YAML field");
        match serde_yaml::to_string(&serde_yaml::Value::Mapping(stripped)) {
            Ok(s) => s.into_bytes(),
            Err(e) => {
                debug!(url = %self.url, error = %e, "Failed to re-encode agent YAML after stripping encrypted config");
                body
            }
        }
    }

    async fn add_auth(&self, ctx: &Context, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let Some(env) = &self.env_provider else {
            return req;
        };
        // Go sets GitHub auth first and Docker auth second, so Docker wins.
        if let Some(token) = self.docker_token(ctx, env).await {
            debug!(url = %self.url, "Added Docker token authorization to request");
            return req.bearer_auth(token);
        }
        if let Some(token) = self.github_token(ctx, env).await {
            debug!(url = %self.url, "Added GitHub token authorization to request");
            return req.bearer_auth(token);
        }
        req
    }

    /// Go `addGitHubAuth`: the token, when it may be sent to this URL.
    async fn github_token(&self, ctx: &Context, env: &DynProvider) -> Option<String> {
        if !is_github_url(&self.url) {
            return None;
        }
        env.get(ctx, "GITHUB_TOKEN").await.filter(|t| !t.is_empty())
    }

    /// Go `addDockerAuth`: the Docker JWT, when it may be sent to this URL.
    async fn docker_token(&self, ctx: &Context, env: &DynProvider) -> Option<String> {
        if !is_trusted_docker_url(&self.url) {
            return None;
        }
        env.get(ctx, DOCKER_DESKTOP_TOKEN_ENV)
            .await
            .filter(|t| !t.is_empty())
    }

    /// Go `urlSource.read`. `force_reload` skips revalidation so the server
    /// answers a fresh 200; it is the self-healing path after a 304 whose
    /// encrypted config cannot be recovered.
    async fn fetch(&self, ctx: &Context, p: &CachePaths, force_reload: bool) -> Result<Vec<u8>> {
        let cached_etag = if force_reload {
            String::new()
        } else {
            std::fs::read(&p.etag)
                .map(|d| String::from_utf8_lossy(&d).into_owned())
                .unwrap_or_default()
        };

        let mut req_url = self.url.clone();
        if is_trusted_docker_url(&self.url) {
            if let Ok(u) = url_with_send_encrypted(&self.url) {
                req_url = u;
            }
        }
        let parsed = Url::parse(&req_url).map_err(|e| Error::msg(format!("creating request: {e}")))?;

        let client = if self.unsafe_ {
            ssrf::plain_client()
        } else if is_localhost_http(&self.url) {
            ssrf::localhost_client()
        } else {
            ssrf::ssrf_safe_client()
        };

        let mut req = client.get(parsed.clone());
        if !cached_etag.is_empty() {
            req = req.header("If-None-Match", &cached_etag);
        }
        if force_reload {
            req = req.header("Cache-Control", "no-cache").header("Pragma", "no-cache");
        }
        req = self.add_auth(ctx, req).await;

        let send = async {
            if !self.unsafe_ && !is_localhost_http(&self.url) {
                ssrf::check_ip_literal(&parsed)?;
            }
            req.send().await.map_err(|e| chain(&e))
        };
        let resp = tokio::select! {
            r = send => r,
            _ = ctx.cancel.cancelled() => Err("context canceled".to_string()),
        };

        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                return match read_cached_config(&p.data) {
                    Ok(data) => {
                        debug!(url = %self.url, error = %e, "Network error fetching URL, using cached version");
                        self.adopt_cached_encrypted_config(&p.enc, "");
                        Ok(data)
                    }
                    Err(c) if configsize::is_too_large(&c) => Err(self.cache_too_large()),
                    Err(_) => Err(Error::SourceFetchFailed(format!("fetching {}: {e}", self.url))),
                };
            }
        };

        let status = resp.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            match read_cached_config(&p.data) {
                Ok(data) => {
                    let want = resp
                        .headers()
                        .get(ENCRYPTED_CONFIG_DIGEST_HEADER)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    if !want.is_empty() && !self.adopt_cached_encrypted_config(&p.enc, &want) {
                        if !force_reload {
                            debug!(url = %self.url, "304 received but cached encrypted config is missing or stale; forcing a reload");
                            return Box::pin(self.fetch(ctx, p, true)).await;
                        }
                        // A 304 to a forced reload is a server bug; the YAML is
                        // valid, so load it but forward no encrypted config.
                        self.clear_encrypted_config();
                        warn!(url = %self.url, want_digest = %want, "Server returned 304 to a forced reload but the cached encrypted agent config does not match the advertised digest; forwarding no encrypted config for this URL");
                    }
                    if want.is_empty() {
                        self.adopt_cached_encrypted_config(&p.enc, "");
                    }
                    debug!(url = %self.url, "URL not modified, using cached version");
                    return Ok(data);
                }
                Err(c) if configsize::is_too_large(&c) => return Err(self.cache_too_large()),
                // Cache file missing despite 304: fall through.
                Err(_) => {}
            }
        }

        if status != reqwest::StatusCode::OK {
            return match read_cached_config(&p.data) {
                Ok(data) => {
                    debug!(url = %self.url, status = %status, "HTTP error fetching URL, using cached version");
                    self.adopt_cached_encrypted_config(&p.enc, "");
                    Ok(data)
                }
                Err(c) if configsize::is_too_large(&c) => Err(self.cache_too_large()),
                Err(_) => Err(Error::SourceFetchFailed(format!(
                    "fetching {}: {}",
                    self.url,
                    status_text(status)
                ))),
            };
        }

        let etag = resp
            .headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let data = read_body_limited(resp).await.map_err(|e| match e {
            BodyError::TooLarge => Error::too_large(format!("fetching {}", self.url)),
            BodyError::Read(e) => {
                Error::SourceFetchFailed(format!("reading response body: {e}"))
            }
        })?;

        // Capture/cache only after the complete body passed the size limit.
        let data = self.capture_encrypted_config_from_body(data, &p.enc);

        if create_private_dir(&p.dir).is_ok() {
            if let Err(e) = write_private_file(&p.data, &data) {
                debug!(url = %self.url, error = %e, "Failed to cache URL content");
            }
            match etag.filter(|e| !e.is_empty()) {
                Some(etag) => {
                    if let Err(e) = write_private_file(&p.etag, etag.as_bytes()) {
                        debug!(url = %self.url, error = %e, "Failed to cache ETag");
                    }
                }
                None => {
                    let _ = std::fs::remove_file(&p.etag);
                }
            }
        }
        Ok(data)
    }

    fn cache_too_large(&self) -> Error {
        Error::too_large(format!("reading cached configuration for {}", self.url))
    }
}

struct CachePaths {
    dir: PathBuf,
    data: PathBuf,
    etag: PathBuf,
    /// Sidecar holding the encrypted config captured on a 200, so a later 304
    /// (digest only) can recover it.
    enc: PathBuf,
}

impl CachePaths {
    fn new(dir: PathBuf, raw_url: &str) -> Self {
        let data = dir.join(hash_url(raw_url));
        let with = |ext: &str| {
            let mut s = data.clone().into_os_string();
            s.push(ext);
            PathBuf::from(s)
        };
        Self {
            etag: with(".etag"),
            enc: with(".enc"),
            data,
            dir,
        }
    }
}

impl EncryptedConfigSource for UrlSource {
    fn encrypted_config(&self) -> String {
        self.encrypted_config.lock().unwrap().clone().unwrap_or_default()
    }
}

#[async_trait]
impl Source for UrlSource {
    fn name(&self) -> String {
        self.url.clone()
    }

    fn parent_dir(&self) -> String {
        String::new()
    }

    async fn read(&self, ctx: &Context) -> Result<Vec<u8>> {
        if !self.unsafe_ {
            validate_agent_url(&self.url)?;
        }
        let paths = CachePaths::new(self.cache_dir(), &self.url);
        self.fetch(ctx, &paths, false).await
    }

    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        Some(self)
    }
}

enum BodyError {
    TooLarge,
    Read(String),
}

async fn read_body_limited(mut resp: reqwest::Response) -> std::result::Result<Vec<u8>, BodyError> {
    if resp
        .content_length()
        .is_some_and(|n| n > configsize::MAX_BYTES)
    {
        return Err(BodyError::TooLarge);
    }
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| BodyError::Read(chain(&e)))? {
        data.extend_from_slice(&chunk);
        if data.len() as u64 > configsize::MAX_BYTES {
            return Err(BodyError::TooLarge);
        }
    }
    Ok(data)
}

/// Go `resp.Status`, e.g. "404 Not Found".
fn status_text(s: reqwest::StatusCode) -> String {
    match s.canonical_reason() {
        Some(r) => format!("{} {r}", s.as_u16()),
        None => s.as_u16().to_string(),
    }
}

fn read_cached_config(path: &Path) -> std::io::Result<Vec<u8>> {
    configsize::read(std::fs::File::open(path)?)
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn write_private_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(data)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data)
    }
}

/// Go `getURLCacheDir`.
pub fn url_cache_dir() -> PathBuf {
    paths::get_data_dir().join("url_cache")
}

/// Go `sendEncryptedQueryParam`.
const SEND_ENCRYPTED_QUERY_PARAM: &str = "sendEncrypted";

/// Go `urlWithSendEncrypted`: adds sendEncrypted=true, overwriting any value.
/// Query keys are sorted like Go's `url.Values.Encode`.
pub(crate) fn url_with_send_encrypted(raw_url: &str) -> std::result::Result<String, url::ParseError> {
    let mut u = Url::parse(raw_url)?;
    let mut pairs: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| k != SEND_ENCRYPTED_QUERY_PARAM)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    pairs.push((SEND_ENCRYPTED_QUERY_PARAM.into(), "true".into()));
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    u.query_pairs_mut().clear().extend_pairs(pairs);
    Ok(u.to_string())
}

/// Go `encryptedConfigDigest`: "sha256:<hex>", or "" for "".
pub(crate) fn encrypted_config_digest(enc: &str) -> String {
    if enc.is_empty() {
        return String::new();
    }
    format!("sha256:{}", hex::encode(Sha256::digest(enc.as_bytes())))
}

/// Go `hashURL`.
pub(crate) fn hash_url(raw_url: &str) -> String {
    hex::encode(Sha256::digest(raw_url.as_bytes()))
}

/// Go `githubHosts`.
pub(crate) const GITHUB_HOSTS: [&str; 3] = [
    "github.com",
    "raw.githubusercontent.com",
    "gist.githubusercontent.com",
];

/// Go `url.URL.Host`: host plus explicit port.
fn url_host(u: &Url) -> String {
    let host = u.host_str().unwrap_or_default();
    match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    }
}

/// Go `isGitHubURL`: strict hostname match so tokens never leak elsewhere.
pub(crate) fn is_github_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|u| GITHUB_HOSTS.contains(&url_host(&u).as_str()))
}

/// Go `IsURLReference`.
pub fn is_url_reference(input: &str) -> bool {
    input.starts_with("http://") || input.starts_with("https://")
}

/// Go `isLocalhostHTTP`.
pub(crate) fn is_localhost_http(raw: &str) -> bool {
    Url::parse(raw)
        .is_ok_and(|u| u.scheme() == "http" && is_localhost_http_host(u.host_str().unwrap_or("")))
}

/// Go `isLocalhostHTTPHost`: deliberately exact (no `*.localhost`), because it
/// decides whether plaintext HTTP with no SSRF guard is allowed.
pub(crate) fn is_localhost_http_host(host: &str) -> bool {
    host.strip_suffix('.').unwrap_or(host).eq_ignore_ascii_case("localhost")
}

/// Go `validateAgentURL`: HTTPS only, except http://localhost.
pub(crate) fn validate_agent_url(raw: &str) -> Result<()> {
    let u = Url::parse(raw).map_err(|e| Error::msg(format!("invalid URL {raw:?}: {e}")))?;
    if u.scheme() != "https" && !is_localhost_http(raw) {
        return Err(Error::msg(format!(
            "refusing to load agent from {raw:?}: only https:// URLs are allowed (got scheme {:?})",
            u.scheme()
        )));
    }
    if u.host_str().unwrap_or_default().is_empty() {
        return Err(Error::msg(format!("invalid URL {raw:?}: missing host")));
    }
    Ok(())
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
