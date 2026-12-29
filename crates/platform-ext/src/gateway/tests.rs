//! Port of docker-agent `pkg/gateway/catalog_test.go` and
//! `catalog_cache_test.go` (scenarios run against a wiremock server).

use std::sync::atomic::{AtomicUsize, Ordering};

use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const ETAG_V1: &str = "\"v1\"";
const ETAG_V2: &str = "\"v2\"";
const BODY_V1: &str = r#"{"registry":{"fetch":{"type":"server"}}}"#;
const BODY_V2: &str =
    r#"{"registry":{"fetch":{"type":"server"},"github-official":{"type":"server"}}}"#;

fn srv(kind: &str) -> Server {
    Server {
        kind: kind.into(),
        ..Default::default()
    }
}
fn v1() -> Catalog {
    [("fetch".to_string(), srv("server"))].into()
}
fn v2() -> Catalog {
    [
        ("fetch".to_string(), srv("server")),
        ("github-official".to_string(), srv("server")),
    ]
    .into()
}

fn test_catalog() -> Catalog {
    let mut c = Catalog::new();
    c.insert(
        "github-official".into(),
        Server {
            kind: "server".into(),
            secrets: vec![Secret {
                name: "github.personal_access_token".into(),
                env: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    c.insert("fetch".into(), srv("server"));
    c.insert(
        "apify".into(),
        Server {
            kind: "remote".into(),
            secrets: vec![Secret {
                name: "apify.token".into(),
                env: "APIFY_TOKEN".into(),
                ..Default::default()
            }],
            remote: Remote {
                url: "https://mcp.apify.com".into(),
                transport_type: "streamable-http".into(),
            },
        },
    );
    c
}

fn ctx() -> Context {
    with_loader(&Context::background(), Loader::new_static(test_catalog()))
}

#[tokio::test]
async fn required_env_vars_local_and_remote() {
    let s = required_env_vars(&ctx(), "github-official").await.unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].env, "GITHUB_PERSONAL_ACCESS_TOKEN");
    assert_eq!(s[0].name, "github.personal_access_token");
    assert!(required_env_vars(&ctx(), "apify").await.unwrap().is_empty());
}

#[tokio::test]
async fn server_spec_cases() {
    assert_eq!(server_spec(&ctx(), "fetch").await.unwrap().kind, "server");
    let r = server_spec(&ctx(), "apify").await.unwrap();
    assert_eq!(
        (
            r.kind.as_str(),
            r.remote.url.as_str(),
            r.remote.transport_type.as_str()
        ),
        ("remote", "https://mcp.apify.com", "streamable-http")
    );
    assert!(server_spec(&ctx(), "nonexistent")
        .await
        .unwrap_err()
        .contains("not found in MCP catalog"));
}

#[test]
fn parse_server_ref_strips_prefix() {
    assert_eq!(
        parse_server_ref("docker:github-official"),
        "github-official"
    );
    assert_eq!(parse_server_ref("github-official"), "github-official");
}

#[test]
fn save_and_load_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("nested").join(CATALOG_CACHE_FILE_NAME);
    save_to_disk(&p, &test_catalog(), "W/\"abc\"");
    let c = load_from_disk(&p);
    assert_eq!(c.catalog, Some(test_catalog()));
    assert_eq!(c.etag, "W/\"abc\"");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn load_from_disk_missing_or_malformed_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.json");
    assert_eq!(load_from_disk(&p), CachedCatalog::default());
    std::fs::write(&p, "{not json").unwrap();
    assert_eq!(load_from_disk(&p), CachedCatalog::default());
}

async fn run(server: &MockServer, cache: &Path) -> Result<Option<Catalog>, String> {
    let client = reqwest::Client::new();
    fetch_and_cache_from(
        &Context::background(),
        &client,
        &format!("{}/catalog.json", server.uri()),
        cache,
    )
    .await
}

#[tokio::test]
async fn initial_fetch_persists_catalog_and_etag() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog.json"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("ETag", ETAG_V1)
                .set_body_string(BODY_V1),
        )
        .mount(&s)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join(CATALOG_CACHE_FILE_NAME);
    assert_eq!(run(&s, &cache).await.unwrap(), Some(v1()));
    let reqs = s.received_requests().await.unwrap();
    assert!(
        reqs[0].headers.get("If-None-Match").is_none(),
        "unconditional first fetch"
    );
    let c = load_from_disk(&cache);
    assert_eq!((c.catalog, c.etag.as_str()), (Some(v1()), ETAG_V1));
}

