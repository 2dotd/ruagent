//! Port of docker-agent `pkg/fake/proxy_gateway_test.go`.
//!
//! Four Go tests drive the evaluator client (`pkg/evaluator/provider`), which
//! has no Rust crate; they are adapted to drive the same fake-owned contracts
//! directly (see `docs/port/fake.md`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};

use ruagent_fake::environment;
use ruagent_fake::proxy::{
    api_key_header_updater_with, gateway_auth_header_updater_with,
    gateway_target_url as gateway_target_url_fn, recording_transport, replay_transport,
    start_proxy, start_recording_proxy, start_streaming_recording_proxy,
    start_streaming_recording_proxy_with_transport, EnvLookup, HeaderUpdater,
};
use ruagent_fake::transport::{HttpTransport, ProxyRequest, RoundTripper, SharedTransport};
use ruagent_fake::vcr::cassette::Cassette;
use ruagent_fake::FakeError;

mod common;
use common::{assert_json_eq, deadline, env_map, spawn_server, HostRewrite};

/// Everything a test-server handler observed about a request (Go: variables
/// captured by the handler closure, asserted after the request completes).
#[derive(Default, Clone)]
struct Obs {
    path: String,
    auth: String,
    api_key: String,
    goog: String,
    forward: String,
}

fn obs_header(req: &Request<Bytes>, name: &str) -> String {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

fn ok(body: &'static str) -> Response<Bytes> {
    Response::builder()
        .status(200)
        .body(Bytes::from_static(body.as_bytes()))
        .unwrap()
}

// Go: TestStartRecordingProxy_EncryptedConfigSecrecy
#[tokio::test]
async fn start_recording_proxy_encrypted_config_secrecy() {
    deadline("start_recording_proxy_encrypted_config_secrecy", async {
        const ENCRYPTED: &str = "ENCRYPTED-AGENT-CONFIG";
        const DIGEST: &str = "sha256:DIGEST-SECRET";

        for (name, gateway, want_upstream_field) in [
            ("untrusted upstream", "https://gateway.example.com", false),
            ("trusted loopback upstream", "http://localhost:8080", true),
            ("trusted Docker upstream", "https://models.docker.com", true),
        ] {
            let body_slot: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
            let slot = body_slot.clone();
            let upstream = spawn_server(Arc::new(move |req: Request<Bytes>| {
                *slot.lock().unwrap() = req.body().to_vec();
                ok(r#"{"ok":true}"#)
            }))
            .await;

            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let transport: SharedTransport = Arc::new(HostRewrite {
                target: upstream.clone(),
                base: Arc::new(HttpTransport::default()),
            });
            let env: EnvLookup = Arc::new(env_map(vec![]));
            let proxy = start_streaming_recording_proxy_with_transport(
                &cassette,
                gateway,
                Some(gateway_auth_header_updater_with(gateway, env)),
                transport,
            )
            .await
            .unwrap();

            let resp = reqwest::Client::new()
                .post(format!("{}/v1/chat/completions", proxy.url()))
                .header("content-type", "application/json")
                .header("x-cagent-forward", "https://api.openai.com/v1")
                .header(environment::ENCRYPTED_CONFIG_DIGEST_HEADER, DIGEST)
                .body(format!(
                    r#"{{"model":"gpt-4o","encrypted_agent_config":"{ENCRYPTED}"}}"#
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200, "{name}");
            proxy.cleanup().await.unwrap();

            let upstream_body = String::from_utf8(body_slot.lock().unwrap().clone()).unwrap();
            if want_upstream_field {
                assert!(upstream_body.contains(ENCRYPTED), "{name}");
            } else {
                assert!(!upstream_body.contains(ENCRYPTED), "{name}");
            }

            let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
            assert!(
                !data.contains(ENCRYPTED),
                "{name}: cassette leaked the config"
            );
            assert!(!data.contains(DIGEST), "{name}: cassette leaked the digest");
        }
    })
    .await;
}

// Go: TestStartRecordingProxy_NoUpstreamScrubsEncryptedConfig
//
// Without a gateway the forward host (the loopback upstream itself) is not a
// known provider, so Go rejects with 400 before the transport runs — the
// upstream never sees the body and the (empty) cassette stays clean. The port
// asserts the same path explicitly.
#[tokio::test]
async fn start_recording_proxy_no_upstream_scrubs_encrypted_config() {
    deadline(
        "start_recording_proxy_no_upstream_scrubs_encrypted_config",
        async {
            const ENCRYPTED: &str = "NO-UPSTREAM-SECRET";
            let body_slot: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
            let slot = body_slot.clone();
            let upstream = spawn_server(Arc::new(move |req: Request<Bytes>| {
                *slot.lock().unwrap() = req.body().to_vec();
                ok(r#"{"ok":true}"#)
            }))
            .await;

            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let proxy = start_streaming_recording_proxy(&cassette, "", None)
                .await
                .unwrap();

            let resp = reqwest::Client::new()
                .post(format!("{}/v1/chat/completions", proxy.url()))
                .header("content-type", "application/json")
                .header("x-cagent-forward", &upstream)
                .body(format!(
                    r#"{{"model":"gpt-4o","encrypted_agent_config":"{ENCRYPTED}"}}"#
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 400);
            proxy.cleanup().await.unwrap();

            assert!(
                body_slot.lock().unwrap().is_empty(),
                "the upstream must not be reached"
            );
            let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
            assert!(!data.contains(ENCRYPTED));
        },
    )
    .await;
}

// Go: TestGatewayTargetURL
#[test]
fn gateway_target_url() {
    for (name, gateway, path, want) in [
        (
            "root gateway",
            "https://gateway.example.com",
            "/v1/messages",
            "https://gateway.example.com/v1/messages",
        ),
        (
            "gateway with trailing slash",
            "https://gateway.example.com/",
            "/v1/messages",
            "https://gateway.example.com/v1/messages",
        ),
        (
            "gateway with path prefix",
            "https://api.docker.com/models",
            "/v1/chat/completions",
            "https://api.docker.com/models/v1/chat/completions",
        ),
        (
            "merges gateway and request query",
            "https://api.docker.com/models?tier=pro",
            "/v1/chat/completions?stream=true",
            "https://api.docker.com/models/v1/chat/completions?stream=true&tier=pro",
        ),
        (
            "preserves percent-encoded path segments",
            "https://gateway.example.com",
            "/v1/models/org%2Fmodel",
            "https://gateway.example.com/v1/models/org%2Fmodel",
        ),
    ] {
        let got = gateway_target_url_fn(gateway, path).unwrap();
        assert_eq!(got, want, "{name}");
    }
}

// Go: TestGatewayAuthHeaderUpdater
#[test]
fn gateway_auth_header_updater() {
    // docker gateway keeps the Desktop token the client attached
    let env: EnvLookup = Arc::new(env_map(vec![]));
    let updater = gateway_auth_header_updater_with("https://api.docker.com/models", env);
    let mut req = ProxyRequest::new(Method::POST, "https://gateway.example.com/v1/messages");
    req.set_header("authorization", "Bearer desktop-jwt");
    req.set_header("x-api-key", "desktop-jwt");
    updater("https://api.anthropic.com", &mut req);
    assert_eq!(req.header("authorization"), "Bearer desktop-jwt");
    assert_eq!(req.header("x-api-key"), "desktop-jwt");

    // non-docker gateway strips the Desktop token (empty env key: no re-apply)
    let env: EnvLookup = Arc::new(env_map(vec![("ANTHROPIC_API_KEY", "")]));
    let updater = gateway_auth_header_updater_with("https://gateway.example.com", env);
    let mut req = ProxyRequest::new(Method::POST, "https://gateway.example.com/v1/messages");
    req.set_header("authorization", "Bearer desktop-jwt");
    req.set_header("x-api-key", "desktop-jwt");
    req.set_header("x-goog-api-key", "desktop-jwt");
    updater("https://api.anthropic.com", &mut req);
    assert_eq!(
        req.header("authorization"),
        "",
        "Desktop token must not leak to non-Docker gateways"
    );
    assert_eq!(req.header("x-api-key"), "");
    assert_eq!(req.header("x-goog-api-key"), "");

    // non-docker gateway re-applies the provider env key
    let env: EnvLookup = Arc::new(env_map(vec![("ANTHROPIC_API_KEY", "env-key")]));
    let updater = gateway_auth_header_updater_with("https://gateway.example.com", env);
    let mut req = ProxyRequest::new(Method::POST, "https://gateway.example.com/v1/messages");
    req.set_header("authorization", "Bearer desktop-jwt");
    req.set_header("x-api-key", "desktop-jwt");
    updater("https://api.anthropic.com", &mut req);
    assert_eq!(req.header("x-api-key"), "env-key");
    assert_eq!(req.header("authorization"), "");
}

// Go: TestStartRecordingProxy_UpstreamGateway
#[tokio::test]
async fn start_recording_proxy_upstream_gateway() {
    deadline("start_recording_proxy_upstream_gateway", async {
        let obs_slot: Arc<Mutex<Obs>> = Arc::new(Mutex::new(Obs::default()));
        let slot = obs_slot.clone();
        let gateway = spawn_server(Arc::new(move |req: Request<Bytes>| {
            {
                let mut o = slot.lock().unwrap();
                o.path = req.uri().path().to_owned();
                o.api_key = obs_header(&req, "x-api-key");
                o.forward = obs_header(&req, "x-cagent-forward");
            }
            Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(Bytes::from_static(br#"{"ok":true}"#))
                .unwrap()
        }))
        .await;

        let dir = tempfile::tempdir().unwrap();
        let cassette = dir.path().join("recording").display().to_string();
        let env: EnvLookup = Arc::new(env_map(vec![("ANTHROPIC_API_KEY", "env-key")]));
        // The local gateway is loopback (trusted by `is_trusted_docker_url`), so
        // the updater is built for the canonical non-Docker gateway explicitly —
        // exactly what Go does (its httptest gateway is loopback too).
        let proxy = start_streaming_recording_proxy_with_transport(
            &cassette,
            &gateway,
            Some(gateway_auth_header_updater_with(
                "https://gateway.example.com",
                env,
            )),
            Arc::new(HttpTransport::default()),
        )
        .await
        .unwrap();

        let resp = reqwest::Client::new()
            .post(format!("{}/v1/messages", proxy.url()))
            .header("x-cagent-forward", "https://api.anthropic.com")
            .header("x-api-key", "desktop-jwt")
            .body(r#"{"model":"claude"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert_json_eq(&body, r#"{"ok":true}"#);
        let obs = obs_slot.lock().unwrap().clone();
        assert_eq!(obs.path, "/v1/messages");
        assert_eq!(
            obs.api_key, "env-key",
            "gateway must receive the provider env key, not the Desktop token"
        );
        assert_eq!(
            obs.forward, "https://api.anthropic.com",
            "forward header must reach the upstream gateway"
        );

        proxy.cleanup().await.unwrap();
        let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
        let c = Cassette::load(&cassette).unwrap();
        assert_eq!(c.interactions().len(), 1);
        assert_eq!(
            c.interactions()[0].request.url,
            "https://api.anthropic.com/v1/messages",
            "cassette must record the canonical provider URL, not the gateway URL"
        );
        assert!(
            !data.contains("env-key"),
            "auth must not leak into the cassette"
        );
        assert!(
            !data.contains("desktop-jwt"),
            "auth must not leak into the cassette"
        );
    })
    .await;
}

// Go: TestStartRecordingProxy_UpstreamGateway_UnknownHost
#[tokio::test]
async fn start_recording_proxy_upstream_gateway_unknown_host() {
    deadline(
        "start_recording_proxy_upstream_gateway_unknown_host",
        async {
            let gateway = spawn_server(Arc::new(|_req: Request<Bytes>| ok(r#"{"ok":true}"#))).await;

            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let env: EnvLookup = Arc::new(env_map(vec![]));
            let proxy = start_streaming_recording_proxy_with_transport(
                &cassette,
                &format!("{gateway}?api_key=gateway-secret"),
                Some(gateway_auth_header_updater_with(
                    "https://gateway.example.com",
                    env,
                )),
                Arc::new(HttpTransport::default()),
            )
            .await
            .unwrap();

            let resp = reqwest::Client::new()
                .post(format!("{}/v1/chat/completions", proxy.url()))
                .header("x-cagent-forward", "https://custom.example.com/v1")
                .body("{}")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            proxy.cleanup().await.unwrap();

            let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
            let c = Cassette::load(&cassette).unwrap();
            assert_eq!(c.interactions().len(), 1);
            assert_eq!(
                c.interactions()[0].request.url,
                "https://custom.example.com/v1/chat/completions"
            );
            assert!(
                !data.contains("gateway-secret"),
                "gateway query secrets must not leak into the cassette"
            );
        },
    )
    .await;
}

// Go: TestStartRecordingProxy_UpstreamGateway_MissingForwardHeader
#[tokio::test]
async fn start_recording_proxy_upstream_gateway_missing_forward_header() {
    deadline(
        "start_recording_proxy_upstream_gateway_missing_forward_header",
        async {
            let gateway = spawn_server(Arc::new(|_req: Request<Bytes>| ok(r#"{"ok":true}"#))).await;

            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let env: EnvLookup = Arc::new(env_map(vec![]));
            let proxy = start_streaming_recording_proxy_with_transport(
                &cassette,
                &gateway,
                Some(gateway_auth_header_updater_with(
                    "https://gateway.example.com",
                    env,
                )),
                Arc::new(HttpTransport::default()),
            )
            .await
            .unwrap();

            let resp = reqwest::Client::new()
                .post(format!("{}/v1/messages", proxy.url()))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 400);
            proxy.cleanup().await.unwrap();
        },
    )
    .await;
}

// Go: TestStartStreamingRecordingProxy_InvalidGatewayURL
#[tokio::test]
async fn start_streaming_recording_proxy_invalid_gateway_url() {
    deadline(
        "start_streaming_recording_proxy_invalid_gateway_url",
        async {
            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let err = match start_streaming_recording_proxy_with_transport(
                &cassette,
                "not a url",
                None,
                Arc::new(HttpTransport::default()),
            )
            .await
            {
                Ok(_) => panic!("expected invalid gateway URL to be rejected"),
                Err(err) => err,
            };
            assert!(matches!(err, FakeError::InvalidGateway(_)), "{err}");
            assert!(
                err.to_string().contains("invalid upstream gateway URL"),
                "{err}"
            );
        },
    )
    .await;
}

// Go: TestStartRecordingProxy_NoGatewayRejectsUnknownHost
#[tokio::test]
async fn start_recording_proxy_no_gateway_rejects_unknown_host() {
    deadline(
        "start_recording_proxy_no_gateway_rejects_unknown_host",
        async {
            let dir = tempfile::tempdir().unwrap();
            let cassette = dir.path().join("recording").display().to_string();
            let proxy = start_recording_proxy(&cassette, "").await.unwrap();

            let resp = reqwest::Client::new()
                .post(format!("{}/v1/messages", proxy.url()))
                .header("x-cagent-forward", "https://unknown.example.com")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 400);
            proxy.cleanup().await.unwrap();
        },
    )
    .await;
}

// Go: TestTypeSafeRecordingAndReplay
async fn typesafe_request(proxy_url: &str) -> String {
    let resp = reqwest::Client::new()
        .post(format!("{proxy_url}/v1/systemone"))
        .header("x-cagent-forward", "https://api.typesafe.ai")
        .header("content-type", "application/json")
        .body(
            r#"{"model":"jev-latest","state":"Docker?","questions":{"evaluation":{"type":"noul","instructions":"Is this Docker?"}}}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    resp.text().await.unwrap()
}

#[tokio::test]
async fn type_safe_recording_and_replay() {
    deadline("type_safe_recording_and_replay", async {
    const RESPONSE: &str = r#"{"model":"jev-1.13.0","answers":{"evaluation":{"type":"noul","noul":1}},"usage":{"input_tokens":12,"output_tokens":0}}"#;

    let obs_slot: Arc<Mutex<Obs>> = Arc::new(Mutex::new(Obs::default()));
    let slot = obs_slot.clone();
    let upstream = spawn_server(Arc::new(move |req: Request<Bytes>| {
        {
            let mut o = slot.lock().unwrap();
            o.path = req.uri().path().to_owned();
            o.auth = obs_header(&req, "authorization");
        }
        Response::builder()
            .status(200)
            .body(Bytes::from_static(RESPONSE.as_bytes()))
            .unwrap()
    }))
    .await;

    let dir = tempfile::tempdir().unwrap();
    let cassette = dir.path().join("typesafe").display().to_string();
    // Go: t.Setenv("TYPESAFE_API_KEY", …) + APIKeyHeaderUpdater; the `_with`
    // seam injects the env without touching the process environment.
    let env = env_map(vec![("TYPESAFE_API_KEY", "typesafe-key")]);
    let updater: HeaderUpdater =
        Arc::new(move |host: &str, req: &mut ProxyRequest| {
            api_key_header_updater_with(&env, host, req)
        });
    let transport: SharedTransport = Arc::new(HostRewrite {
        target: upstream.clone(),
        base: Arc::new(HttpTransport::default()),
    });
    let proxy = start_streaming_recording_proxy_with_transport(
        &cassette,
        "",
        Some(updater),
        transport,
    )
    .await
    .unwrap();

    let body = typesafe_request(proxy.url()).await;
    assert_json_eq(&body, RESPONSE);
    let obs = obs_slot.lock().unwrap().clone();
    assert_eq!(obs.path, "/v1/systemone");
    assert_eq!(obs.auth, "Bearer typesafe-key");

    proxy.cleanup().await.unwrap();
    let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
    assert!(!data.contains("typesafe-key"));

    let replay = start_proxy(&cassette, vec![]).await.unwrap();
    let body = typesafe_request(replay.url()).await;
    assert_json_eq(&body, RESPONSE);

    // Go calls cleanup both explicitly and via t.Cleanup; both are idempotent.
    replay.cleanup().await.unwrap();
    proxy.cleanup().await.unwrap();
    }).await;
}

// Go: TestEvaluatorRecordingGatewayDoesNotLeakCredentials
#[test]
fn evaluator_recording_gateway_does_not_leak_credentials() {
    let env: EnvLookup = Arc::new(env_map(vec![
        ("TYPESAFE_API_KEY", "typesafe-secret"),
        ("OPENAI_API_KEY", "openai-secret"),
    ]));
    let updater = gateway_auth_header_updater_with("https://gateway.example.com", env);
    for path in [
        "/v1/systemone",
        "/v1/decisions",
        "/gateway/v1/systemone",
        "/gateway/v1/decisions",
        "/development/predict",
    ] {
        let mut req = ProxyRequest::new(Method::POST, format!("https://gateway.example.com{path}"));
        req.set_header("x-cagent-evaluator", "1");
        req.set_header("authorization", "Bearer docker-secret");
        req.set_header("x-api-key", "docker-secret");
        let host = if path.ends_with("/v1/decisions") {
            "https://api.openai.com/v1"
        } else {
            "https://api.typesafe.ai"
        };
        updater(host, &mut req);
        assert_eq!(req.header("authorization"), "", "{path}");
        assert_eq!(req.header("x-api-key"), "", "{path}");
    }
}

// Go: TestEvaluatorRecordingPreservesEnvironmentProviderKey (adapted)
//
// The evaluator client is not ported; this drives the same contract it
// exercises: a request carrying X-Cagent-Evaluator-Recording + the
// client-resolved key reaches the provider URL with the client key intact
// (the proxy updater must not overwrite it with the env key).
#[tokio::test]
async fn evaluator_recording_preserves_environment_provider_key() {
    deadline("evaluator_recording_preserves_environment_provider_key", async {
    for backend in ["typesafe", "openai", "google"] {
        let response = match backend {
            "google" => r#"{"answers":{"evaluation":{"type":"noul","noul":0.99}}}"#,
            "openai" => {
                r#"{"model":"gpt-6-luna","answers":[{"type":"predicate","name":"evaluation","probability":1}]}"#
            }
            _ => r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":1}}}"#,
        };
        let (forward, path) = match backend {
            "google" => (
                "https://generativelanguage.googleapis.com",
                "/v1beta/decisions",
            ),
            "openai" => ("https://api.openai.com/v1", "/v1/decisions"),
            _ => ("https://api.typesafe.ai", "/v1/systemone"),
        };

        let obs_slot: Arc<Mutex<Obs>> = Arc::new(Mutex::new(Obs::default()));
        let slot = obs_slot.clone();
        let upstream = spawn_server(Arc::new(move |req: Request<Bytes>| {
            {
                let mut o = slot.lock().unwrap();
                o.path = req.uri().path().to_owned();
                o.auth = obs_header(&req, "authorization");
                o.goog = obs_header(&req, "x-goog-api-key");
            }
            Response::builder()
                .status(200)
                .body(Bytes::from_static(response.as_bytes()))
                .unwrap()
        }))
        .await;

        // Go's map env provider resolves only CUSTOM_KEY_NOT_IN_OS; the
        // provider env keys stay unset, so an overwriting updater would blank
        // the client-attached key.
        let env = env_map(vec![("CUSTOM_KEY_NOT_IN_OS", "resolved-key")]);
        let updater: HeaderUpdater = Arc::new(move |host: &str, req: &mut ProxyRequest| {
            api_key_header_updater_with(&env, host, req)
        });

        let dir = tempfile::tempdir().unwrap();
        let cassette = dir.path().join("evaluator").display().to_string();
        let transport: SharedTransport = Arc::new(HostRewrite {
            target: upstream.clone(),
            base: Arc::new(HttpTransport::default()),
        });
        let proxy = start_streaming_recording_proxy_with_transport(
            &cassette,
            "",
            Some(updater),
            transport,
        )
        .await
        .unwrap();

        let mut r = reqwest::Client::new()
            .post(format!("{}{path}", proxy.url()))
            .header("x-cagent-forward", forward)
            .header("x-cagent-evaluator-recording", "1")
            .header("content-type", "application/json")
            .body(r#"{"state":"state"}"#);
        if backend == "google" {
            r = r.header("x-goog-api-key", "resolved-key");
        } else {
            r = r.header("authorization", "Bearer resolved-key");
        }
        let resp = r.send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200, "{backend}");

        let obs = obs_slot.lock().unwrap().clone();
        assert_eq!(obs.path, path, "{backend}");
        if backend == "google" {
            assert_eq!(obs.goog, "resolved-key", "{backend}");
            assert_eq!(obs.auth, "", "{backend}");
        } else {
            assert_eq!(obs.auth, "Bearer resolved-key", "{backend}");
        }
        proxy.cleanup().await.unwrap();
    }
    }).await;
}

// Go: TestEvaluatorRecordingPrivateOriginStaysDirect (adapted: the evaluator
// client is not ported; RecordingTransport is driven directly)
#[tokio::test]
async fn evaluator_recording_private_origin_stays_direct() {
    deadline("evaluator_recording_private_origin_stays_direct", async {
        let obs_slot: Arc<Mutex<Obs>> = Arc::new(Mutex::new(Obs::default()));
        let slot = obs_slot.clone();
        let upstream = spawn_server(Arc::new(move |req: Request<Bytes>| {
            {
                let mut o = slot.lock().unwrap();
                o.path = req.uri().path().to_owned();
                o.auth = obs_header(&req, "authorization");
                o.forward = obs_header(&req, "x-cagent-forward");
            }
            Response::builder()
                .status(200)
                .body(Bytes::from_static(
                    br#"{"model":"english","answers":{"evaluation":{"type":"noul","noul":1}}}"#,
                ))
                .unwrap()
        }))
        .await;

        // The gateway is unreachable on purpose: a private origin stays direct.
        let rt = recording_transport("http://127.0.0.1:1", Arc::new(HttpTransport::default()));
        let req = ProxyRequest::new(Method::POST, format!("{upstream}/development/predict"))
            .with_header("authorization", "Bearer private-key")
            .with_header("content-type", "application/json")
            .with_body(r#"{"state":"state"}"#);
        let resp = rt.round_trip(req).await.unwrap();
        assert_eq!(resp.status.as_u16(), 200);
        let body = String::from_utf8(resp.collect().await.unwrap().to_vec()).unwrap();
        assert_json_eq(
            &body,
            r#"{"model":"english","answers":{"evaluation":{"type":"noul","noul":1}}}"#,
        );

        let obs = obs_slot.lock().unwrap().clone();
        assert_eq!(obs.path, "/development/predict");
        assert_eq!(obs.auth, "Bearer private-key");
        assert_eq!(
            obs.forward, "",
            "the direct passthrough adds no forward header"
        );
    })
    .await;
}

// Go: TestEvaluatorRecordingNeverFollowsRedirects (adapted: driven through the
// proxy instead of the evaluator client; the guard is `Handler::prepare`
// marking evaluator requests `no_redirect`, which HttpTransport honours)
#[tokio::test]
async fn evaluator_recording_never_follows_redirects() {
    deadline("evaluator_recording_never_follows_redirects", async {
        for backend in ["typesafe", "openai", "google"] {
            for status in [307u16, 308] {
                for through_gateway in [false, true] {
                    let dir = tempfile::tempdir().unwrap();
                    let hits = Arc::new(AtomicUsize::new(0));
                    let h = hits.clone();
                    let destination = spawn_server(Arc::new(move |_req: Request<Bytes>| {
                        h.fetch_add(1, Ordering::Relaxed);
                        ok("stolen")
                    }))
                    .await;
                    let upstream = spawn_server({
                        let destination = destination.clone();
                        let status = StatusCode::from_u16(status).unwrap();
                        Arc::new(move |_req: Request<Bytes>| {
                            Response::builder()
                                .status(status)
                                .header("location", format!("{destination}/stolen"))
                                .body(Bytes::new())
                                .unwrap()
                        })
                    })
                    .await;

                    let gateway = if through_gateway {
                        upstream.clone()
                    } else {
                        String::new()
                    };
                    let cassette = dir.path().join("redirect").display().to_string();
                    let transport: SharedTransport = Arc::new(HostRewrite {
                        target: upstream.clone(),
                        base: Arc::new(HttpTransport::default()),
                    });
                    let proxy = start_streaming_recording_proxy_with_transport(
                        &cassette, &gateway, None, transport,
                    )
                    .await
                    .unwrap();

                    let (forward, path) = match backend {
                        "google" => (
                            "https://generativelanguage.googleapis.com",
                            "/v1beta/decisions",
                        ),
                        "openai" => ("https://api.openai.com/v1", "/v1/decisions"),
                        _ => ("https://api.typesafe.ai", "/v1/systemone"),
                    };
                    let client = reqwest::Client::builder()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .unwrap();
                    let resp = client
                        .post(format!("{}{path}", proxy.url()))
                        .header("x-cagent-forward", forward)
                        .header("x-cagent-evaluator", "1")
                        .header("content-type", "application/json")
                        .body("{}")
                        .send()
                        .await
                        .unwrap();
                    let case = format!("{backend}/{status}/gateway={through_gateway}");
                    assert_eq!(resp.status().as_u16(), status, "{case}");
                    assert_eq!(
                        hits.load(Ordering::Relaxed),
                        0,
                        "{case}: recorded evaluator followed a redirect with private evidence"
                    );
                    proxy.cleanup().await.unwrap();
                }
            }
        }
    })
    .await;
}

// Go: TestCustomEvaluatorGatewayRecordingReplay (adapted: the evaluator client
// is not ported; the record request is driven straight at the proxy with the
// forward header + encrypted config the client would attach, and replay goes
// through `replay_transport` — the client's replay seam)
#[tokio::test]
async fn custom_evaluator_gateway_recording_replay() {
    deadline("custom_evaluator_gateway_recording_replay", async {
    for backend in ["typesafe", "openai"] {
        let gateway_body = if backend == "openai" {
            r#"{"model":"model","answers":[{"type":"predicate","name":"evaluation","probability":1}]}"#
        } else {
            r#"{"model":"model","answers":{"evaluation":{"type":"noul","noul":1}}}"#
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let path_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let (c, p) = (calls.clone(), path_slot.clone());
        let gateway = spawn_server(Arc::new(move |req: Request<Bytes>| {
            c.fetch_add(1, Ordering::Relaxed);
            *p.lock().unwrap() = req.uri().path().to_owned();
            Response::builder()
                .status(200)
                .body(Bytes::from_static(gateway_body.as_bytes()))
                .unwrap()
        }))
        .await;

        let dir = tempfile::tempdir().unwrap();
        let cassette = dir.path().join("custom").display().to_string();
        let env: EnvLookup = Arc::new(env_map(vec![]));
        let proxy = start_streaming_recording_proxy_with_transport(
            &cassette,
            &gateway,
            Some(gateway_auth_header_updater_with(&gateway, env)),
            Arc::new(HttpTransport::default()),
        )
        .await
        .unwrap();

        let resp = reqwest::Client::new()
            .post(format!("{}{}", proxy.url(), "/development%2Fpredict"))
            .header("x-cagent-forward", "https://private.example.com")
            .header("content-type", "application/json")
            .body(
                r#"{"integer":9007199254740993,"encrypted_agent_config":"opaque-encrypted-config"}"#,
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "{backend}");

        proxy.cleanup().await.unwrap();
        let data = std::fs::read_to_string(format!("{cassette}.yaml")).unwrap();
        assert!(
            !data.contains("opaque-encrypted-config"),
            "{backend}: cassette leaked the encrypted config"
        );
        let c = Cassette::load(&cassette).unwrap();
        assert_eq!(
            c.interactions()[0].request.url,
            "https://private.example.com/development%2Fpredict",
            "{backend}"
        );
        assert_eq!(
            *path_slot.lock().unwrap(),
            "/development%2Fpredict",
            "{backend}: gateway saw an unescaped path"
        );

        // Replay through ReplayTransport; an unmatched cassette must never
        // call the upstream gateway.
        let replay = start_proxy(&cassette, vec![]).await.unwrap();
        let rt = replay_transport(replay.url(), Arc::new(HttpTransport::default()));
        let matched = rt
            .round_trip(
                ProxyRequest::new(
                    Method::POST,
                    "https://private.example.com/development%2Fpredict",
                )
                .with_header("content-type", "application/json")
                .with_body(r#"{"integer":9007199254740993}"#),
            )
            .await
            .unwrap();
        assert_eq!(matched.status.as_u16(), 200, "{backend}");
        let body = String::from_utf8(matched.collect().await.unwrap().to_vec()).unwrap();
        assert_json_eq(&body, gateway_body);

        let unmatched = rt
            .round_trip(
                ProxyRequest::new(
                    Method::POST,
                    "https://private.example.com/development%2Fpredict",
                )
                .with_header("content-type", "application/json")
                .with_body(r#"{"integer":9007199254740992}"#),
            )
            .await
            .unwrap();
        assert!(
            !unmatched.status.is_success(),
            "{backend}: an unmatched cassette must never call the upstream"
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{backend}");

        replay.cleanup().await.unwrap();
    }
    }).await;
}
