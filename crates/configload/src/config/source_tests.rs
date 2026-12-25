//! Port of `pkg/config/sources_test.go`. Each test uses its own cache dir
//! instead of mutating the global data dir (Go `paths.SetDataDir`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_platform::environment::{MapEnvProvider, NoEnvProvider};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;

fn ctx() -> Context {
    Context::background()
}

async fn serve(f: impl Fn(&Request) -> ResponseTemplate + Send + Sync + 'static) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(f).mount(&server).await;
    server
}

fn test_source(url: &str, env: Option<DynProvider>) -> (UrlSource, TempDir) {
    let dir = TempDir::new().unwrap();
    (UrlSource::new_for_test(url, env, dir.path()), dir)
}

fn cache_path(src: &UrlSource) -> PathBuf {
    src.cache_dir().join(hash_url(&src.url))
}

fn sidecar(src: &UrlSource, ext: &str) -> PathBuf {
    PathBuf::from(format!("{}{ext}", cache_path(src).display()))
}

fn prime(src: &UrlSource, data: &[u8], etag: Option<&str>) {
    std::fs::create_dir_all(src.cache_dir()).unwrap();
    std::fs::write(cache_path(src), data).unwrap();
    if let Some(e) = etag {
        std::fs::write(sidecar(src, ".etag"), e).unwrap();
    }
}

fn env(pairs: &[(&str, &str)]) -> Option<DynProvider> {
    Some(Arc::new(MapEnvProvider::new(pairs.iter().copied())))
}

fn closed_port_url() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    format!("http://127.0.0.1:{port}/config.yaml")
}

#[tokio::test]
async fn test_url_source_read() {
    let server = serve(|_| ResponseTemplate::new(200).set_body_string("test content")).await;
    let (src, _d) = test_source(&server.uri(), None);
    assert_eq!(src.name(), server.uri());
    assert!(src.parent_dir().is_empty());
    assert_eq!(src.read(&ctx()).await.unwrap(), b"test content");
}

#[tokio::test]
async fn test_url_source_read_size_limit() {
    let max = configsize::MAX_BYTES as usize;
    for (name, size, want_err) in [("exact boundary", max, false), ("over boundary", max + 1, true)] {
        let server = serve(move |_| {
            ResponseTemplate::new(200)
                .insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, "sha256:deadbeef")
                .set_body_bytes(vec![0u8; size])
        })
        .await;
        let (src, _d) = test_source(&server.uri(), None);
        let res = src.read(&ctx()).await;
        if want_err {
            let err = res.unwrap_err();
            assert!(err.is_too_large(), "{name}: {err}");
            assert!(!err.is_source_fetch_failed(), "{name}");
            assert!(!cache_path(&src).exists(), "{name}");
            assert!(!sidecar(&src, ".enc").exists(), "{name}");
            assert!(src.encrypted_config().is_empty(), "{name}");
        } else {
            assert_eq!(res.unwrap().len(), size, "{name}");
        }
    }
}

/// Minimal chunked server: wiremock always sends Content-Length.
async fn chunked_server(total: usize) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else { return };
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .await;
        let chunk = vec![0u8; 1 << 20];
        let mut sent = 0;
        while sent < total {
            let n = chunk.len().min(total - sent);
            let head = format!("{n:x}\r\n");
            if sock.write_all(head.as_bytes()).await.is_err()
                || sock.write_all(&chunk[..n]).await.is_err()
                || sock.write_all(b"\r\n").await.is_err()
            {
                return;
            }
            sent += n;
        }
        let _ = sock.write_all(b"0\r\n\r\n").await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn test_url_source_read_size_limit_unknown_length() {
    let url = chunked_server(configsize::MAX_BYTES as usize + 1).await;
    let (src, _d) = test_source(&url, None);
    let err = src.read(&ctx()).await.unwrap_err();
    assert!(err.is_too_large(), "{err}");
    assert!(!cache_path(&src).exists());
}