#[tokio::test]
async fn not_modified_reuses_cache_and_refresh_updates_it() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join(CATALOG_CACHE_FILE_NAME);
    save_to_disk(&cache, &v1(), ETAG_V1);

    let s = MockServer::start().await;
    Mock::given(header("If-None-Match", ETAG_V1))
        .respond_with(ResponseTemplate::new(304))
        .up_to_n_times(1)
        .mount(&s)
        .await;
    assert_eq!(run(&s, &cache).await.unwrap(), Some(v1()));

    let s = MockServer::start().await;
    Mock::given(header("If-None-Match", ETAG_V1))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("ETag", ETAG_V2)
                .set_body_string(BODY_V2),
        )
        .mount(&s)
        .await;
    assert_eq!(run(&s, &cache).await.unwrap(), Some(v2()));
    let c = load_from_disk(&cache);
    assert_eq!((c.catalog, c.etag.as_str()), (Some(v2()), ETAG_V2));
}

#[tokio::test]
async fn stale_cache_survives_failed_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join(CATALOG_CACHE_FILE_NAME);
    save_to_disk(&cache, &v1(), ETAG_V1);
    for resp in [
        ResponseTemplate::new(500),
        ResponseTemplate::new(200).set_body_string("{not json"),
    ] {
        let s = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(resp)
            .mount(&s)
            .await;
        assert_eq!(run(&s, &cache).await.unwrap(), Some(v1()));
        let c = load_from_disk(&cache);
        assert_eq!(
            (c.catalog, c.etag.as_str()),
            (Some(v1()), ETAG_V1),
            "cache untouched"
        );
    }
}

#[tokio::test]
async fn failure_without_cache_errors_and_304_without_cache_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join(CATALOG_CACHE_FILE_NAME);
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&s)
        .await;
    let e = run(&s, &cache).await.unwrap_err();
    assert!(
        e.contains("fetching MCP catalog") && e.contains("no cached copy available"),
        "{e}"
    );

    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(304))
        .mount(&s)
        .await;
    assert_eq!(run(&s, &cache).await.unwrap(), None);
}

#[tokio::test]
async fn loader_memoizes_result_and_error() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let l = Loader::with_fetch(move |_| {
        c2.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Some(v1())) })
    });
    let ctx = with_loader(&Context::background(), l);
    for _ in 0..3 {
        assert_eq!(server_spec(&ctx, "fetch").await.unwrap().kind, "server");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let l = Loader::with_fetch(move |_| {
        c2.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("boom".to_string()) })
    });
    let ctx = with_loader(&Context::background(), l);
    for _ in 0..2 {
        assert_eq!(server_spec(&ctx, "x").await.unwrap_err(), "boom");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn loader_detaches_caller_cancellation() {
    let l = Loader::with_fetch(|ctx| {
        Box::pin(async move {
            if ctx.is_cancelled() {
                return Err("context canceled".into());
            }
            Ok(Some(v1()))
        })
    });
    let c = Context::background();
    c.cancel.cancel();
    let ctx = with_loader(&c, l);
    assert_eq!(server_spec(&ctx, "fetch").await.unwrap().kind, "server");
}

#[test]
fn default_loader_when_none_injected() {
    assert!(Arc::ptr_eq(
        &loader_from(&Context::background()),
        &default_loader()
    ));
}

#[test]
fn load_from_disk_valid_cache() {
    // Go TestLoadFromDisk/"valid cache".
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(CATALOG_CACHE_FILE_NAME);
    std::fs::write(
        &p,
        r#"{"catalog":{"fetch":{"type":"server"}},"etag":"\"v1\""}"#,
    )
    .unwrap();
    let c = load_from_disk(&p);
    assert_eq!(c.catalog, Some(v1()));
    assert_eq!(c.etag, ETAG_V1);
}

#[test]
fn save_to_disk_creates_directory_and_writes_valid_cache() {
    // Go TestSaveToDisk_createsDirectoryAndWritesValidCache.
    let dir = tempfile::tempdir().unwrap();
    let p = dir
        .path()
        .join("nested")
        .join("cache")
        .join(CATALOG_CACHE_FILE_NAME);
    save_to_disk(&p, &v1(), ETAG_V1);

    let c = load_from_disk(&p);
    assert_eq!(c.catalog, Some(v1()));
    assert_eq!(c.etag, ETAG_V1);

    // The temp file used for the atomic rename must not linger.
    let entries: Vec<_> = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        entries,
        vec![std::ffi::OsString::from(CATALOG_CACHE_FILE_NAME)]
    );
}
