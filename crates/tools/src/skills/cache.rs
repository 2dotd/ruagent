//! Port of `pkg/skills/cache.go`: the on-disk cache for remote skill files.
//!
//! Deviations from Go (see `docs/port/skills.md`):
//! - Deviation 2: `cacheMetadata` timestamps are epoch seconds (f64) instead
//!   of Go `time.Time` RFC3339. No Go test asserts the on-disk format; all
//!   semantics (stale-at-expiry, TTL windows) are preserved.
//! - Deviation 3: the `skillsHTTPClient` package var becomes the injected
//!   [`Http`] pair (this module passes `http.registry` through).
//! - Deviation 18: Go's `TestDiskCache_FileSizeLimit` exercises a chunked
//!   response (`Flush` before the body); wiremock always sets Content-Length,
//!   so the chunked subcases collapse onto the same assertions. reqwest
//!   handles transfer framing transparently and the limit logic is fully
//!   exercised by the size axis.
//! - Deviation 19: Go's request context also interrupts a body *read* in
//!   progress; here only connect/send is raced against cancellation
//!   ([`http_get`]). A hostile stream is still bounded by the 30s client
//!   timeout and the 1 MB cap in [`read_limited`].
//! - File modes: Go passes 0o700/0o600 to MkdirAll/WriteFile; the port sets
//!   them via `set_permissions` after creation (unix only — no Go test
//!   asserts modes, and Windows has no POSIX mode bits).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_core::{Context, Error};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::skills::http::Http;

/// Go `maxCachedFileSize`.
pub const MAX_CACHED_FILE_SIZE: usize = 1 << 20;

/// Go `defaultCacheTTL`.
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(3600);

/// Go `diskCache`.
#[derive(Debug, Clone)]
pub struct DiskCache {
    base_dir: PathBuf,
}

/// Go `cacheMetadata` — deviation 2: epoch seconds (f64) instead of Go
/// `time.Time`. JSON field names match the Go tags.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheMetadata {
    pub url: String,
    pub cached_at: f64,
    pub expires_at: f64,
}

/// Go `cacheDirective`: the parsed subset of Cache-Control we care about.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheDirective {
    pub no_store: bool,
    pub no_cache: bool,
    /// Go `hasMaxAge`: true when the header explicitly carried max-age=N.
    pub has_max_age: bool,
    pub max_age: Duration,
}

impl CacheDirective {
    /// Go `expiresAt` — deviation 2: returns epoch seconds (f64) instead of
    /// `time.Time`. no-store and no-cache both force immediate expiry: the
    /// response may be on disk for the duration of the current process (so
    /// the in-process reader can consume it), but the next Load() cycle will
    /// refetch instead of reusing the stored copy.
    pub fn expires_at(&self) -> f64 {
        let now = epoch_now();
        if self.no_store || self.no_cache {
            return now;
        }
        if self.has_max_age {
            return now + self.max_age.as_secs_f64();
        }
        now + DEFAULT_CACHE_TTL.as_secs_f64()
    }
}

/// Go `parseCacheControl`: extracts the directives we honour from a
/// Cache-Control header value. Unknown directives are ignored; an empty
/// header yields the zero value, which falls back to defaultCacheTTL via
/// [`CacheDirective::expires_at`].
pub fn parse_cache_control(header: &str) -> CacheDirective {
    let mut d = CacheDirective::default();
    if header.is_empty() {
        return d;
    }

    for directive in header.split(',') {
        let directive = directive.trim();

        // Go switch: EqualFold no-store / EqualFold no-cache / lowercase
        // prefix "max-age=" — one case per directive, first match wins.
        if directive.eq_ignore_ascii_case("no-store") {
            d.no_store = true;
        } else if directive.eq_ignore_ascii_case("no-cache") {
            d.no_cache = true;
        } else if directive
            .to_ascii_lowercase()
            .starts_with("max-age=")
        {
            let age_str = &directive["max-age=".len()..];
            // Go: strconv.ParseInt(ageStr, 10, 64), err == nil && seconds >= 0.
            if let Ok(seconds) = age_str.parse::<i64>() {
                if seconds >= 0 {
                    d.has_max_age = true;
                    d.max_age = Duration::from_secs(u64::try_from(seconds).unwrap_or_default());
                }
            }
        }
    }

    d
}