#[tokio::test]
async fn test_url_source_read_cache_size_limit() {
    let max = configsize::MAX_BYTES as usize;
    for (name, response, size, want_err) in [
        ("304 exact boundary", "304", max, false),
        ("304 over boundary", "304", max + 1, true),
        ("network over boundary", "network", max + 1, true),
        ("HTTP error over boundary", "HTTP error", max + 1, true),
    ] {
        let (_server, url) = match response {
            "304" => {
                let s = serve(|_| ResponseTemplate::new(304)).await;
                let u = s.uri();
                (Some(s), u)
            }
            "HTTP error" => {
                let s = serve(|_| ResponseTemplate::new(500)).await;
                let u = s.uri();
                (Some(s), u)
            }
            _ => (None, closed_port_url()),
        };
        let (src, _d) = test_source(&url, None);
        prime(&src, &vec![0u8; size], None);
        let res = src.read(&ctx()).await;
        if want_err {
            let err = res.unwrap_err();
            assert!(err.is_too_large(), "{name}: {err}");
            assert!(!err.is_source_fetch_failed(), "{name}");
            let len = std::fs::metadata(cache_path(&src)).unwrap().len();
            assert_eq!(len as usize, size, "{name}: rejected cache bytes must be preserved");
        } else {
            assert_eq!(res.unwrap().len(), size, "{name}");
        }
    }
}

#[tokio::test]
async fn test_url_source_read_http_error() {
    for (name, status) in [("not found", 404), ("server error", 500)] {
        let server = serve(move |_| ResponseTemplate::new(status)).await;
        let (src, _d) = test_source(&server.uri(), None);
        let err = src.read(&ctx()).await.unwrap_err();
        assert!(err.is_source_fetch_failed(), "{name}: {err}");
    }
}

#[tokio::test]
async fn test_url_source_read_http_error_message() {
    let server = serve(|_| ResponseTemplate::new(404)).await;
    let (src, _d) = test_source(&server.uri(), None);
    let err = src.read(&ctx()).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("remote source fetch failed: fetching {}: 404 Not Found", server.uri())
    );
}

#[tokio::test]
async fn test_url_source_read_connection_error() {
    let (src, _d) = test_source(&closed_port_url(), None);
    let err = src.read(&ctx()).await.unwrap_err();
    assert!(err.is_source_fetch_failed(), "{err}");
}

#[tokio::test]
async fn test_url_source_read_caches_content() {
    let server = serve(|_| {
        ResponseTemplate::new(200)
            .insert_header("ETag", "\"test-etag-caches-content\"")
            .set_body_string("test content for caching")
    })
    .await;
    let (src, _d) = test_source(&server.uri(), None);
    assert_eq!(src.read(&ctx()).await.unwrap(), b"test content for caching");
    assert_eq!(std::fs::read(cache_path(&src)).unwrap(), b"test content for caching");
    assert_eq!(
        std::fs::read_to_string(sidecar(&src, ".etag")).unwrap(),
        "\"test-etag-caches-content\""
    );
}

#[tokio::test]
async fn test_url_source_read_removes_stale_etag() {
    let server = serve(|_| ResponseTemplate::new(200).set_body_string("no etag")).await;
    let (src, _d) = test_source(&server.uri(), None);
    prime(&src, b"old", Some("\"stale\""));
    // The server ignores If-None-Match and answers 200 without an ETag.
    assert_eq!(src.read(&ctx()).await.unwrap(), b"no etag");
    assert!(!sidecar(&src, ".etag").exists());
}

#[tokio::test]
async fn test_url_source_read_uses_etag_for_conditional_request() {
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let server = serve(move |r| {
        c.fetch_add(1, Ordering::SeqCst);
        if r.headers.get("If-None-Match").and_then(|v| v.to_str().ok())
            == Some("\"test-etag-conditional\"")
        {
            return ResponseTemplate::new(304);
        }
        ResponseTemplate::new(200)
            .insert_header("ETag", "\"test-etag-conditional\"")
            .set_body_string("test content conditional")
    })
    .await;
    let (src, _d) = test_source(&server.uri(), None);
    prime(&src, b"cached content conditional", Some("\"test-etag-conditional\""));
    assert_eq!(src.read(&ctx()).await.unwrap(), b"cached content conditional");
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_url_source_read_falls_back_to_cache_on_network_error() {
    let (src, _d) = test_source(&closed_port_url(), None);
    prime(&src, b"cached content network error", None);
    assert_eq!(src.read(&ctx()).await.unwrap(), b"cached content network error");
}

#[tokio::test]
async fn test_url_source_read_falls_back_to_cache_on_http_error() {
    let server = serve(|_| ResponseTemplate::new(500)).await;
    let (src, _d) = test_source(&server.uri(), None);
    prime(&src, b"cached content http error", None);
    assert_eq!(src.read(&ctx()).await.unwrap(), b"cached content http error");
}

#[tokio::test]
async fn test_url_source_read_updates_cache_when_content_changes() {
    let content = Arc::new(Mutex::new("initial content update".to_string()));
    let c = content.clone();
    let server = serve(move |r| {
        let current = c.lock().unwrap().clone();
        let etag = format!("\"etag-{current}\"");
        if r.headers.get("If-None-Match").and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
            return ResponseTemplate::new(304);
        }
        ResponseTemplate::new(200)
            .insert_header("ETag", etag.as_str())
            .set_body_string(current)
    })
    .await;
    let (src, _d) = test_source(&server.uri(), None);
    assert_eq!(src.read(&ctx()).await.unwrap(), b"initial content update");
    *content.lock().unwrap() = "updated content update".into();
    assert_eq!(src.read(&ctx()).await.unwrap(), b"updated content update");
    assert_eq!(std::fs::read(cache_path(&src)).unwrap(), b"updated content update");
}

