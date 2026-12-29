//! Key paths of `pkg/desktop` (login_test.go, secrets_engine_test.go) and
//! the secrets-engine client: the backend client over a unix socket, the
//! token source order, refused tokens, and the Connect RPC wire format.
#![cfg(unix)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use ruagent_core::Context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use super::backend::{set_client_backend_for_test, RawClient};
use super::login::reset_for_test;
use super::proto;
use super::secrets_client::{
    expand_pattern, pattern_matches, AuthorizeResponse, Engine, EngineError, Envelope,
    SocketClient, DOCKER_HUB_AUTH,
};
use super::secrets_engine::{set_secrets_engine_for_test, SecretsEngine};
use super::*;

type Requests = Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;

/// A scripted HTTP server on a unix socket: path → (status, content type,
/// body); requests are recorded as (path, body).
struct Server {
    _dir: tempfile::TempDir,
    path: String,
    requests: Requests,
}

fn serve(routes: HashMap<&'static str, (u16, &'static str, Vec<u8>)>) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.sock").to_string_lossy().into_owned();
    let listener = UnixListener::bind(&path).unwrap();
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let head_end = loop {
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i;
                }
                let n = conn.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut body = buf[head_end + 4..].to_vec();
            while body.len() < len {
                let n = conn.read(&mut chunk).await.unwrap();
                body.extend_from_slice(&chunk[..n]);
            }
            let path = head.split(' ').nth(1).unwrap_or("").to_owned();
            seen.lock().unwrap().push((path.clone(), body));
            let (status, ct, resp) = routes.get(path.as_str()).cloned().unwrap_or((
                404,
                "text/plain",
                b"not found".to_vec(),
            ));
            // Chunked, like Go's net/http for streamed handlers.
            let mut out = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: {ct}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
                resp.len()
            )
            .into_bytes();
            out.extend_from_slice(&resp);
            out.extend_from_slice(b"\r\n0\r\n\r\n");
            let _ = conn.write_all(&out).await;
            let _ = conn.shutdown().await;
        }
    });
    Server {
        _dir: dir,
        path,
        requests,
    }
}

fn json(v: serde_json::Value) -> (u16, &'static str, Vec<u8>) {
    (200, "application/json", v.to_string().into_bytes())
}

