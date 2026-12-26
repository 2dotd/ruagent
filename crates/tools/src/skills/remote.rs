//! Port of `pkg/skills/remote.go`: well-known skills discovery over HTTP.
//!
//! Fetches `/.well-known/skills/index.json` from a remote base URL, then
//! prefetches every listed file into the shared [`DiskCache`] so the agent
//! can read them without network requests during task execution.
//!
//! Deviations from Go (see `docs/port/skills.md`):
//! - Deviation 3: the `skillsHTTPClient` package var becomes the injected
//!   [`Http`] pair; [`load_remote_skills`] takes it explicitly and uses
//!   `http.registry` (SSRF-guarded in production).
//! - Go `filepath.Join` results for the `Skill` string fields become
//!   `Path::join` + `to_string_lossy`; on the platforms this port targets
//!   the strings are identical.
//! - The index body cap: Go reads at most `1<<20` bytes via
//!   `io.LimitReader`; the port reuses [`cache::read_limited`], which caps
//!   at limit+1 bytes (one byte past the limit is enough to detect
//!   overflow). No Go test exercises the cap; an oversized index fails to
//!   parse either way.

use std::sync::OnceLock;

use ruagent_core::Context;
use serde::Deserialize;

use crate::skills::cache::{self, DiskCache};
use crate::skills::http::Http;
use crate::skills::Skill;

/// Go's index read cap: `io.LimitReader(resp.Body, 1<<20)` (remote.go:48).
const INDEX_LIMIT: usize = 1 << 20;

/// Go `remoteIndex`: the index.json served at
/// `/.well-known/skills/index.json`. Every field defaults so a missing key
/// behaves like Go's zero value (no unmarshal error, nil/empty slice).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RemoteIndex {
    #[serde(default)]
    pub skills: Vec<RemoteSkillEntry>,
}

/// Go `remoteSkillEntry`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RemoteSkillEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub files: Vec<String>,
}

/// Go `loadRemoteSkills`: fetches skills from a remote URL per the
/// well-known skills discovery spec. It fetches
/// `/.well-known/skills/index.json`, then prefetches all listed files into
/// the given disk cache so the agent can read them without network requests
/// during task execution.
///
/// Every failure mode (fetch error, non-200, unreadable body, bad JSON)
/// degrades to "no skills" with a warn log: a broken remote source must not
/// break the rest of the Load family.
pub async fn load_remote_skills(
    ctx: &Context,
    http: &Http,
    base_url: &str,
    cache: &DiskCache,
) -> Vec<Skill> {
    // Go: strings.TrimRight(baseURL, "/")
    let base_url = base_url.trim_end_matches('/');
    let index_url = format!("{base_url}/.well-known/skills/index.json");

    tracing::debug!(url = %index_url, "Fetching remote skills index");

    // Go: httpGet(ctx, indexURL) via the skillsHTTPClient package var.
    let mut resp = match cache::http_get(ctx, &http.registry, &index_url).await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::warn!(
                url = %index_url,
                error = %e,
                "Failed to fetch remote skills index"
            );
            return Vec::new();
        }
    };

    if resp.status() != reqwest::StatusCode::OK {
        tracing::warn!(
            url = %index_url,
            status = %resp.status(),
            "Remote skills index returned non-OK status"
        );
        return Vec::new();
    }

    // Go: io.ReadAll(io.LimitReader(resp.Body, 1<<20))
    let body = match cache::read_limited(&mut resp, INDEX_LIMIT).await {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!(
                url = %index_url,
                error = %e,
                "Failed to read remote skills index"
            );
            return Vec::new();
        }
    };

    let index: RemoteIndex = match serde_json::from_slice(&body) {
        Ok(index) => index,
        Err(e) => {
            tracing::warn!(
                url = %index_url,
                error = %e,
                "Failed to parse remote skills index"
            );
            return Vec::new();
        }
    };

    let mut skills = Vec::new();
    for entry in index.skills {
        if entry.name.is_empty() || entry.description.is_empty() {
            continue;
        }
        if !is_valid_skill_name(&entry.name) {
            tracing::warn!(
                url = %base_url,
                name = %entry.name,
                "Skipping remote skill with invalid name"
            );
            continue;
        }

        let cache_dir = cache.cache_dir(base_url, &entry.name);
        prefetch_files(ctx, http, cache, base_url, &entry.name, &entry.files).await;

        skills.push(Skill {
            name: entry.name,
            description: entry.description,
            // Go: filepath.Join(cacheDir, "SKILL.md")
            file_path: cache_dir.join("SKILL.md").to_string_lossy().into_owned(),
            base_dir: cache_dir.to_string_lossy().into_owned(),
            files: entry.files,
            ..Default::default()
        });
    }

    tracing::debug!(url = %base_url, count = skills.len(), "Loaded remote skills");
    skills
}