#[tokio::test]
async fn test_url_source_read_rejects_http() {
    let err = new_url_source("http://example.com/agent.yaml", None)
        .read(&ctx())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("only https://"), "{err}");
}

#[tokio::test]
async fn test_url_source_read_allows_localhost_http() {
    let server = serve(|_| ResponseTemplate::new(200).set_body_string("localhost content")).await;
    let url = server.uri().replace("127.0.0.1", "localhost");
    let dir = TempDir::new().unwrap();
    let src = UrlSource::new(url, None).with_cache_dir(dir.path());
    assert_eq!(src.read(&ctx()).await.unwrap(), b"localhost content");
}

#[tokio::test]
async fn test_url_source_read_rejects_non_http_schemes_on_localhost() {
    for u in [
        "ftp://localhost/agent.yaml",
        "file://localhost/agent.yaml",
        "gopher://localhost/agent.yaml",
    ] {
        let err = new_url_source(u, None).read(&ctx()).await.unwrap_err();
        assert!(err.to_string().contains("only https://"), "{u}: {err}");
    }
}

#[tokio::test]
async fn test_url_source_read_localhost_rejects_non_localhost_redirect() {
    let server = serve(|_| {
        ResponseTemplate::new(302).insert_header("Location", "http://169.254.169.254/latest/meta-data/")
    })
    .await;
    let url = server.uri().replace("127.0.0.1", "localhost");
    let dir = TempDir::new().unwrap();
    let src = UrlSource::new(url, None).with_cache_dir(dir.path());
    let err = src.read(&ctx()).await.unwrap_err();
    assert!(err.to_string().contains("non-localhost"), "{err}");
}

#[tokio::test]
async fn test_url_source_read_rejects_local_addresses() {
    for raw in [
        "https://127.0.0.1/agent.yaml",
        "https://[::1]/agent.yaml",
        "https://10.0.0.1/agent.yaml",
        "https://192.168.1.1/agent.yaml",
        "https://169.254.169.254/agent.yaml",
        "https://0.0.0.0/agent.yaml",
    ] {
        let dir = TempDir::new().unwrap();
        let src = UrlSource::new(raw, None).with_cache_dir(dir.path());
        let err = src.read(&ctx()).await.unwrap_err();
        assert!(err.to_string().contains("non-public address"), "{raw}: {err}");
    }
}

#[test]
fn test_is_url_reference() {
    for (input, want) in [
        ("http://example.com/agent.yaml", true),
        ("https://example.com/agent.yaml", true),
        ("https://example.com:8080/path", true),
        ("/path/to/agent.yaml", false),
        ("./agent.yaml", false),
        ("docker.io/myorg/agent:v1", false),
        ("ftp://example.com/agent.yaml", false),
        ("", false),
    ] {
        assert_eq!(is_url_reference(input), want, "{input}");
    }
}

#[tokio::test]
async fn test_url_source_read_with_github_auth() {
    let auth = Arc::new(Mutex::new(None::<String>));
    let a = auth.clone();
    let server = serve(move |r| {
        *a.lock().unwrap() = r
            .headers
            .get("Authorization")
            .map(|v| v.to_str().unwrap().to_string());
        ResponseTemplate::new(200).set_body_string("test content")
    })
    .await;
    // 127.0.0.1 is a trusted Docker host, so only GITHUB_TOKEN is offered.
    let (src, _d) = test_source(&server.uri(), env(&[("GITHUB_TOKEN", "test-token-123")]));
    src.read(&ctx()).await.unwrap();
    assert!(auth.lock().unwrap().is_none(), "non-GitHub URLs should not receive auth header");

    for host in GITHUB_HOSTS {
        let url = format!("{}/{host}/path/to/file", server.uri());
        let (src, _d) = test_source(&url, env(&[("GITHUB_TOKEN", "test-token-456")]));
        src.read(&ctx()).await.unwrap();
        assert!(auth.lock().unwrap().is_none(), "{host} only in path must not get auth");
    }
}