/// A JWT `hubauth` accepts, expiring in an hour.
fn jwt(sub: &str) -> String {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let exp = chrono::Utc::now().timestamp() + 3600;
    format!(
        "{}.{}.{}",
        b64.encode(r#"{"alg":"RS256"}"#),
        b64.encode(serde_json::json!({"sub": sub, "exp": exp}).to_string()),
        b64.encode("sig")
    )
}

/// A secrets engine that is not running.
struct DownEngine;

#[async_trait]
impl Engine for DownEngine {
    async fn authorize(&self, _: &[String], _: Duration) -> Result<AuthorizeResponse, EngineError> {
        unreachable!("ping fails first")
    }
    async fn get_secrets(&self, _: &str, _: Duration) -> Result<Vec<Envelope>, EngineError> {
        unreachable!("ping fails first")
    }
    async fn version(&self, _: Duration) -> Result<String, EngineError> {
        Err(EngineError::Connect(super::secrets_client::ConnectError {
            reason: super::secrets_client::ConnectReason::NotRunning,
            socket_path: "/nowhere".into(),
            err: "no such file".into(),
        }))
    }
}

struct Globals(Option<RawClient>, Option<Arc<SecretsEngine>>);

impl Drop for Globals {
    fn drop(&mut self) {
        set_client_backend_for_test(self.0.take());
        set_secrets_engine_for_test(self.1.take());
        reset_for_test();
        std::env::remove_var(crate::hubauth::exchange::ENV_NO_EXCHANGE);
    }
}

fn install(backend: &Server, engine: Arc<dyn Engine>) -> Globals {
    reset_for_test();
    // Minting would read the host credential store and call Docker Hub.
    std::env::set_var(crate::hubauth::exchange::ENV_NO_EXCHANGE, "1");
    Globals(
        set_client_backend_for_test(Some(RawClient::for_path(backend.path.clone()))),
        set_secrets_engine_for_test(Some(Arc::new(SecretsEngine::new(
            engine, "/nowhere", false,
        )))),
    )
}

#[tokio::test]
async fn raw_client_decodes_json_and_reports_errors() {
    let srv = serve(HashMap::from([
        ("/uuid", json(serde_json::json!("abc-123"))),
        ("/broken", (500, "text/plain", b"boom".to_vec())),
    ]));
    let client = RawClient::for_path(srv.path.clone());
    assert_eq!(client.get::<String>("/uuid").await.unwrap(), "abc-123");
    assert_eq!(
        client.get::<String>("/broken").await.unwrap_err(),
        "GET /broken: 500 X"
    );
    assert!(client
        .post("/broken", Duration::from_secs(1))
        .await
        .is_err());
    let missing = RawClient::for_path("/definitely/not/a/socket");
    assert!(missing.get::<String>("/ping").await.is_err());
}

#[tokio::test]
async fn desktop_token_when_the_engine_is_down_and_refused_tokens_are_dropped() {
    let _lock = crate::test_lock::lock().await;
    let token = jwt("alice");
    let srv = serve(HashMap::from([
        ("/registry/token", json(serde_json::json!(token))),
        (
            "/registry/info",
            json(serde_json::json!({"id": "alice", "email": "a@x.io"})),
        ),
    ]));
    let _g = install(&srv, Arc::new(DownEngine));
    let ctx = Context::background();

    assert_eq!(
        get_token_with_source(&ctx).await,
        (token.clone(), Source::Desktop)
    );
    assert_eq!(get_user_info(&ctx).await.username, "alice");
    let err = secrets_engine_error().expect("the engine failure is reported");
    assert!(err.to_string().contains("not running"), "{err}");

    // Docker refused the token: it is never served again.
    invalidate_token(&token);
    let (again, _) = get_token_with_source(&ctx).await;
    assert_ne!(again, token);
}

/// A Connect server speaking the resolver protocol: version, authorize and
/// the default-profile → session lookup.
fn engine_server() -> Server {
    let mut version = Vec::new();
    proto::put_bytes(&mut version, 1, b"v1.2.3");
    let mut allow = Vec::new();
    proto::put_varint(&mut allow, 1 << 3);
    proto::put_varint(&mut allow, 1);
    let envelope = |id: &str, value: &[u8]| {
        let mut env = Vec::new();
        proto::put_bytes(&mut env, 1, id.as_bytes());
        proto::put_bytes(&mut env, 2, value);
        let mut out = Vec::new();
        proto::put_bytes(&mut out, 1, &env);
        out
    };
    let profile = envelope(
        "docker/auth/metadata/hub/default",
        br#"{"user_id":"docker/auth/hub/alice"}"#,
    );
    serve(HashMap::from([
        (
            "/health.v1.VersionService/GetVersion",
            (200, "application/proto", version),
        ),
        (
            "/resolver.v1.AuthorizerService/Authorize",
            (200, "application/proto", allow),
        ),
        (
            "/resolver.v1.ResolverService/GetSecrets",
            (200, "application/proto", profile),
        ),
    ]))
}

#[tokio::test]
async fn socket_client_speaks_connect_proto() {
    let srv = engine_server();
    let client = SocketClient::new(srv.path.clone());
    let t = Duration::from_secs(2);
    assert_eq!(client.version(t).await.unwrap(), "v1.2.3");
    assert!(
        client
            .authorize(&[DOCKER_HUB_AUTH.into()], t)
            .await
            .unwrap()
            .allow
    );
    let envs = client
        .get_secrets("docker/auth/metadata/hub/default", t)
        .await
        .unwrap();
    assert_eq!(envs[0].id, "docker/auth/metadata/hub/default");

    let reqs = srv.requests.lock().unwrap().clone();
    let (path, body) = &reqs[1];
    assert_eq!(path, "/resolver.v1.AuthorizerService/Authorize");
    let fields = proto::fields(body).unwrap();
    assert_eq!(proto::string(&fields[0].1), DOCKER_HUB_AUTH);

    let down = SocketClient::new("/definitely/not/a/socket")
        .version(t)
        .await
        .unwrap_err();
    let EngineError::Connect(c) = &down else {
        panic!("{down}")
    };
    assert_eq!(c.reason.as_str(), "not running");
    assert!(
        c.hint().contains("Start the secrets engine"),
        "{}",
        c.hint()
    );
}

#[test]
fn patterns_match_and_expand() {
    assert!(pattern_matches(
        "docker/auth/hub/*",
        "docker/auth/hub/alice"
    ));
    assert!(!pattern_matches("docker/auth/hub/*", "docker/auth/hub/a/b"));
    assert!(pattern_matches("docker/auth/hub/**", "docker/auth/hub/a/b"));
    assert_eq!(
        expand_pattern("docker/auth/metadata/hub/**", "default"),
        "docker/auth/metadata/hub/default"
    );
}

/// The Docker Hub session of the engine: the default profile names the
/// account whose session holds the token.
struct SessionEngine(String);

#[async_trait]
impl Engine for SessionEngine {
    async fn authorize(&self, _: &[String], _: Duration) -> Result<AuthorizeResponse, EngineError> {
        Ok(AuthorizeResponse {
            allow: true,
            expiry: None,
        })
    }
    async fn get_secrets(&self, pattern: &str, _: Duration) -> Result<Vec<Envelope>, EngineError> {
        let exp = chrono::Utc::now().timestamp() + 3600;
        let (id, value) = match pattern {
            "docker/auth/metadata/hub/default" => (
                pattern.to_owned(),
                r#"{"user_id":"docker/auth/hub/bob"}"#.to_owned(),
            ),
            "docker/auth/hub/bob" => (
                pattern.to_owned(),
                serde_json::json!({"access_token": self.0, "claims": {"exp": exp, "username": "bob", "email": "b@x.io"}})
                    .to_string(),
            ),
            _ => return Err(EngineError::NotFound),
        };
        Ok(vec![Envelope {
            id,
            value: value.into_bytes(),
            ..Default::default()
        }])
    }
    async fn version(&self, _: Duration) -> Result<String, EngineError> {
        Ok("v1".into())
    }
}

#[tokio::test]
async fn the_secrets_engine_session_wins() {
    let _lock = crate::test_lock::lock().await;
    let token = jwt("bob");
    // Desktop would serve another token; the engine's comes first.
    let srv = serve(HashMap::from([(
        "/registry/token",
        json(serde_json::json!(jwt("desktop"))),
    )]));
    let _g = install(&srv, Arc::new(SessionEngine(token.clone())));
    let ctx = Context::background();
    assert_eq!(
        get_token_with_source(&ctx).await,
        (token, Source::SecretsEngine)
    );
    let info = get_user_info(&ctx).await;
    assert_eq!(
        (info.username.as_str(), info.email.as_str()),
        ("bob", "b@x.io")
    );
    assert!(secrets_engine_error().is_none());
    assert!(
        srv.requests.lock().unwrap().is_empty(),
        "Desktop was not asked"
    );
}