/// Go `prefetchFiles`: downloads all files listed in the index for a skill,
/// storing them in the disk cache. Files already in cache (and not expired)
/// are skipped.
async fn prefetch_files(
    ctx: &Context,
    http: &Http,
    cache: &DiskCache,
    base_url: &str,
    skill_name: &str,
    files: &[String],
) {
    for file in files {
        if !is_valid_file_path(file) {
            tracing::debug!(
                skill = skill_name,
                file = %file,
                "Skipping invalid file path in skill"
            );
            continue;
        }

        let (_, hit) = cache.get(base_url, skill_name, file);
        if hit {
            continue;
        }

        let file_url = format!("{base_url}/.well-known/skills/{skill_name}/{file}");
        if let Err(e) = cache
            .fetch_and_store(ctx, http, base_url, skill_name, file, &file_url)
            .await
        {
            tracing::warn!(
                skill = skill_name,
                file = %file,
                error = %e,
                "Failed to prefetch skill file"
            );
        }
    }
}

/// Go `isValidFilePath`: checks a relative file path from the index for
/// safety. Rejects absolute paths, parent traversals, and characters that
/// are not safe in both filesystem paths and URL path segments.
fn is_valid_file_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains("..") {
        return false;
    }
    for c in path.chars() {
        // Go: c < 0x20 || c > 0x7E — printable ASCII only.
        if !('\u{20}'..='\u{7e}').contains(&c) {
            return false;
        }
        // Go: strings.ContainsRune(`\?#[]`, c)
        if matches!(c, '\\' | '?' | '#' | '[' | ']') {
            return false;
        }
    }
    true
}

/// Go `skillNameRe`: matches a safe single path component: ASCII letters,
/// digits, '.', '-' or '_', not starting with '.', 1-128 chars.
///
/// Skill names from a remote index are used both as a filesystem path
/// component (cache_dir(baseURL, urlHash, skillName)) and as a URL path
/// segment, so anything fancier than this conservative set is unsafe.
fn skill_name_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$").unwrap()
    })
}