#[tokio::test]
async fn test_github_token_sent_to_github_hosts() {
    let e = env(&[("GITHUB_TOKEN", "tok")]).unwrap();
    for host in GITHUB_HOSTS {
        let src = UrlSource::new(format!("https://{host}/a.yaml"), None);
        assert_eq!(src.github_token(&ctx(), &e).await.as_deref(), Some("tok"), "{host}");
    }
    let empty = env(&[("GITHUB_TOKEN", "")]).unwrap();
    let src = UrlSource::new("https://github.com/a.yaml", None);
    assert!(src.github_token(&ctx(), &empty).await.is_none());
}

#[test]
fn test_is_github_url() {
    for (u, want) in [
        ("https://github.com/owner/repo/blob/main/agent.yaml", true),
        ("https://raw.githubusercontent.com/owner/repo/main/agent.yaml", true),
        ("https://gist.githubusercontent.com/owner/gist-id/raw/file.yaml", true),
        ("http://github.com/owner/repo", true),
        ("https://example.com/agent.yaml", false),
        ("https://gitlab.com/owner/repo/agent.yaml", false),
        ("http://localhost:8080/agent.yaml", false),
        ("", false),
        ("https://evil.com/github.com/file.yaml", false),
        ("https://notgithub.com/file.yaml", false),
        ("https://github.com.attacker.com/file.yaml", false),
        ("https://fakegithub.com/owner/repo/agent.yaml", false),
        ("https://raw.githubusercontent.com.evil.com/file", false),
        ("https://attacker.com?redirect=github.com", false),
    ] {
        assert_eq!(is_github_url(u), want, "{u}");
    }
}

#[test]
fn test_is_trusted_docker_url() {
    for (u, want) in [
        ("https://docker.com/some/path", true),
        ("https://desktop.docker.com/mcp/catalog/v3/catalog.yaml", true),
        ("https://api.docker.com/events/v1/track", true),
        ("https://api-stage.docker.com/events/v1/track", true),
        ("https://hub.docker.com/mcp/server", true),
        ("https://sub.sub.docker.com/path", true),
        ("http://localhost:8080/agent.yaml", true),
        ("https://localhost/agent.yaml", true),
        ("http://127.0.0.1:8080/agent.yaml", true),
        ("http://[::1]:8080/agent.yaml", true),
        ("https://example.com/agent.yaml", false),
        ("https://github.com/docker/repo", false),
        ("", false),
        ("http://docker.com/path", false),
        ("http://desktop.docker.com/agent.yaml", false),
        ("ftp://docker.com/file.yaml", false),
        ("ftp://localhost/file.yaml", false),
        ("https://evil.com/docker.com/file.yaml", false),
        ("https://notdocker.com/file.yaml", false),
        ("https://docker.com.attacker.com/file.yaml", false),
        ("https://fakedocker.com/agent.yaml", false),
        ("https://attacker.com?redirect=docker.com", false),
        ("https://my-docker.com/agent.yaml", false),
        ("https://xdocker.com/agent.yaml", false),
    ] {
        assert_eq!(is_trusted_docker_url(u), want, "{u}");
    }
}

#[tokio::test]
async fn test_url_source_read_with_docker_auth_localhost_url() {
    let auth = Arc::new(Mutex::new(None::<String>));
    let a = auth.clone();
    let server = serve(move |r| {
        *a.lock().unwrap() = r
            .headers
            .get("Authorization")
            .map(|v| v.to_str().unwrap().to_string());
        ResponseTemplate::new(200).set_body_string("test content")
    })
    .await;
    let (src, _d) = test_source(&server.uri(), env(&[(DOCKER_DESKTOP_TOKEN_ENV, "docker-jwt-token")]));
    src.read(&ctx()).await.unwrap();
    assert_eq!(auth.lock().unwrap().as_deref(), Some("Bearer docker-jwt-token"));

    *auth.lock().unwrap() = None;
    let (src, _d) = test_source(&server.uri(), Some(Arc::new(NoEnvProvider::new())));
    src.read(&ctx()).await.unwrap();
    assert!(auth.lock().unwrap().is_none(), "should not add auth header when token is missing");

    let (src, _d) = test_source(&server.uri(), None);
    src.read(&ctx()).await.unwrap();
    assert!(auth.lock().unwrap().is_none(), "should not add auth header without env provider");
}

