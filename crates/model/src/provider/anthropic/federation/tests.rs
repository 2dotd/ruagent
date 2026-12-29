//! Port of `federation_test.go`. `httptest.NewServer` → wiremock.

use std::collections::BTreeMap;
use std::sync::Arc;

use pretty_assertions::assert_eq;
use wiremock::matchers::{header, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::config::environment::MapEnvProvider;

fn env(pairs: &[(&str, &str)]) -> Arc<dyn Provider> {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

fn path_str(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

async fn serve(resp: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(resp)
        .mount(&server)
        .await;
    server
}

fn url(raw: &str) -> IdentityTokenFn {
    url_source(raw.into(), BTreeMap::new(), String::new(), env(&[]))
}

#[tokio::test]
async fn file_source_reads_trimmed_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token");
    std::fs::write(&path, "  abc.def.ghi\n").unwrap();
    assert_eq!(file_source(path_str(&path))().await.unwrap(), "abc.def.ghi");
}

#[tokio::test]
async fn file_source_missing() {
    let dir = tempfile::tempdir().unwrap();
    let err = file_source(path_str(&dir.path().join("missing")))()
        .await
        .unwrap_err();
    assert!(err.contains("read token file"), "{err}");
}

#[tokio::test]
async fn file_source_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty");
    std::fs::write(&path, "   \n").unwrap();
    let err = file_source(path_str(&path))().await.unwrap_err();
    assert!(err.contains("is empty"), "{err}");
}

#[tokio::test]
async fn env_source_reads_trimmed_value() {
    let got = env_source("MY_TOKEN".into(), env(&[("MY_TOKEN", " jwt-payload\n")]))()
        .await
        .unwrap();
    assert_eq!(got, "jwt-payload");
}

#[tokio::test]
async fn env_source_missing() {
    let err = env_source("MY_TOKEN".into(), env(&[]))().await.unwrap_err();
    assert!(err.contains("is not set or empty"), "{err}");
}

fn sh(script: &str) -> Vec<String> {
    vec!["sh".into(), "-c".into(), script.into()]
}

#[cfg(unix)]
#[tokio::test]
async fn command_source_reads_trimmed_stdout() {
    let got = command_source(sh("printf '  abc.def.ghi\\n'"))()
        .await
        .unwrap();
    assert_eq!(got, "abc.def.ghi");
}

#[cfg(unix)]
#[tokio::test]
async fn command_source_failure() {
    let err = command_source(sh("echo boom 1>&2; exit 7"))()
        .await
        .unwrap_err();
    assert!(err.contains("boom"), "{err}");
}

#[cfg(unix)]
#[tokio::test]
async fn command_source_empty_output() {
    let err = command_source(sh("true"))().await.unwrap_err();
    assert!(err.contains("no token on stdout"), "{err}");
}

#[tokio::test]
async fn url_source_plain_text() {
    let server = serve(ResponseTemplate::new(200).set_body_string("the.jwt.token\n")).await;
    assert_eq!(url(&server.uri())().await.unwrap(), "the.jwt.token");
}

#[tokio::test]
async fn url_source_json_field_with_expansion() {
    let server = MockServer::start().await;
    // Matching on the header asserts the expanded value was sent.
    Mock::given(method("GET"))
        .and(header("Authorization", "bearer secret-bearer"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_string(r#"{"value":"the.jwt.token"}"#),
        )
        .expect(1)
        .mount(&server)
        .await;
    let headers = BTreeMap::from([(
        "Authorization".to_string(),
        "bearer ${OIDC_BEARER}".to_string(),
    )]);
    let got = url_source(
        format!("{}?audience=https://api.anthropic.com", server.uri()),
        headers,
        "value".into(),
        env(&[("OIDC_BEARER", "secret-bearer")]),
    )()
    .await
    .unwrap();
    assert_eq!(got, "the.jwt.token");
}

#[tokio::test]
async fn url_source_non_ok() {
    let server = serve(ResponseTemplate::new(401).set_body_string("unauthorized")).await;
    let err = url(&server.uri())().await.unwrap_err();
    assert!(err.contains("status 401"), "{err}");
}

#[tokio::test]
async fn url_source_missing_field() {
    let server = serve(ResponseTemplate::new(200).set_body_string(r#"{"other":"x"}"#)).await;
    let err = url_source(server.uri(), BTreeMap::new(), "value".into(), env(&[]))()
        .await
        .unwrap_err();
    assert!(err.contains(r#"missing field "value""#), "{err}");
}

/// Errors quote the unexpanded URL template so `${VAR}` secrets never flow
/// into logs / TUI events.
#[tokio::test]
async fn url_source_does_not_leak_expanded_url() {
    let server = serve(ResponseTemplate::new(401).set_body_string("nope")).await;
    let raw_url = format!("{}?token=${{SECRET}}", server.uri());
    let err = url_source(
        raw_url.clone(),
        BTreeMap::new(),
        String::new(),
        env(&[("SECRET", "super-secret-123")]),
    )()
    .await
    .unwrap_err();
    assert!(
        err.contains(&raw_url),
        "error must reference the unexpanded URL template: {err}"
    );
    assert!(
        !err.contains("super-secret-123"),
        "error must not leak the expanded secret: {err}"
    );
}

/// A redirect is surfaced as a non-2xx error, never followed: following
/// could leak sensitive headers to attacker-controlled hosts.
#[tokio::test]
async fn url_source_does_not_follow_redirects() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("Location", "https://attacker.example/grab"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let err = url(&server.uri())().await.unwrap_err();
    assert!(err.contains("status 302"), "{err}");
    // `expect(1)` is verified when the server drops: the client must not
    // follow the redirect.
}

/// A giant body cannot exhaust memory: at most the cap plus one sentinel
/// byte is read, and the overflow is a clear error.
#[tokio::test]
async fn url_source_limits_response_body() {
    let huge = "A".repeat(MAX_TOKEN_RESPONSE_BYTES + 1024);
    let server = serve(ResponseTemplate::new(200).set_body_string(huge)).await;
    let err = url(&server.uri())().await.unwrap_err();
    assert!(err.contains("response exceeded"), "{err}");
}

#[test]
fn truncate_for_error_cases() {
    // Short input passes through verbatim, with surrounding whitespace trimmed.
    assert_eq!(truncate_for_error(b"  hello\n"), "hello");

    // Long ASCII input is truncated to 256 runes plus an ellipsis.
    let long = "a".repeat(300);
    assert_eq!(
        truncate_for_error(long.as_bytes()),
        format!("{}…", "a".repeat(256))
    );

    // Multibyte input is truncated on a rune boundary, never mid-codepoint
    // (a Rust String is always valid UTF-8).
    let multi = "你".repeat(300);
    assert_eq!(
        truncate_for_error(multi.as_bytes()),
        format!("{}…", "你".repeat(256))
    );
}

#[test]
fn request_options_rejects_nil_config() {
    assert!(request_options(None, env(&[])).is_err());
}

#[test]
fn request_options_builds_for_file_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tok");
    std::fs::write(&path, "jwt").unwrap();
    let cfg = FederationAuthConfig {
        federation_rule_id: "fdrl_abc".into(),
        organization_id: "org".into(),
        identity_token: Some(IdentityTokenSourceConfig {
            file: path_str(&path),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opts = request_options(Some(&cfg), env(&[])).unwrap();
    assert_eq!(opts.len(), 1);
}

/// A failing source must produce a message naming the source kind; the
/// federation-rule wrapper is checked through `request_options` too (Go
/// can only build it inline because the SDK closure would hit the network).
#[tokio::test]
async fn token_source_wraps_failure_message() {
    let dir = tempfile::tempdir().unwrap();
    let missing = path_str(&dir.path().join("missing"));
    let cfg = FederationAuthConfig {
        federation_rule_id: "fdrl_x".into(),
        organization_id: "org".into(),
        identity_token: Some(IdentityTokenSourceConfig {
            file: missing,
            ..Default::default()
        }),
        ..Default::default()
    };

    let (src, kind) = token_source(cfg.identity_token.as_ref(), env(&[])).unwrap();
    assert_eq!(kind, "file");
    let err = src().await.unwrap_err();
    assert!(err.contains("read token file"), "{err}");

    let RequestOption::FederationTokenProvider { provider, .. } =
        request_options(Some(&cfg), env(&[])).unwrap().remove(0);
    let err = provider().await.unwrap_err();
    assert!(
        err.contains("from file source (federation_rule=fdrl_x)")
            && err.contains("read token file"),
        "{err}"
    );
}
