//! Port of `pkg/toolinstall/registry.go`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};

use super::archive::Limits;
use super::checksum::Checksum;
use super::error::{Error, Result, ResultExt};
use super::paths::registry_dir;

/// GitHub token from `GITHUB_TOKEN`, then `GH_TOKEN` (gh CLI).
pub(crate) fn github_token() -> String {
    match std::env::var("GITHUB_TOKEN") {
        Ok(t) if !t.is_empty() => t,
        _ => std::env::var("GH_TOKEN").unwrap_or_default(),
    }
}

/// Adds a Bearer header when a GitHub token is set (60 → 5000 req/h).
pub(crate) fn set_github_auth(headers: &mut Vec<(String, String)>) {
    let token = github_token();
    if !token.is_empty() {
        headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
        headers.push(("Authorization".into(), format!("Bearer {token}")));
    }
}

pub(crate) const REGISTRY_BASE_URL: &str =
    "https://raw.githubusercontent.com/aquaproj/aqua-registry/main";
const REGISTRY_INDEX_FILE: &str = "registry.yaml";

/// Parsed aqua registry package definition.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Package {
    #[serde(rename = "type")]
    pub kind: String,
    pub repo_owner: String,
    pub repo_name: String,
    pub description: String,
    pub asset: String,
    pub format: String,
    pub files: Vec<PackageFile>,
    pub overrides: Vec<Override>,
    pub replacements: HashMap<String, String>,
    pub supported_envs: Vec<String>,
    pub version_filter: String,
    pub version_prefix: String,
    pub name: String,
    pub checksum: Option<Checksum>,
    pub no_asset: bool,
    /// Base fields apply when this matches (commonly "false"), otherwise the
    /// first matching override is layered on top.
    pub version_constraint: String,
    pub version_overrides: Vec<VersionOverride>,
    /// Go module path for go_install/go_build packages.
    #[serde(rename = "path")]
    pub go_install_path: String,
}

/// Partial package applied when its `version_constraint` matches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VersionOverride {
    pub version_constraint: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub asset: String,
    pub format: String,
    pub files: Vec<PackageFile>,
    pub overrides: Vec<Override>,
    pub replacements: HashMap<String, String>,
    pub checksum: Option<Checksum>,
    pub version_prefix: String,
    pub supported_envs: Vec<String>,
    #[serde(rename = "path")]
    pub go_install_path: String,
    pub no_asset: Option<bool>,
}

impl Package {
    pub fn is_go_package(&self) -> bool {
        matches!(self.kind.as_str(), "go_install" | "go" | "go_build")
    }