#[tokio::test]
async fn test_url_source_add_docker_auth() {
    let jwt = || env(&[(DOCKER_DESKTOP_TOKEN_ENV, "my-jwt")]);
    let none: Option<DynProvider> = Some(Arc::new(NoEnvProvider::new()));
    let cases: Vec<(&str, &str, Option<DynProvider>, Option<&str>)> = vec![
        ("docker.com URL with token", "https://docker.com/agent.yaml", jwt(), Some("my-jwt")),
        ("subdomain of docker.com with token", "https://desktop.docker.com/mcp/catalog.yaml", jwt(), Some("my-jwt")),
        ("localhost with token", "http://localhost:8080/v1/models", jwt(), Some("my-jwt")),
        ("127.0.0.1 with token", "http://127.0.0.1:9090/agent.yaml", jwt(), Some("my-jwt")),
        ("IPv6 loopback with token", "http://[::1]:9090/agent.yaml", jwt(), Some("my-jwt")),
        ("non-docker URL with token", "https://example.com/agent.yaml", jwt(), None),
        ("docker.com URL without token", "https://desktop.docker.com/agent.yaml", none.clone(), None),
        ("localhost without token", "http://localhost:8080/agent.yaml", none, None),
        ("docker.com URL without env provider", "https://desktop.docker.com/agent.yaml", None, None),
        ("docker.com as subdomain of attacker", "https://docker.com.attacker.com/agent.yaml", jwt(), None),
        ("plain HTTP to docker.com is rejected", "http://docker.com/agent.yaml", jwt(), None),
    ];
    for (name, url, e, want) in cases {
        let src = UrlSource::new(url, e.clone());
        let got = match &e {
            Some(e) => src.docker_token(&ctx(), e).await,
            None => None,
        };
        assert_eq!(got.as_deref(), want, "{name}");
    }
}

#[test]
fn test_is_localhost_http_host() {
    for (h, want) in [
        ("localhost", true),
        ("LOCALHOST", true),
        ("localhost.", true),
        ("LOCALHOST.", true),
        ("evil.localhost", false),
        ("sub.localhost", false),
        ("notlocalhost", false),
        ("localhost.evil.com", false),
        ("", false),
    ] {
        assert_eq!(is_localhost_http_host(h), want, "{h}");
    }
}

const TEST_CONFIG_BODY: &str = "version: \"2\"\n";

/// Stripped bodies are re-encoded; serde_yaml quotes differently from goccy.
fn assert_yaml_eq(got: &[u8], want: &str) {
    let g: serde_yaml::Value = serde_yaml::from_slice(got).unwrap();
    let w: serde_yaml::Value = serde_yaml::from_str(want).unwrap();
    assert_eq!(g, w);
}

fn config_with_encrypted(enc: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, encrypted_config_digest(enc).as_str())
        .set_body_string(format!("{TEST_CONFIG_BODY}encrypted_agent_config: {enc}\n"))
}

fn header<'a>(r: &'a Request, name: &str) -> Option<&'a str> {
    r.headers.get(name).and_then(|v| v.to_str().ok())
}

#[tokio::test]
async fn test_url_source_captures_encrypted_config_field() {
    let got = Arc::new(Mutex::new(String::new()));
    let g = got.clone();
    let server = serve(move |r| {
        *g.lock().unwrap() = r
            .url
            .query_pairs()
            .find(|(k, _)| k == "sendEncrypted")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        config_with_encrypted("ENCRYPTED-BLOB")
    })
    .await;
    let (src, _d) = test_source(&server.uri(), None);
    let data = String::from_utf8(src.read(&ctx()).await.unwrap()).unwrap();
    assert!(!data.contains("encrypted_agent_config"), "{data}");
    assert!(data.contains("version:"), "{data}");
    let ecs = src.as_encrypted_config_source().expect("urlSource implements EncryptedConfigSource");
    assert_eq!(ecs.encrypted_config(), "ENCRYPTED-BLOB");
    assert_eq!(*got.lock().unwrap(), "true");
}