impl DiskCache {
    /// Go `newDiskCache`.
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
        }
    }

    /// Go `cacheDir`: {baseDir}/{urlHash}/{skillName}/ with urlHash = hex of
    /// the first 8 bytes of sha256(baseURL).
    pub fn cache_dir(&self, base_url: &str, skill_name: &str) -> PathBuf {
        let h = Sha256::digest(base_url.as_bytes());
        let url_hash = hex::encode(&h[..8]);
        self.base_dir.join(url_hash).join(skill_name)
    }

    /// Go `Get`: cached content if it exists and is not expired. Treats
    /// missing-file errors as a cache miss. Other I/O errors (e.g. EACCES,
    /// corrupt JSON) are surfaced through a debug log so they don't
    /// masquerade as a benign refetch trigger but still don't break the
    /// caller — a refetch is the right fallback.
    pub fn get(&self, base_url: &str, skill_name: &str, file_path: &str) -> (String, bool) {
        let dir = self.cache_dir(base_url, skill_name);
        let content_path = dir.join(file_path);
        let meta_path = with_meta_suffix(&content_path);

        let meta = match self.read_metadata(&meta_path) {
            Ok(m) => m,
            Err(e) => {
                // Go: errors.Is(err, fs.ErrNotExist) stays silent.
                if !is_not_found(&e) {
                    tracing::debug!(
                        path = %meta_path.display(),
                        error = %e,
                        "Skill cache metadata unreadable, treating as miss"
                    );
                }
                return (String::new(), false);
            }
        };

        // Stale at ExpiresAt itself (now >= expires): zero-freshness entries
        // (max-age=0, no-store, no-cache) set ExpiresAt to the store time,
        // and coarse wall clocks (e.g. Windows; the JSON round-trip drops
        // the monotonic reading) can make Now equal ExpiresAt. Strict After()
        // would wrongly treat that instant as fresh. (Go:
        // !time.Now().Before(meta.ExpiresAt).)
        if epoch_now() >= meta.expires_at {
            return (String::new(), false);
        }

        match std::fs::read(&content_path) {
            Ok(data) => (String::from_utf8_lossy(&data).into_owned(), true),
            Err(e) => {
                if !is_not_found(&e) {
                    tracing::debug!(
                        path = %content_path.display(),
                        error = %e,
                        "Skill cache content unreadable, treating as miss"
                    );
                }
                (String::new(), false)
            }
        }
    }

    /// Go `FetchAndStore`: downloads a file from the given URL and stores it
    /// in the cache. It respects Cache-Control headers to determine expiry:
    /// no-cache forces immediate expiry, max-age=N sets a TTL of N seconds,
    /// and unknown headers fall back to defaultCacheTTL.
    ///
    /// no-store is treated as "do not retain across Load() cycles": the
    /// entry is written to disk but with an immediate-expiry marker so the
    /// next prefetch refetches it. We do not skip the disk write entirely
    /// because callers (notably the read_skill tool) consume the content by
    /// re-reading the file path, not by going through [`DiskCache::get`].
    /// Skipping the write would render the skill unreadable for the rest of
    /// the current process.
    pub async fn fetch_and_store(
        &self,
        ctx: &Context,
        http: &Http,
        base_url: &str,
        skill_name: &str,
        file_path: &str,
        file_url: &str,
    ) -> Result<String, Error> {
        tracing::debug!(url = file_url, "Fetching remote skill file");

        let mut resp = http_get(ctx, &http.registry, file_url)
            .await
            .map_err(|e| wrap(format!("fetching {file_url}"), e))?;

        if resp.status() != reqwest::StatusCode::OK {
            return Err(Error::from(anyhow::anyhow!(
                "fetching {file_url}: HTTP {}",
                resp.status().as_u16()
            )));
        }

        // Go: io.ReadAll(io.LimitReader(resp.Body, maxCachedFileSize+1))
        let body = read_limited(&mut resp, MAX_CACHED_FILE_SIZE)
            .await
            .map_err(|e| wrap(format!("reading {file_url}"), e))?;
        if body.len() > MAX_CACHED_FILE_SIZE {
            return Err(Error::from(anyhow::anyhow!(
                "reading {file_url}: file exceeds {MAX_CACHED_FILE_SIZE}-byte limit"
            )));
        }

        let header = resp
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let directive = parse_cache_control(header);

        let dir = self.cache_dir(base_url, skill_name);
        let content_path = dir.join(file_path);
        let meta_path = with_meta_suffix(&content_path);

        // Go: os.MkdirAll(filepath.Dir(contentPath), 0o700)
        let parent = content_path
            .parent()
            .expect("cache content path always has a parent");
        std::fs::create_dir_all(parent).map_err(|e| wrap("creating cache directory", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }

        // Go: os.WriteFile(contentPath, body, 0o600)
        std::fs::write(&content_path, &body).map_err(|e| wrap("writing cache file", e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &content_path,
                std::fs::Permissions::from_mode(0o600),
            );
        }

        let meta = CacheMetadata {
            url: file_url.to_string(),
            cached_at: epoch_now(),
            expires_at: directive.expires_at(),
        };
        // Go: json.Marshal error is ignored (meta is always serializable).
        let meta_json = serde_json::to_vec(&meta).unwrap_or_default();
        // Go: atomicfile.Write — non-fatal: the content is cached, just the
        // metadata isn't.
        if let Err(e) =
            ruagent_support::atomicfile::write(&meta_path, meta_json.as_slice(), 0o600)
        {
            tracing::debug!(
                path = %meta_path.display(),
                error = %e,
                "Failed to write cache metadata"
            );
        }

        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    /// Go `readMetadata`. JSON errors surface as `InvalidData` io errors so
    /// [`DiskCache::get`]'s ErrNotExist filter behaves like Go's
    /// `errors.Is(err, fs.ErrNotExist)`.
    fn read_metadata(&self, meta_path: &Path) -> Result<CacheMetadata, std::io::Error> {
        let data = std::fs::read(meta_path)?;
        serde_json::from_slice(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

/// Go `httpGet`: GET via the SSRF-safe client. The returned response body
/// must be consumed (bounded) by the caller. Go keeps it package-private;
/// `pub(crate)` here so remote.rs/github.rs share the one port (they call
/// the same package-level `httpGet`).
pub(crate) async fn http_get(
    ctx: &Context,
    client: &reqwest::Client,
    url: &str,
) -> Result<reqwest::Response, Error> {
    // Go: http.NewRequestWithContext(ctx, http.MethodGet, url, http.NoBody)
    let req = client
        .get(url)
        .build()
        .map_err(|e| Error::from(anyhow::Error::new(e).context(format!("creating request for {url}"))))?;
    // Go: skillsHTTPClient.Do(req) honours ctx cancellation; race it so a
    // cancelled Load stops the request instead of running to completion.
    tokio::select! {
        result = client.execute(req) => result.map_err(|e| Error::from(anyhow::Error::new(e))),
        _ = ctx.cancelled() => Err(Error::Cancelled),
    }
}

/// Go `io.ReadAll(io.LimitReader(body, max+1))`: caps memory at max+1 bytes
/// (one byte past the limit is enough to detect overflow); read errors
/// propagate like Go's ReadAll errors. `pub(crate)` like [`http_get`]: the
/// remote index fetch (remote.go) shares this reader.
pub(crate) async fn read_limited(
    resp: &mut reqwest::Response,
    max: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut body: Vec<u8> = Vec::new();
    while body.len() <= max {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let cap = max + 1 - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(cap)]);
            }
            Ok(None) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(body)
}

/// Go `contentPath + ".meta"`.
fn with_meta_suffix(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".meta");
    PathBuf::from(s)
}

/// Go `errors.Is(err, fs.ErrNotExist)`.
fn is_not_found(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// Go `fmt.Errorf("%s: %w", msg, err)`.
fn wrap(
    context: impl std::fmt::Display + Send + Sync + 'static,
    e: impl std::error::Error + Send + Sync + 'static,
) -> Error {
    Error::from(anyhow::Error::new(e).context(context))
}

/// Go `time.Now()` as epoch seconds (deviation 2).
fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::Context;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn ctx() -> Context {
        Context::background()
    }

    // Go cache_test.go TestDiskCache_FetchAndStore.
    #[tokio::test]
    async fn test_disk_cache_fetch_and_store() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .append_header("cache-control", "max-age=3600")
                    .set_body_string("file content"),
            )
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        let content = cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "my-skill",
                "SKILL.md",
                &format!("{}/SKILL.md", srv.uri()),
            )
            .await
            .unwrap();
        assert_eq!(content, "file content");

        // Verify it was written to disk.
        let file_path = cache
            .cache_dir("https://example.com", "my-skill")
            .join("SKILL.md");
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "file content");

        // Verify metadata was written.
        assert!(with_meta_suffix(&file_path).exists());
    }

    // Go cache_test.go TestDiskCache_Get_NotCached.
    #[test]
    fn test_disk_cache_get_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());

        let (_, ok) = cache.get("https://example.com", "nonexistent", "SKILL.md");
        assert!(!ok);
    }

    // Go cache_test.go TestDiskCache_Get_Cached.
    #[tokio::test]
    async fn test_disk_cache_get_cached() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .append_header("cache-control", "max-age=3600")
                    .set_body_string("cached content"),
            )
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "skill",
                "SKILL.md",
                &format!("{}/SKILL.md", srv.uri()),
            )
            .await
            .unwrap();

        let (content, ok) = cache.get("https://example.com", "skill", "SKILL.md");
        assert!(ok);
        assert_eq!(content, "cached content");
    }

    // Go cache_test.go TestDiskCache_Get_Expired.
    #[tokio::test]
    async fn test_disk_cache_get_expired() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .append_header("cache-control", "max-age=0")
                    .set_body_string("expired content"),
            )
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "skill",
                "SKILL.md",
                &format!("{}/SKILL.md", srv.uri()),
            )
            .await
            .unwrap();

        // The max-age=0 should make it immediately expired.
        let (_, ok) = cache.get("https://example.com", "skill", "SKILL.md");
        assert!(!ok);
    }

    // Go cache_test.go TestDiskCache_NestedFiles.
    #[tokio::test]
    async fn test_disk_cache_nested_files() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("nested file content"))
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        let content = cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "my-skill",
                "references/FORMS.md",
                &format!("{}/file", srv.uri()),
            )
            .await
            .unwrap();
        assert_eq!(content, "nested file content");

        // Verify the nested directory was created.
        let file_path = cache
            .cache_dir("https://example.com", "my-skill")
            .join("references")
            .join("FORMS.md");
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "nested file content");
    }

    // Go cache_test.go TestDiskCache_DifferentURLsGetDifferentDirs.
    #[test]
    fn test_disk_cache_different_urls_get_different_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());

        let dir1 = cache.cache_dir("https://example.com", "skill");
        let dir2 = cache.cache_dir("https://other.com", "skill");

        assert_ne!(dir1, dir2);
    }

    // Go cache_test.go TestParseCacheControl (8 subcases). Go compares with
    // assert.WithinDuration(now.Add(delta), expiresAt, 2s); deviation 2 makes
    // expiresAt an epoch-seconds f64, so the port asserts |got - (now+delta)|
    // <= 2s.
    #[test]
    fn test_parse_cache_control() {
        let now = epoch_now();
        // Go: assert.WithinDuration(target, got, 2*time.Second).
        let within_2s = |target: f64, got: f64, case_name: &str| {
            let delta = (got - target).abs();
            assert!(delta <= 2.0, "{case_name}: expires_at {got} not within 2s of {target}");
        };

        // "empty header uses default"
        let d = parse_cache_control("");
        assert!(!d.no_store);
        assert!(!d.no_cache);
        within_2s(now + 3600.0, d.expires_at(), "empty header uses default");

        // "max-age=3600"
        let d = parse_cache_control("max-age=3600");
        assert!(d.has_max_age);
        within_2s(now + 3600.0, d.expires_at(), "max-age=3600");

        // "max-age=0"
        let d = parse_cache_control("max-age=0");
        assert!(d.has_max_age);
        within_2s(now, d.expires_at(), "max-age=0");

        // "no-store forces immediate expiry"
        let d = parse_cache_control("no-store");
        assert!(d.no_store);
        within_2s(now, d.expires_at(), "no-store forces immediate expiry");

        // "no-cache forces immediate expiry"
        let d = parse_cache_control("no-cache");
        assert!(d.no_cache);
        within_2s(now, d.expires_at(), "no-cache forces immediate expiry");

        // "no-cache wins over max-age"
        let d = parse_cache_control("max-age=3600, no-cache");
        assert!(d.no_cache);
        within_2s(now, d.expires_at(), "no-cache wins over max-age");

        // "multiple directives with max-age"
        let d = parse_cache_control("public, max-age=7200");
        within_2s(now + 7200.0, d.expires_at(), "multiple directives with max-age");

        // "unknown directives use default"
        let d = parse_cache_control("public");
        within_2s(now + 3600.0, d.expires_at(), "unknown directives use default");
    }

    // Go cache_test.go TestDiskCache_HTTPError.
    #[tokio::test]
    async fn test_disk_cache_http_error() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        let err = cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "skill",
                "SKILL.md",
                &format!("{}/notfound", srv.uri()),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("HTTP 404"), "{err}");
    }

    // Go cache_test.go
    // TestDiskCache_NoStoreStoresButExpiresImmediately: a no-store response
    // is still written to disk (so the in-process reader can consume it via
    // the file path) but is marked expired so the next Load() refetches.
    // (Deliberate divergence from RFC 9111 §5.2.2.5 — see the Go comment.)
    #[tokio::test]
    async fn test_disk_cache_no_store_stores_but_expires_immediately() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .append_header("cache-control", "no-store")
                    .set_body_string("private content"),
            )
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        let content = cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "skill",
                "SKILL.md",
                &format!("{}/SKILL.md", srv.uri()),
            )
            .await
            .unwrap();
        assert_eq!(content, "private content");

        // The reader reads the file path directly, so the file must exist.
        let file_path = cache
            .cache_dir("https://example.com", "skill")
            .join("SKILL.md");
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "private content");

        // But get() must report a miss so prefetch refetches on the next
        // Load() cycle rather than reusing a stale entry.
        let (_, ok) = cache.get("https://example.com", "skill", "SKILL.md");
        assert!(!ok, "no-store must force a refetch on the next read");
    }

    // Go cache_test.go
    // TestDiskCache_NoCacheStoresButExpiresImmediately: no-cache allows
    // storage but forces revalidation.
    #[tokio::test]
    async fn test_disk_cache_no_cache_stores_but_expires_immediately() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .append_header("cache-control", "no-cache")
                    .set_body_string("revalidate me"),
            )
            .mount(&srv)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        cache
            .fetch_and_store(
                &ctx(),
                &http,
                "https://example.com",
                "skill",
                "SKILL.md",
                &format!("{}/SKILL.md", srv.uri()),
            )
            .await
            .unwrap();

        let file_path = cache
            .cache_dir("https://example.com", "skill")
            .join("SKILL.md");
        assert!(file_path.exists(), "no-cache response should still be stored on disk");

        let (_, ok) = cache.get("https://example.com", "skill", "SKILL.md");
        assert!(!ok, "no-cache must force a refetch on the next read");
    }

    // Go cache_test.go TestDiskCache_FileSizeLimit (2×3 subcases). Deviation
    // 18: wiremock cannot emit chunked transfer encoding, so the chunked
    // axis collapses onto the same assertions.
    #[tokio::test]
    async fn test_disk_cache_file_size_limit() {
        for chunked in [false, true] {
            for size in [
                MAX_CACHED_FILE_SIZE - 1,
                MAX_CACHED_FILE_SIZE,
                MAX_CACHED_FILE_SIZE + 1,
            ] {
                let body = "x".repeat(size);
                let srv = MockServer::start().await;
                Mock::given(method("GET"))
                    .respond_with(ResponseTemplate::new(200).set_body_string(body.clone()))
                    .mount(&srv)
                    .await;
                let _ = chunked; // deviation 18: framing not reproducible via wiremock
                let dir = tempfile::tempdir().unwrap();
                let cache = DiskCache::new(dir.path());
                let http = Http::for_tests();

                let result = cache
                    .fetch_and_store(
                        &ctx(),
                        &http,
                        &srv.uri(),
                        "skill",
                        "SKILL.md",
                        &srv.uri(),
                    )
                    .await;
                let path = cache.cache_dir(&srv.uri(), "skill").join("SKILL.md");
                let case = format!("chunked={chunked}/size={size}");
                if size > MAX_CACHED_FILE_SIZE {
                    let err = result.unwrap_err();
                    assert!(err.to_string().contains("file exceeds"), "{case}: {err}");
                    assert!(!path.exists(), "{case}: content must not be written");
                    assert!(
                        !with_meta_suffix(&path).exists(),
                        "{case}: metadata must not be written"
                    );
                    let (_, ok) = cache.get(&srv.uri(), "skill", "SKILL.md");
                    assert!(!ok, "{case}");
                    continue;
                }
                let content = result.unwrap();
                assert_eq!(content, body, "{case}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), body, "{case}");
                let (cached, ok) = cache.get(&srv.uri(), "skill", "SKILL.md");
                assert!(ok, "{case}");
                assert_eq!(cached, body, "{case}");
            }
        }
    }

    // Go cache_test.go TestDiskCache_OversizedResponsePreservesExistingEntry:
    // a failed (oversized) refetch must not clobber the good entry or its
    // metadata.
    #[tokio::test]
    async fn test_disk_cache_oversized_response_preserves_existing_entry() {
        let srv = MockServer::start().await;
        // wiremock 0.6 matchers are single closures (no `.and` combinator);
        // mount order decides precedence, so constrain both by method+path.
        Mock::given(|req: &wiremock::Request| {
            req.method.as_str() == "GET" && req.url.path() == "/large"
        })
        .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(
            MAX_CACHED_FILE_SIZE + 1,
        )))
        .mount(&srv)
        .await;
        Mock::given(|req: &wiremock::Request| {
            req.method.as_str() == "GET" && req.url.path() == "/"
        })
        .respond_with(ResponseTemplate::new(200).set_body_string("complete original"))
        .mount(&srv)
        .await;

        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path());
        let http = Http::for_tests();

        cache
            .fetch_and_store(&ctx(), &http, &srv.uri(), "skill", "SKILL.md", &srv.uri())
            .await
            .unwrap();
        let path = cache.cache_dir(&srv.uri(), "skill").join("SKILL.md");
        let meta = std::fs::read(with_meta_suffix(&path)).unwrap();

        let err = cache
            .fetch_and_store(
                &ctx(),
                &http,
                &srv.uri(),
                "skill",
                "SKILL.md",
                &format!("{}/large", srv.uri()),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("file exceeds"), "{err}");

        let (content, ok) = cache.get(&srv.uri(), "skill", "SKILL.md");
        assert!(ok);
        assert_eq!(content, "complete original");
        let after = std::fs::read(with_meta_suffix(&path)).unwrap();
        assert_eq!(meta, after);
    }
}