    pub fn binary_name(&self) -> &str {
        self.files
            .first()
            .map_or(self.repo_name.as_str(), |f| f.name.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackageFile {
    pub name: String,
    pub src: String,
}

/// Platform-specific override.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Override {
    pub goos: String,
    pub goarch: String,
    pub asset: String,
    pub format: String,
    pub files: Vec<PackageFile>,
    pub replacements: HashMap<String, String>,
    pub checksum: Option<Checksum>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RegistryIndex {
    packages: Vec<Package>,
}

/// Response of a [`Transport`] GET: status plus streamed body.
pub struct HttpResponse {
    pub status: u16,
    pub body: BoxStream<'static, std::io::Result<Bytes>>,
}

impl HttpResponse {
    pub fn from_bytes(status: u16, body: impl Into<Bytes>) -> Self {
        let b: Bytes = body.into();
        Self {
            status,
            body: futures::stream::once(async move { Ok(b) }).boxed(),
        }
    }
}

/// HTTP GET seam — Go's `*http.Client` (tests swap the RoundTripper).
#[async_trait]
pub trait Transport: Send + Sync {
    async fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpResponse>;
}

/// Production transport over reqwest.
pub struct ReqwestTransport(pub reqwest::Client);

#[async_trait]
impl Transport for ReqwestTransport {
    async fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpResponse> {
        let mut req = self.0.get(url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| Error::msg(e.to_string()))?;
        let status = resp.status().as_u16();
        let body = resp.bytes_stream().map_err(std::io::Error::other).boxed();
        Ok(HttpResponse { status, body })
    }
}

/// Lookup of aqua packages.
#[derive(Clone)]
pub struct Registry {
    pub(crate) http: Arc<dyn Transport>,
    pub(crate) base_url: String,
    pub(crate) cache_dir: PathBuf,
    pub(crate) limits: Limits,
}

impl Registry {
    /// Deviation: Go uses `httpclient.NewSafeClient` (SSRF-guarded dialer);
    /// platform::httpclient has no safe client yet, so this is a plain
    /// 30s-timeout reqwest client.
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self::with_transport(
            Arc::new(ReqwestTransport(client)),
            REGISTRY_BASE_URL,
            registry_dir(),
        )
    }

    pub fn with_transport(
        http: Arc<dyn Transport>,
        base_url: impl Into<String>,
        cache_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into(),
            cache_dir: cache_dir.into(),
            limits: Limits::default(),
        }
    }

    /// Searches by "owner/repo": the full index first, then the per-package
    /// YAML at `pkgs/<owner>/<repo>/registry.yaml` (uncached).
    pub async fn lookup_by_name(&self, name: &str) -> Result<Package> {
        let Some((owner, repo)) = name.split_once('/') else {
            return Err(Error::msg(format!(
                "invalid aqua package name {name:?}: expected owner/repo format"
            )));
        };
        if let Ok(index) = self.fetch_index().await {
            if let Some(p) = index.packages.into_iter().find(|p| {
                p.repo_owner.eq_ignore_ascii_case(owner) && p.repo_name.eq_ignore_ascii_case(repo)
            }) {
                return Ok(p);
            }
        }
        let url = format!("{}/pkgs/{owner}/{repo}/registry.yaml", self.base_url);
        let data = self
            .get_body(&url)
            .await
            .ctx(|| format!("fetching package {name}"))?;
        let wrapper: RegistryIndex = serde_yaml::from_slice(&data)
            .map_err(|e| Error::msg(format!("parsing package YAML for {name}: {e}")))?;
        wrapper
            .packages
            .into_iter()
            .next()
            .ok_or_else(|| Error::msg(format!("no packages found in registry for {name}")))
    }

    /// Finds the package providing `command`: a repo-name match wins, else
    /// the first `files[].name` match.
    pub async fn lookup_by_command(&self, command: &str) -> Result<Package> {
        let index = self
            .fetch_index()
            .await
            .ctx(|| "fetching registry index".into())?;
        let mut file_match = None;
        for p in index.packages {
            if p.repo_name == command {
                return Ok(p);
            }
            if file_match.is_none() && provides_command(&p, command) {
                file_match = Some(p);
            }
        }
        file_match.ok_or_else(|| {
            Error::msg(format!(
                "no aqua package found providing command {command:?}"
            ))
        })
    }

    /// Fetches the index, persisting it to disk and falling back to the stale
    /// copy on failure. Re-parsed every call; no in-memory cache.
    async fn fetch_index(&self) -> Result<RegistryIndex> {
        let cache_path = self.cache_dir.join(REGISTRY_INDEX_FILE);
        let data = match self
            .get_body(&format!("{}/{REGISTRY_INDEX_FILE}", self.base_url))
            .await
        {
            Ok(data) => {
                if let Some(parent) = cache_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = ruagent_support::atomicfile::write(&cache_path, data.as_ref(), 0o600);
                data
            }
            Err(e) => match std::fs::read(&cache_path) {
                Ok(cached) => Bytes::from(cached),
                Err(_) => return Err(e),
            },
        };
        serde_yaml::from_slice(&data)
            .map_err(|e| Error::msg(format!("parsing registry index: {e}")))
    }

    pub(crate) async fn latest_version(&self, owner: &str, repo: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Release {
            #[serde(default)]
            tag_name: String,
        }
        let url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
        let release: Release = self
            .get_json(&url)
            .await
            .ctx(|| format!("fetching latest release for {owner}/{repo}"))?;
        if release.tag_name.is_empty() {
            return Err(Error::msg(format!(
                "no tag_name found in latest release for {owner}/{repo}"
            )));
        }
        Ok(release.tag_name)
    }

    /// Latest release whose tag starts with `tag_prefix` (multi-module repos
    /// like golang/tools: "gopls/v0.21.1").
    pub(crate) async fn latest_version_filtered(
        &self,
        owner: &str,
        repo: &str,
        tag_prefix: &str,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct Release {
            #[serde(default)]
            tag_name: String,
        }
        let url = format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=50");
        let releases: Vec<Release> = self
            .get_json(&url)
            .await
            .ctx(|| format!("fetching releases for {owner}/{repo}"))?;
        releases
            .into_iter()
            .map(|r| r.tag_name)
            .find(|t| t.starts_with(tag_prefix))
            .ok_or_else(|| {
                Error::msg(format!(
                    "no release found for {owner}/{repo} with tag prefix {tag_prefix:?}"
                ))
            })
    }

    async fn do_get(&self, url: &str, extra: &[(&str, &str)]) -> Result<HttpResponse> {
        let mut headers: Vec<(String, String)> = extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        set_github_auth(&mut headers);
        let resp = self.http.get(url, &headers).await?;
        if resp.status != 200 {
            return Err(Error::msg(format!("HTTP {}", resp.status)));
        }
        Ok(resp)
    }

    pub(crate) async fn get_body(&self, url: &str) -> Result<Bytes> {
        let resp = self.do_get(url, &[]).await?;
        let chunks: Vec<Bytes> = resp.body.try_collect().await?;
        Ok(Bytes::from(chunks.concat()))
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let resp = self
            .do_get(url, &[("Accept", "application/vnd.github+json")])
            .await?;
        let chunks: Vec<Bytes> = resp.body.try_collect().await?;
        serde_json::from_slice(&chunks.concat()).map_err(|e| Error::msg(e.to_string()))
    }

    /// Opens a streamed download of `url`.
    pub(crate) async fn download(
        &self,
        url: &str,
    ) -> Result<BoxStream<'static, std::io::Result<Bytes>>> {
        Ok(self.do_get(url, &[]).await?.body)
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide registry reused across resolutions (Go `SharedRegistry`).
pub fn shared_registry() -> &'static Registry {
    static SHARED: OnceLock<Registry> = OnceLock::new();
    SHARED.get_or_init(Registry::new)
}

pub(crate) fn provides_command(pkg: &Package, command: &str) -> bool {
    pkg.files.iter().any(|f| f.name == command)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testenv;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    pub(crate) const TEST_REGISTRY_YAML: &str = r#"packages:
  - type: github_release
    repo_owner: cli
    repo_name: cli
    description: "GitHub's official CLI"
    asset: "gh_{{.Version}}_{{.OS}}_{{.Arch}}.{{.Format}}"
    format: tar.gz
    files:
      - name: gh
        src: "gh_{{.Version}}_{{.OS}}_{{.Arch}}/bin/gh"
    overrides:
      - goos: windows
        format: zip
    replacements:
      amd64: amd64
      arm64: arm64
      darwin: macOS
      linux: linux
      windows: windows
  - type: github_release
    repo_owner: junegunn
    repo_name: fzf
    description: "A command-line fuzzy finder"
    asset: "fzf-{{.Version}}-{{.OS}}_{{.Arch}}.{{.Format}}"
    format: tar.gz
    files:
      - name: fzf
  - type: github_release
    repo_owner: BurntSushi
    repo_name: ripgrep
    description: "ripgrep recursively searches directories"
    asset: "ripgrep-{{.Version}}-{{.OS}}_{{.Arch}}.{{.Format}}"
    format: tar.gz
    files:
      - name: rg
  - type: go_build
    repo_owner: golang
    repo_name: tools
    description: "Go tools including gopls"
    version_filter: 'Version startsWith "gopls/"'
    path: golang.org/x/tools/gopls
    files:
      - name: gopls
"#;

    /// Go `roundTripFunc`: answers every GET from a closure.
    pub(crate) struct FnTransport<F>(pub F);

    #[async_trait]
    impl<F> Transport for FnTransport<F>
    where
        F: Fn(&str, &[(String, String)]) -> HttpResponse + Send + Sync,
    {
        async fn get(&self, url: &str, headers: &[(String, String)]) -> Result<HttpResponse> {
            Ok((self.0)(url, headers))
        }
    }

    pub(crate) fn fn_registry<F>(f: F) -> Registry
    where
        F: Fn(&str, &[(String, String)]) -> HttpResponse + Send + Sync + 'static,
    {
        Registry::with_transport(
            Arc::new(FnTransport(f)),
            "http://registry.invalid",
            std::env::temp_dir().join("unused-registry-cache"),
        )
    }

    async fn new_test_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/registry.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(TEST_REGISTRY_YAML))
            .mount(&server)
            .await;
        server
    }

    fn server_registry(uri: &str, cache: &std::path::Path) -> Registry {
        Registry::with_transport(
            Arc::new(ReqwestTransport(reqwest::Client::new())),
            uri,
            cache,
        )
    }

    #[tokio::test]
    async fn lookup_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let pkg = server_registry(&server.uri(), &tmp.path().join("c"))
            .lookup_by_name("cli/cli")
            .await
            .unwrap();
        assert_eq!("github_release", pkg.kind);
        assert_eq!(
            ("cli", "cli"),
            (pkg.repo_owner.as_str(), pkg.repo_name.as_str())
        );
        assert_eq!("tar.gz", pkg.format);
        assert_eq!(pkg.files.len(), 1);
        assert_eq!("gh", pkg.files[0].name);
        assert_eq!(pkg.overrides.len(), 1);
        assert_eq!("macOS", pkg.replacements["darwin"]);
    }

    #[tokio::test]
    async fn lookup_by_name_case_insensitive() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let pkg = server_registry(&server.uri(), tmp.path())
            .lookup_by_name("burntsushi/RIPGREP")
            .await
            .unwrap();
        assert_eq!("ripgrep", pkg.repo_name);
    }

    #[tokio::test]
    async fn lookup_by_name_invalid_format() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let err = server_registry(&server.uri(), tmp.path())
            .lookup_by_name("invalid")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("expected owner/repo format"));
    }

    #[tokio::test]
    async fn lookup_by_name_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        assert!(server_registry(&server.uri(), tmp.path())
            .lookup_by_name("nonexistent/package")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn lookup_by_name_per_package_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        Mock::given(path("/pkgs/acme/tool/registry.yaml"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string("packages:\n  - repo_owner: acme\n    repo_name: tool\n"),
            )
            .mount(&server)
            .await;
        let pkg = server_registry(&server.uri(), tmp.path())
            .lookup_by_name("acme/tool")
            .await
            .unwrap();
        assert_eq!("tool", pkg.repo_name);
    }

    #[tokio::test]
    async fn lookup_by_name_per_package_empty_and_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        Mock::given(path("/pkgs/acme/empty/registry.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string("packages: []\n"))
            .mount(&server)
            .await;
        Mock::given(path("/pkgs/acme/bad/registry.yaml"))
            .respond_with(ResponseTemplate::new(200).set_body_string("packages: [unclosed"))
            .mount(&server)
            .await;
        let r = server_registry(&server.uri(), tmp.path());
        let e = r.lookup_by_name("acme/empty").await.unwrap_err();
        assert!(e.to_string().contains("no packages found"), "{e}");
        let e = r.lookup_by_name("acme/bad").await.unwrap_err();
        assert!(e.to_string().contains("parsing package YAML"), "{e}");
    }

    #[tokio::test]
    async fn lookup_by_command_by_repo_name() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let pkg = server_registry(&server.uri(), tmp.path())
            .lookup_by_command("fzf")
            .await
            .unwrap();
        assert_eq!(
            ("junegunn", "fzf"),
            (pkg.repo_owner.as_str(), pkg.repo_name.as_str())
        );
    }

    #[tokio::test]
    async fn lookup_by_command_binary_name_differs_from_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let pkg = server_registry(&server.uri(), tmp.path())
            .lookup_by_command("gopls")
            .await
            .unwrap();
        assert_eq!(
            ("golang", "tools"),
            (pkg.repo_owner.as_str(), pkg.repo_name.as_str())
        );
        assert_eq!("go_build", pkg.kind);
        assert_eq!("golang.org/x/tools/gopls", pkg.go_install_path);
        assert_eq!(
            vec![PackageFile {
                name: "gopls".into(),
                src: String::new()
            }],
            pkg.files
        );
    }

    #[tokio::test]
    async fn lookup_by_command_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let server = new_test_server().await;
        let e = server_registry(&server.uri(), tmp.path())
            .lookup_by_command("nonexistent-tool")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("no aqua package found"));
    }

    #[tokio::test]
    async fn caching_has_no_in_memory_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let r = Registry::with_transport(
            Arc::new(FnTransport(move |_: &str, _: &[(String, String)]| {
                c.fetch_add(1, Ordering::SeqCst);
                HttpResponse::from_bytes(200, TEST_REGISTRY_YAML)
            })),
            "http://x",
            tmp.path().join("cache"),
        );
        r.lookup_by_command("fzf").await.unwrap();
        assert_eq!(1, calls.load(Ordering::SeqCst));
        r.lookup_by_command("fzf").await.unwrap();
        assert_eq!(2, calls.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cache_fallback_on_server_error() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("registry.yaml"), TEST_REGISTRY_YAML).unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let pkg = server_registry(&server.uri(), &cache)
            .lookup_by_command("fzf")
            .await
            .unwrap();
        assert_eq!("junegunn", pkg.repo_owner);
    }

    #[tokio::test]
    async fn disk_cache_fallback_after_server_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let server = new_test_server().await;
        let uri = server.uri();
        let r = server_registry(&uri, &cache);
        r.lookup_by_command("fzf").await.unwrap();
        drop(server);
        let pkg = r.lookup_by_command("fzf").await.unwrap();
        assert_eq!("junegunn", pkg.repo_owner);
    }

    #[tokio::test]
    async fn no_cache_and_server_down_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let r = fn_registry(|_, _| HttpResponse::from_bytes(503, ""));
        let r = Registry {
            cache_dir: tmp.path().into(),
            ..r
        };
        let e = r.lookup_by_command("fzf").await.unwrap_err();
        assert_eq!("fetching registry index: HTTP 503", e.to_string());
    }

    #[tokio::test]
    async fn malformed_index_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let r = fn_registry(|_, _| HttpResponse::from_bytes(200, "packages: {bad"));
        let r = Registry {
            cache_dir: tmp.path().into(),
            ..r
        };
        let e = r.lookup_by_command("fzf").await.unwrap_err();
        assert!(e.to_string().contains("parsing registry index"), "{e}");
    }

    fn capture_auth() -> (Registry, Arc<Mutex<Option<String>>>) {
        let got = Arc::new(Mutex::new(None));
        let g = got.clone();
        let r = fn_registry(move |_, headers| {
            *g.lock().unwrap() = headers
                .iter()
                .find(|(k, _)| k == "Authorization")
                .map(|(_, v)| v.clone());
            HttpResponse::from_bytes(200, TEST_REGISTRY_YAML)
        });
        (r, got)
    }

    #[tokio::test]
    async fn sends_auth_header() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        env.set("GITHUB_TOKEN", "ghp_test_registry_token");
        let (r, got) = capture_auth();
        let r = Registry {
            cache_dir: tmp.path().into(),
            ..r
        };
        r.lookup_by_command("fzf").await.unwrap();
        assert_eq!(
            Some("Bearer ghp_test_registry_token".to_string()),
            *got.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn no_auth_header_without_token() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = testenv::lock();
        env.set("GITHUB_TOKEN", "").set("GH_TOKEN", "");
        let (r, got) = capture_auth();
        let r = Registry {
            cache_dir: tmp.path().into(),
            ..r
        };
        r.lookup_by_command("fzf").await.unwrap();
        assert_eq!(None, *got.lock().unwrap());
    }

    #[test]
    fn github_token_sources() {
        let mut env = testenv::lock();
        env.set("GITHUB_TOKEN", "ghp_test123").set("GH_TOKEN", "");
        assert_eq!("ghp_test123", github_token(), "from GITHUB_TOKEN");
        env.set("GITHUB_TOKEN", "")
            .set("GH_TOKEN", "ghp_fallback456");
        assert_eq!("ghp_fallback456", github_token(), "from GH_TOKEN");
        env.set("GITHUB_TOKEN", "ghp_primary")
            .set("GH_TOKEN", "ghp_secondary");
        assert_eq!(
            "ghp_primary",
            github_token(),
            "GITHUB_TOKEN takes precedence"
        );
        env.set("GITHUB_TOKEN", "").set("GH_TOKEN", "");
        assert_eq!("", github_token(), "empty");
    }

    #[test]
    fn set_github_auth_with_and_without_token() {
        let mut env = testenv::lock();
        env.set("GITHUB_TOKEN", "ghp_test_token");
        let mut h = Vec::new();
        set_github_auth(&mut h);
        assert_eq!(
            vec![(
                "Authorization".to_string(),
                "Bearer ghp_test_token".to_string()
            )],
            h
        );
        env.set("GITHUB_TOKEN", "").set("GH_TOKEN", "");
        let mut h = Vec::new();
        set_github_auth(&mut h);
        assert!(h.is_empty());
    }

    #[tokio::test]
    async fn latest_version_variants() {
        let mut env = testenv::lock();
        env.set("GITHUB_TOKEN", "").set("GH_TOKEN", "");
        let r = fn_registry(|url, headers| {
            assert!(headers
                .iter()
                .any(|(k, v)| k == "Accept" && v == "application/vnd.github+json"));
            if url.ends_with("/releases/latest") {
                if url.contains("/empty/") {
                    return HttpResponse::from_bytes(200, "{}");
                }
                return HttpResponse::from_bytes(200, r#"{"tag_name":"v1.2.3"}"#);
            }
            HttpResponse::from_bytes(
                200,
                r#"[{"tag_name":"other/v9"},{"tag_name":"gopls/v0.21.1"}]"#,
            )
        });
        assert_eq!("v1.2.3", r.latest_version("a", "b").await.unwrap());
        let e = r.latest_version("a", "empty").await.unwrap_err();
        assert!(e.to_string().contains("no tag_name found"));
        assert_eq!(
            "gopls/v0.21.1",
            r.latest_version_filtered("golang", "tools", "gopls/")
                .await
                .unwrap()
        );
        let e = r
            .latest_version_filtered("golang", "tools", "nope/")
            .await
            .unwrap_err();
        assert!(e.to_string().contains("with tag prefix \"nope/\""));
    }

    #[test]
    fn package_binary_name() {
        let p = Package {
            repo_name: "cli".into(),
            files: vec![PackageFile {
                name: "gh".into(),
                src: String::new(),
            }],
            ..Default::default()
        };
        assert_eq!("gh", p.binary_name());
        assert_eq!(
            "fzf",
            Package {
                repo_name: "fzf".into(),
                ..Default::default()
            }
            .binary_name()
        );
    }

    #[test]
    fn package_is_go_package() {
        for t in ["go_install", "go", "go_build"] {
            assert!(
                Package {
                    kind: t.into(),
                    ..Default::default()
                }
                .is_go_package(),
                "{t}"
            );
        }
        assert!(!Package {
            kind: "github_release".into(),
            ..Default::default()
        }
        .is_go_package());
        assert!(!Package::default().is_go_package());
    }

    #[test]
    fn provides_command_table() {
        let f = |names: &[&str]| {
            names
                .iter()
                .map(|n| PackageFile {
                    name: n.to_string(),
                    src: String::new(),
                })
                .collect()
        };
        let cases = [
            (
                "match in files",
                Package {
                    files: f(&["gopls"]),
                    ..Default::default()
                },
                "gopls",
                true,
            ),
            (
                "no match in files",
                Package {
                    files: f(&["gopls"]),
                    ..Default::default()
                },
                "other",
                false,
            ),
            (
                "no files",
                Package {
                    repo_name: "fzf".into(),
                    ..Default::default()
                },
                "fzf",
                false,
            ),
            (
                "second file matches",
                Package {
                    files: f(&["gh", "gh-cli"]),
                    ..Default::default()
                },
                "gh-cli",
                true,
            ),
        ];
        for (name, pkg, cmd, want) in cases {
            assert_eq!(want, provides_command(&pkg, cmd), "{name}");
        }
    }
}