#[test]
fn test_url_with_send_encrypted() {
    let out = url_with_send_encrypted("https://api.docker.com/gordon-agent?gordonTag=v15&origin=desktop").unwrap();
    let u = Url::parse(&out).unwrap();
    let q: BTreeMap<_, _> = u.query_pairs().into_owned().collect();
    assert_eq!(q["sendEncrypted"], "true");
    assert_eq!(q["gordonTag"], "v15");
    assert_eq!(q["origin"], "desktop");

    let out = url_with_send_encrypted("https://api.docker.com/gordon-agent?sendEncrypted=false").unwrap();
    let u = Url::parse(&out).unwrap();
    let vals: Vec<_> = u.query_pairs().filter(|(k, _)| k == "sendEncrypted").collect();
    assert_eq!(vals.len(), 1);
    assert_eq!(vals[0].1, "true");
}

#[tokio::test]
async fn test_url_source_no_encrypted_config_raw_yaml() {
    let server = serve(|_| ResponseTemplate::new(200).set_body_string(TEST_CONFIG_BODY)).await;
    let (src, _d) = test_source(&server.uri(), None);
    assert_eq!(src.read(&ctx()).await.unwrap(), TEST_CONFIG_BODY.as_bytes());
    assert!(src.encrypted_config().is_empty());
}

#[tokio::test]
async fn test_url_source_untrusted_host_keeps_field() {
    let dir = TempDir::new().unwrap();
    let src = UrlSource::new_for_test("https://example.com/a.yaml", None, dir.path());
    let body = format!("{TEST_CONFIG_BODY}encrypted_agent_config: X\n").into_bytes();
    let out = src.capture_encrypted_config_from_body(body.clone(), &dir.path().join("e"));
    assert_eq!(out, body);
    assert!(src.encrypted_config().is_empty());
}

#[tokio::test]
async fn test_url_source_recovers_encrypted_config_from_304() {
    const ENC: &str = "ENCRYPTED-BLOB";
    const ETAG: &str = "sha256:abc";
    let server = serve(|r| {
        if header(r, "If-None-Match") == Some(ETAG) {
            return ResponseTemplate::new(304)
                .insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, encrypted_config_digest(ENC).as_str());
        }
        config_with_encrypted(ENC).insert_header("ETag", ETAG)
    })
    .await;
    let dir = TempDir::new().unwrap();
    let src1 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    src1.read(&ctx()).await.unwrap();
    assert_eq!(src1.encrypted_config(), ENC);

    let src2 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    assert_yaml_eq(&src2.read(&ctx()).await.unwrap(), TEST_CONFIG_BODY);
    assert_eq!(src2.encrypted_config(), ENC, "encrypted config must be recovered from cache on a 304");
}