/// Go `isValidSkillName`.
pub(crate) fn is_valid_skill_name(name: &str) -> bool {
    skill_name_re().is_match(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn ctx() -> Context {
        Context::background()
    }

    /// The valid-index fixture from Go remote_test.go
    /// TestLoadRemoteSkills/"valid index with skills and prefetch".
    const VALID_INDEX: &str = r#"{
        "skills": [
            {
                "name": "docker-build",
                "description": "Build Docker images",
                "files": ["SKILL.md", "references/COMMANDS.md"]
            },
            {
                "name": "k8s-deploy",
                "description": "Deploy to Kubernetes",
                "files": ["SKILL.md"]
            }
        ]
    }"#;

    // Go remote_test.go TestLoadRemoteSkills — 10 subtests. Go runs them
    // sequentially under the (parallel) parent test; the port keeps the same
    // order, one labeled block per t.Run.
    #[tokio::test]
    async fn test_load_remote_skills() {
        // t.Run("valid index with skills and prefetch")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/index.json"))
                .respond_with(ResponseTemplate::new(200).set_body_string(VALID_INDEX))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/docker-build/SKILL.md"))
                .respond_with(ResponseTemplate::new(200).set_body_string("# Docker Build"))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path(
                    "/.well-known/skills/docker-build/references/COMMANDS.md",
                ))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    "# Docker Commands Reference",
                ))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/k8s-deploy/SKILL.md"))
                .respond_with(ResponseTemplate::new(200).set_body_string("# K8s Deploy"))
                .mount(&srv)
                .await;
            // Go's default branch is http.NotFound; wiremock's documented
            // default for unmatched requests is also 404, so nothing more
            // to mount.

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;

            assert_eq!(skills.len(), 2);

            assert_eq!(skills[0].name, "docker-build");
            assert_eq!(skills[0].description, "Build Docker images");
            assert_eq!(
                skills[0].files,
                ["SKILL.md".to_string(), "references/COMMANDS.md".to_string()]
            );

            // Verify SKILL.md was prefetched to disk.
            let skill_md = std::fs::read_to_string(&skills[0].file_path).unwrap();
            assert_eq!(skill_md, "# Docker Build");

            // Verify reference file was prefetched.
            let ref_file = Path::new(&skills[0].base_dir)
                .join("references")
                .join("COMMANDS.md");
            let ref_content = std::fs::read_to_string(ref_file).unwrap();
            assert_eq!(ref_content, "# Docker Commands Reference");

            assert_eq!(skills[1].name, "k8s-deploy");
        }

        // t.Run("trailing slash on base URL")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/index.json"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"skills": [{"name": "test", "description": "Test skill", "files": ["SKILL.md"]}]}"#,
                ))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/test/SKILL.md"))
                .respond_with(ResponseTemplate::new(200).set_body_string("# Test"))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            // Go: srv.URL + "/" — trim_end_matches('/') must absorb it.
            let skills = load_remote_skills(
                &ctx(),
                &Http::for_tests(),
                &format!("{}/", srv.uri()),
                &cache,
            )
            .await;
            assert_eq!(skills.len(), 1);

            let content = std::fs::read_to_string(&skills[0].file_path).unwrap();
            assert_eq!(content, "# Test");
        }

        // t.Run("empty skills array")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"skills": []}"#))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert!(skills.is_empty());
        }

        // t.Run("skips entries with missing name")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"skills": [{"name": "", "description": "No name", "files": ["SKILL.md"]}]}"#,
                ))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert!(skills.is_empty());
        }

        // t.Run("skips entries with missing description")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"skills": [{"name": "test", "description": "", "files": ["SKILL.md"]}]}"#,
                ))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert!(skills.is_empty());
        }

        // t.Run("server returns 404") — Go uses http.NotFoundHandler(); a
        // wiremock server with no mounted mocks returns its documented
        // default 404 for every request.
        {
            let srv = MockServer::start().await;
            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert!(skills.is_empty());
        }

        // t.Run("server returns invalid JSON")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert!(skills.is_empty());
        }

        // t.Run("unreachable server") — Go: http://127.0.0.1:1 (nothing
        // listening; connection refused).
        {
            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills = load_remote_skills(
                &ctx(),
                &Http::for_tests(),
                "http://127.0.0.1:1",
                &cache,
            )
            .await;
            assert!(skills.is_empty());
        }

        // t.Run("uses cached files instead of re-fetching") — Go counts
        // handler invocations with a fetchCount var; the port counts via
        // wiremock's recorded requests (recorded before the response is
        // generated, so the counts are race-free once a load returns).
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/index.json"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"skills": [{"name": "cached-skill", "description": "Cached", "files": ["SKILL.md"]}]}"#,
                ))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/cached-skill/SKILL.md"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .append_header("cache-control", "max-age=3600")
                        .set_body_string("# Cached Skill"),
                )
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let http = Http::for_tests();

            // First load: index.json + SKILL.md.
            let skills1 = load_remote_skills(&ctx(), &http, &srv.uri(), &cache).await;
            assert_eq!(skills1.len(), 1);
            assert_eq!(srv.received_requests().await.unwrap().len(), 2);

            // Second load — SKILL.md should be cached: only index.json
            // re-fetched, SKILL.md from cache.
            let skills2 = load_remote_skills(&ctx(), &http, &srv.uri(), &cache).await;
            assert_eq!(skills2.len(), 1);
            assert_eq!(srv.received_requests().await.unwrap().len(), 3);
        }

        // t.Run("skips invalid file paths")
        {
            let srv = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/index.json"))
                .respond_with(ResponseTemplate::new(200).set_body_string(
                    r#"{"skills": [{"name": "test", "description": "Test", "files": ["SKILL.md", "../../../etc/passwd", "/absolute/path"]}]}"#,
                ))
                .mount(&srv)
                .await;
            Mock::given(method("GET"))
                .and(path("/.well-known/skills/test/SKILL.md"))
                .respond_with(ResponseTemplate::new(200).set_body_string("# Test"))
                .mount(&srv)
                .await;

            let dir = tempfile::tempdir().unwrap();
            let cache = DiskCache::new(dir.path());
            let skills =
                load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;
            assert_eq!(skills.len(), 1);
            // Only SKILL.md should have been fetched, not the malicious
            // paths: index + one file and nothing else. (Go leaves this as
            // a comment; the count assert makes it real.)
            assert_eq!(srv.received_requests().await.unwrap().len(), 2);
        }
    }

    // Go remote_test.go TestRemoteIndex_JSONParsing.
    #[test]
    fn test_remote_index_json_parsing() {
        let input = r#"{
            "skills": [
                {
                    "name": "test-skill",
                    "description": "A test skill",
                    "files": ["SKILL.md", "README.md", "templates/"]
                }
            ]
        }"#;

        let idx: RemoteIndex = serde_json::from_str(input).unwrap();
        assert_eq!(idx.skills.len(), 1);
        assert_eq!(idx.skills[0].name, "test-skill");
        assert_eq!(idx.skills[0].description, "A test skill");
        assert_eq!(
            idx.skills[0].files,
            ["SKILL.md", "README.md", "templates/"]
        );
    }

    // Go remote_test.go TestIsValidFilePath (12 subcases).
    #[test]
    fn test_is_valid_file_path() {
        let cases = [
            ("SKILL.md", true),
            ("references/FORMS.md", true),
            ("scripts/extract.py", true),
            ("assets/config.template.yaml", true),
            ("", false),
            ("/absolute/path", false),
            ("../escape", false),
            ("sub/../escape", false),
            ("back\\slash", false),
            ("query?param", false),
            ("hash#fragment", false),
            ("bracket[0]", false),
        ];
        for (path, valid) in cases {
            assert_eq!(is_valid_file_path(path), valid, "path: {path:?}");
        }
    }

    // Go remote_test.go TestIsValidSkillName (14 subcases).
    #[test]
    fn test_is_valid_skill_name() {
        let cases = [
            ("docker-build", true),
            ("k8s_deploy", true),
            ("My.Skill", true),
            ("abc123", true),
            ("", false),
            (".", false),
            ("..", false),
            (".hidden", false),
            ("../escape", false),
            ("with/slash", false),
            ("with\\slash", false),
            ("with space", false),
            ("with:colon", false),
            ("evil?name", false),
        ];
        for (name, valid) in cases {
            assert_eq!(is_valid_skill_name(name), valid, "name: {name:?}");
        }
    }

    // Go remote_test.go
    // TestLoadRemoteSkills_RejectsSkillNameTraversal: a hostile remote
    // index cannot use the skill name to place cache files outside the
    // cache directory.
    #[tokio::test]
    async fn test_load_remote_skills_rejects_skill_name_traversal() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/.well-known/skills/index.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"skills": [
                {"name": "../evil",   "description": "d", "files": ["SKILL.md"]},
                {"name": "a/b",      "description": "d", "files": ["SKILL.md"]},
                {"name": ".hidden",  "description": "d", "files": ["SKILL.md"]},
                {"name": "ok-skill", "description": "d", "files": ["SKILL.md"]}
            ]}"#))
            .mount(&srv)
            .await;
        // Go's default branch: any per-file request succeeds so the test can
        // detect it happening.
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("# payload"))
            .mount(&srv)
            .await;

        let cache_base = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(cache_base.path());
        let skills =
            load_remote_skills(&ctx(), &Http::for_tests(), &srv.uri(), &cache).await;

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "ok-skill");

        // Nothing should have been written outside the cache base directory.
        let parent = cache_base.path().parent().unwrap();
        for entry in std::fs::read_dir(parent).unwrap() {
            let name = entry.unwrap().file_name();
            assert_ne!(name.to_string_lossy(), "evil", "cache escape via skill name");
        }
        // Edge case beyond Go: cacheBase/<hash>/../evil normalizes to
        // cacheBase/evil, i.e. *inside* the cache base — assert that too,
        // since the parent-only check would miss it.
        for entry in std::fs::read_dir(cache_base.path()).unwrap() {
            let name = entry.unwrap().file_name();
            assert_ne!(name.to_string_lossy(), "evil", "cache escape via skill name");
        }
    }
}