#[tokio::test]
async fn test_url_source_self_heals_on_304_without_cached_config() {
    const ENC: &str = "ENCRYPTED-BLOB";
    const ETAG: &str = "sha256:abc";
    let not_modified = Arc::new(AtomicUsize::new(0));
    let forced = Arc::new(AtomicUsize::new(0));
    let (nm, fo) = (not_modified.clone(), forced.clone());
    let server = serve(move |r| {
        if header(r, "Cache-Control") == Some("no-cache") {
            fo.fetch_add(1, Ordering::SeqCst);
            return config_with_encrypted(ENC).insert_header("ETag", ETAG);
        }
        if header(r, "If-None-Match") == Some(ETAG) {
            nm.fetch_add(1, Ordering::SeqCst);
            return ResponseTemplate::new(304)
                .insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, encrypted_config_digest(ENC).as_str());
        }
        config_with_encrypted(ENC).insert_header("ETag", ETAG)
    })
    .await;
    let dir = TempDir::new().unwrap();
    let src1 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    src1.read(&ctx()).await.unwrap();
    std::fs::remove_file(sidecar(&src1, ".enc")).unwrap();

    let src2 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    assert_yaml_eq(&src2.read(&ctx()).await.unwrap(), TEST_CONFIG_BODY);
    assert_eq!(src2.encrypted_config(), ENC, "self-heal must recover the encrypted config");
    assert_eq!(not_modified.load(Ordering::SeqCst), 1);
    assert_eq!(forced.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_url_source_self_heals_on_304_digest_mismatch() {
    const STALE: &str = "OLD-BLOB";
    const FRESH: &str = "NEW-BLOB";
    const ETAG: &str = "sha256:abc";
    let forced = Arc::new(AtomicUsize::new(0));
    let fo = forced.clone();
    let server = serve(move |r| {
        if header(r, "Cache-Control") == Some("no-cache") {
            fo.fetch_add(1, Ordering::SeqCst);
            return config_with_encrypted(FRESH).insert_header("ETag", ETAG);
        }
        if header(r, "If-None-Match") == Some(ETAG) {
            return ResponseTemplate::new(304)
                .insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, encrypted_config_digest(FRESH).as_str());
        }
        config_with_encrypted(STALE).insert_header("ETag", ETAG)
    })
    .await;
    let dir = TempDir::new().unwrap();
    let src1 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    src1.read(&ctx()).await.unwrap();
    assert_eq!(src1.encrypted_config(), STALE);

    let src2 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    src2.read(&ctx()).await.unwrap();
    assert_eq!(src2.encrypted_config(), FRESH);
    assert_eq!(forced.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_url_source_forced_reload_still_304() {
    const STALE: &str = "OLD-BLOB";
    const FRESH_DIGEST: &str =
        "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    const ETAG: &str = "sha256:abc";
    let not_modified = Arc::new(AtomicUsize::new(0));
    let forced = Arc::new(AtomicUsize::new(0));
    let (nm, fo) = (not_modified.clone(), forced.clone());
    let server = serve(move |r| {
        if header(r, "Cache-Control") == Some("no-cache") {
            fo.fetch_add(1, Ordering::SeqCst);
            return ResponseTemplate::new(304).insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, FRESH_DIGEST);
        }
        if header(r, "If-None-Match") == Some(ETAG) {
            nm.fetch_add(1, Ordering::SeqCst);
            return ResponseTemplate::new(304).insert_header(ENCRYPTED_CONFIG_DIGEST_HEADER, FRESH_DIGEST);
        }
        config_with_encrypted(STALE).insert_header("ETag", ETAG)
    })
    .await;
    let dir = TempDir::new().unwrap();
    let src1 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    src1.read(&ctx()).await.unwrap();
    assert_eq!(src1.encrypted_config(), STALE);

    let src2 = UrlSource::new_for_test(&server.uri(), None, dir.path());
    let data = src2.read(&ctx()).await.expect("a misbehaving server must not fail the load");
    assert_yaml_eq(&data, TEST_CONFIG_BODY);
    assert!(src2.encrypted_config().is_empty());
    assert_eq!(not_modified.load(Ordering::SeqCst), 1);
    assert_eq!(forced.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_url_source_read_cancelled() {
    let server = serve(|_| {
        ResponseTemplate::new(200)
            .set_delay(std::time::Duration::from_secs(10))
            .set_body_string("late")
    })
    .await;
    let (src, _d) = test_source(&server.uri(), None);
    let ctx = ctx();
    ctx.cancel.cancel();
    let err = src.read(&ctx).await.unwrap_err();
    assert!(err.is_source_fetch_failed(), "{err}");
    assert!(err.to_string().contains("context canceled"), "{err}");
}

#[test]
fn test_validate_agent_url() {
    assert!(validate_agent_url("https://example.com/a.yaml").is_ok());
    assert!(validate_agent_url("http://localhost:1/a.yaml").is_ok());
    let err = validate_agent_url("not a url").unwrap_err();
    assert!(err.to_string().starts_with("invalid URL \"not a url\""), "{err}");
}

#[tokio::test]
async fn test_file_source_read() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("agent.yaml");
    std::fs::write(&path, "x: 1").unwrap();
    let src = new_file_source(path.to_string_lossy());
    assert_eq!(src.parent_dir(), dir.path().to_string_lossy());
    assert_eq!(src.read(&ctx()).await.unwrap(), b"x: 1");

    let missing = new_file_source(dir.path().join("nope.yaml").to_string_lossy());
    let err = missing.read(&ctx()).await.unwrap_err();
    assert!(err.to_string().starts_with("reading config file nope.yaml"), "{err}");
}

#[tokio::test]
async fn test_bytes_source_read() {
    let src = new_bytes_source("name", b"data".to_vec());
    assert_eq!(src.name(), "name");
    assert!(src.parent_dir().is_empty());
    assert_eq!(src.read(&ctx()).await.unwrap(), b"data");
    assert!(src.as_encrypted_config_source().is_none());
}
