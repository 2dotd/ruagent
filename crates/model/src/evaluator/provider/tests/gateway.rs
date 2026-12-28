//! Port of Go `gateway_test.go`: the Docker AI Gateway flow for evaluators —
//! proxied request shape, auth-token handling, 401 replay, bypass, trust
//! validation, exact endpoints, failure isolation, evidence preservation and
//! escaped routing prefixes.
//!
//! Loopback gateways are trusted in both repos (`is_trusted_docker_url`), so
//! every gateway test runs against a local wiremock server with the real
//! DOCKER_TOKEN lookup and encrypted-config injection. Documented deviations
//! from the Go tests:
//!
//! - Go's `userAgentTransport` stamps `X-Cagent-Session-Id` / `X-Cagent-Id`;
//!   the Rust httpclient port does not, so those two headers are not asserted
//!   (session identity is asserted through the `Bearer <session>` token the
//!   env provider resolves instead).
//! - `WithHTTPTransportWrapper` is not ported, so the untrusted-gateway
//!   request-level gating of TestGatewayTrustAndValidation cannot reach a
//!   local server; the construction-level assertions remain, and the
//!   request-level no-auth/no-encrypted-body gating is already covered by
//!   `provider::modelsgateway::gateway`'s own tests.
//! - Go's `CheckRedirect` `ErrorIs(http.ErrUseLastResponse)` assertion has no
//!   introspectable Rust equivalent; redirect behaviour is asserted in
//!   `endpoint.rs` (`evaluate_exact_endpoint_failures`) instead.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_core::Context;
use ruagent_platform::environment::Provider as EnvProvider;
use ruagent_platform::environment::DOCKER_DESKTOP_TOKEN_ENV;
use ruagent_platform::httpclient::{context_with_session_id, session_id_from_context};
use serde_json::{json, Value};
use wiremock::matchers::{any, header, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::provider::options::{with_encrypted_config, with_gateway};

use super::google::google_answers;
use super::observe;
use super::openai::openai_response;
use super::record_collector;
use super::response_body;
use super::test_config;
use super::{
    map_env, new_backend, no_env, ForbiddenEnv, DEFAULT_BASE_URL, GOOGLE_BASE_URL, OPENAI_BASE_URL,
};

/// Go `environmentFunc` for TestEvaluateGateway: the gateway must only ever
/// ask for the Docker Desktop token, and answers with the request's session
/// ID — which is what the `Authorization: Bearer <session>` header carries.
struct SessionEnv;

#[async_trait::async_trait]
impl EnvProvider for SessionEnv {
    async fn get(&self, ctx: &Context, name: &str) -> Option<String> {
        assert_eq!(
            name, DOCKER_DESKTOP_TOKEN_ENV,
            "gateway calls must not request provider keys"
        );
        Some(session_id_from_context(ctx).to_string())
    }
}

/// Go `environmentFunc` for the auth-retry tests: "stale" once, then "fresh".
struct StaleFreshEnv(AtomicUsize);

#[async_trait::async_trait]
impl EnvProvider for StaleFreshEnv {
    async fn get(&self, _: &Context, _: &str) -> Option<String> {
        Some(if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            "stale".to_string()
        } else {
            "fresh".to_string()
        })
    }
}

/// Go `TestEvaluateGateway` (gateway_test.go:22): the full gateway flow for
/// every backend — proxied path, merged query, evaluator/forward/provider/
/// model headers, encrypted-config body, and one request per session.
#[tokio::test]
async fn evaluate_gateway() {
    struct Case {
        backend: &'static str,
        path: &'static str,
        forward: &'static str,
        model: &'static str,
        body: String,
    }
    let cases = vec![
        Case {
            backend: "typesafe",
            path: "/v1/systemone",
            forward: DEFAULT_BASE_URL,
            model: "jev-test",
            body: response_body(r#"{"type":"noul","noul":0.9}"#),
        },
        Case {
            backend: "openai",
            path: "/v1/decisions",
            forward: OPENAI_BASE_URL,
            model: "gpt-6-luna",
            body: openai_response(r#"{"type":"predicate","name":"evaluation","probability":0.9}"#),
        },
        Case {
            backend: "google",
            path: "/v1beta/decisions",
            forward: GOOGLE_BASE_URL,
            model: "gemini-decision-1",
            body: google_answers(r#"{"type":"noul","noul":0.9}"#),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        let body = tt.body.clone();
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.provider = tt.backend.into();
        cfg.model = tt.model.into();
        let evaluator = new_backend(
            &Context::background(),
            &cfg,
            Some(Arc::new(SessionEnv)),
            vec![
                with_gateway(format!("{}/gateway/?tier=paid", srv.uri())),
                with_encrypted_config("encrypted"),
            ],
        )
        .await
        .expect(tt.backend)
        .into_evaluator();
        assert!(
            srv.received_requests().await.unwrap().is_empty(),
            "{}: no request before evaluation",
            tt.backend
        );

        // Two sessions evaluate concurrently; each must present its own
        // session-derived bearer token.
        let mut handles = Vec::new();
        for session in ["first", "second"] {
            let evaluator = Arc::clone(&evaluator);
            let ctx = context_with_session_id(&Context::background(), session);
            handles.push(tokio::spawn(async move {
                evaluator
                    .evaluate(&ctx, json!({"tool": "shell"}))
                    .await
                    .map(|result| result.probability)
            }));
        }
        for handle in handles {
            let backend = tt.backend;
            let probability = handle.await.expect("task joins").expect(backend);
            let probability = probability.unwrap_or_else(|| panic!("{backend}: probability"));
            assert!((probability - 0.9).abs() < 1e-9, "{backend}: {probability}");
        }

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2, "{}", tt.backend);
        let mut auths = std::collections::BTreeSet::new();
        for req in &reqs {
            assert_eq!(
                req.url.path(),
                format!("/gateway{}", tt.path),
                "{}",
                tt.backend
            );
            assert_eq!(req.url.query(), Some("tier=paid"), "{}", tt.backend);
            assert_eq!(
                req.headers
                    .get("x-cagent-evaluator")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "1",
                "{}",
                tt.backend
            );
            assert_eq!(
                req.headers
                    .get("x-cagent-forward")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                tt.forward,
                "{}",
                tt.backend
            );
            assert_eq!(
                req.headers
                    .get("x-cagent-provider")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                tt.backend,
                "{}",
                tt.backend
            );
            assert_eq!(
                req.headers.get("x-cagent-model").unwrap().to_str().unwrap(),
                tt.model,
                "{}",
                tt.backend
            );
            assert!(
                req.headers.get("x-goog-api-key").is_none(),
                "{}: the gateway never carries a provider API key",
                tt.backend
            );
            auths.insert(
                req.headers
                    .get("authorization")
                    .unwrap_or_else(|| panic!("{}: missing Authorization", tt.backend))
                    .to_str()
                    .unwrap()
                    .to_string(),
            );
            let payload: Value = serde_json::from_slice(&req.body).expect("body is JSON");
            assert_eq!(
                payload["encrypted_agent_config"],
                json!("encrypted"),
                "{}",
                tt.backend
            );
        }
        assert_eq!(
            auths,
            ["Bearer first".to_string(), "Bearer second".to_string()]
                .into_iter()
                .collect::<std::collections::BTreeSet<String>>(),
            "{}: each session presented its own token",
            tt.backend
        );
    }
}

/// Go `TestGatewayAuthRetry` (gateway_test.go:79): a 401 on the stale token
/// is replayed once with the fresh token; the rejected attempt is not a
/// billable evaluation.
#[tokio::test]
async fn gateway_auth_retry() {
    struct Case {
        backend: &'static str,
        body: String,
    }
    let cases = vec![
        Case {
            backend: "typesafe",
            body: response_body(r#"{"type":"noul","noul":1}"#),
        },
        Case {
            backend: "openai",
            body: openai_response(r#"{"type":"predicate","name":"evaluation","probability":1}"#),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        // The stale-token mock must win over the catch-all for its first
        // request: wiremock matches by priority, then insertion order.
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer stale"))
            .respond_with(ResponseTemplate::new(401))
            .with_priority(1)
            .mount(&srv)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(tt.body.clone()))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.provider = tt.backend.into();
        let evaluator = new_backend(
            &Context::background(),
            &cfg,
            Some(Arc::new(StaleFreshEnv(AtomicUsize::new(0)))),
            vec![
                with_gateway(srv.uri().to_string()),
                with_encrypted_config("encrypted"),
            ],
        )
        .await
        .expect(tt.backend)
        .into_evaluator();
        let records = record_collector();
        let ctx = observe(&Context::background(), records.clone());
        evaluator
            .evaluate(&ctx, json!("evidence"))
            .await
            .expect(tt.backend);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2, "{}: retry replayed once", tt.backend);
        assert_eq!(
            reqs[0]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer stale",
            "{}",
            tt.backend
        );
        assert_eq!(
            reqs[1]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer fresh",
            "{}",
            tt.backend
        );
        assert_eq!(
            reqs[0].body, reqs[1].body,
            "{}: replay keeps the body",
            tt.backend
        );
        let recs = records.lock().unwrap();
        assert_eq!(
            recs.len(),
            1,
            "{}: the rejected authentication attempt is not a billable evaluation",
            tt.backend
        );
    }
}

/// Go `TestGatewayBypass` (gateway_test.go:126): `bypass_models_gateway`
/// sends the request straight to the endpoint, never through the gateway.
#[tokio::test]
async fn gateway_bypass() {
    struct Case {
        backend: &'static str,
        body: String,
    }
    let cases = vec![
        Case {
            backend: "typesafe",
            body: response_body(r#"{"type":"noul","noul":1}"#),
        },
        Case {
            backend: "openai",
            body: openai_response(r#"{"type":"predicate","name":"evaluation","probability":1}"#),
        },
    ];
    for tt in cases {
        let srv = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_string(tt.body.clone()))
            .mount(&srv)
            .await;
        let mut cfg = test_config("boolean");
        cfg.provider = tt.backend.into();
        cfg.endpoint = format!("{}/predict", srv.uri());
        cfg.token_key = "CUSTOM_KEY".into();
        cfg.bypass_models_gateway = true;
        let evaluator = new_backend(
            &Context::background(),
            &cfg,
            Some(map_env(&[("CUSTOM_KEY", "direct")])),
            vec![with_gateway("https://gateway.docker.com")],
        )
        .await
        .expect(tt.backend)
        .into_evaluator();
        let ctx = context_with_session_id(&Context::background(), "session");
        evaluator
            .evaluate(&ctx, json!("evidence"))
            .await
            .expect(tt.backend);

        let reqs = srv.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "{}", tt.backend);
        assert_eq!(reqs[0].url.path(), "/predict", "{}", tt.backend);
        assert_eq!(
            reqs[0]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer direct",
            "{}",
            tt.backend
        );
        assert!(
            reqs[0].headers.get("x-cagent-forward").is_none(),
            "{}: bypass must not carry gateway headers",
            tt.backend
        );
    }
}

/// Go `TestGatewayTrustAndValidation` (gateway_test.go:154), construction
/// level: malformed gateway URLs are rejected without echoing credentials,
/// a Docker-domain gateway demands a Desktop sign-in, and an untrusted
/// gateway never consults credentials. The Go test's request-level
/// untrusted-gateway assertions need `WithHTTPTransportWrapper` (not ported);
/// the same gating is covered by the modelsgateway layer's own tests.
#[tokio::test]
async fn gateway_trust_and_validation() {
    for gateway in [
        "relative",
        "ftp://host",
        "https://",
        "http://%",
        "https://private-token@host",
        "https://host#private-token",
    ] {
        let err = new_backend(
            &Context::background(),
            &test_config("boolean"),
            Some(no_env()),
            vec![with_gateway(gateway)],
        )
        .await
        .err()
        .expect(gateway)
        .to_string();
        assert!(!err.contains("private-token"), "{gateway}: {err}");
    }
    let err = new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(no_env()),
        vec![with_gateway("https://gateway.docker.com")],
    )
    .await
    .err()
    .expect("unsigned-in gateway")
    .to_string();
    assert!(err.contains("sign in Docker Desktop"), "{err}");

    let (env, looked_up) = ForbiddenEnv::new();
    new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(Arc::new(env)),
        vec![
            with_gateway("https://gateway.example.com"),
            with_encrypted_config("encrypted"),
        ],
    )
    .await
    .expect("untrusted gateway constructs");
    assert!(
        !looked_up.load(std::sync::atomic::Ordering::SeqCst),
        "an untrusted gateway must not request credentials"
    );
}

/// Go `TestGatewayExactEndpoint` (gateway_test.go:199): an exact endpoint
/// overrides the base URL; the gateway still proxies it and forwards its
/// origin.
#[tokio::test]
async fn gateway_exact_endpoint() {
    let srv = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(response_body(r#"{"type":"noul","noul":1}"#)),
        )
        .mount(&srv)
        .await;
    let mut cfg = test_config("boolean");
    cfg.endpoint = "https://private.example.com/development/predict".into();
    cfg.base_url = "https://irrelevant.example.com".into();
    let evaluator = new_backend(
        &Context::background(),
        &cfg,
        Some(map_env(&[(DOCKER_DESKTOP_TOKEN_ENV, "docker-token")])),
        vec![with_gateway(format!("{}/gateway", srv.uri()))],
    )
    .await
    .expect("client constructs")
    .into_evaluator();
    evaluator
        .evaluate(&Context::background(), json!("evidence"))
        .await
        .expect("evaluation succeeds");

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url.path(), "/gateway/development/predict");
    assert_eq!(
        reqs[0]
            .headers
            .get("x-cagent-forward")
            .unwrap()
            .to_str()
            .unwrap(),
        "https://private.example.com"
    );
    assert_eq!(
        reqs[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer docker-token"
    );
}

/// Go `TestGatewayFailureNeverCallsUpstream` (gateway_test.go:218): a
/// rejected gateway request surfaces the gateway's status without echoing
/// its body, and never falls back to the upstream.
#[tokio::test]
async fn gateway_failure_never_calls_upstream() {
    let cases = ["typesafe", "openai"];
    for backend in cases {
        let upstream = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_string("upstream"))
            .mount(&upstream)
            .await;
        let gateway = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(403).set_body_string("private-provider-error"))
            .mount(&gateway)
            .await;
        let mut cfg = test_config("boolean");
        cfg.provider = backend.into();
        cfg.base_url = upstream.uri().to_string();
        let evaluator = new_backend(
            &Context::background(),
            &cfg,
            Some(no_env()),
            vec![with_gateway(gateway.uri().to_string())],
        )
        .await
        .expect(backend)
        .into_evaluator();
        let err = evaluator
            .evaluate(&Context::background(), json!("private-state"))
            .await
            .expect_err(backend)
            .to_string();
        assert!(err.contains("HTTP status 403"), "{backend}: {err}");
        assert!(!err.contains("private"), "{backend}: {err}");
        assert!(
            upstream.received_requests().await.unwrap().is_empty(),
            "{backend}: a rejected gateway request fell back to the upstream"
        );
    }
}

/// Go `TestGatewayPreservesEvidenceOnAuthRetry` (gateway_test.go:244): the
/// replay carries byte-identical evidence (big integers intact) and the
/// encrypted config.
#[tokio::test]
async fn gateway_preserves_evidence_on_auth_retry() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer stale"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(1)
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(response_body(r#"{"type":"noul","noul":1}"#)),
        )
        .mount(&srv)
        .await;
    let evaluator = new_backend(
        &Context::background(),
        &test_config("boolean"),
        Some(Arc::new(StaleFreshEnv(AtomicUsize::new(0)))),
        vec![
            with_gateway(srv.uri().to_string()),
            with_encrypted_config("encrypted"),
        ],
    )
    .await
    .expect("client constructs")
    .into_evaluator();
    let state = json!({"nested": [9007199254740993u64, 18446744073709551615u64]});
    evaluator
        .evaluate(&Context::background(), state)
        .await
        .expect("evaluation succeeds");

    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2, "the replay must carry the evidence again");
    for req in &reqs {
        let body = String::from_utf8(req.body.clone()).expect("body is UTF-8");
        // JSONEq would coerce the integers to float64 and lose them; the
        // exact text is the point (gateway_test.go:250).
        assert!(
            body.contains(r#"{"nested":[9007199254740993,18446744073709551615]}"#),
            "big-integer evidence lost: {body}"
        );
        assert!(
            body.contains(r#""encrypted_agent_config":"encrypted""#),
            "encrypted config lost: {body}"
        );
    }
}

/// Go `TestGatewayEscapedPrefixes` (gateway_test.go:274): escaped routing
/// prefixes ride the request URI verbatim.
#[tokio::test]
async fn gateway_escaped_prefixes() {
    struct Case {
        backend: &'static str,
        path: &'static str,
        body: String,
    }
    let cases = vec![
        Case {
            backend: "typesafe",
            path: "/v1/systemone",
            body: response_body(r#"{"type":"noul","noul":1}"#),
        },
        Case {
            backend: "openai",
            path: "/v1/decisions",
            body: openai_response(r#"{"type":"predicate","name":"evaluation","probability":1}"#),
        },
    ];
    let prefixes = [
        "/tenant%2Fblue",
        "/tenant%3Fblue",
        "/tenant%25blue",
        "/tenant%2F",
        "/tenant%3F",
    ];
    for tt in cases {
        for prefix in prefixes {
            let srv = MockServer::start().await;
            Mock::given(any())
                .respond_with(ResponseTemplate::new(200).set_body_string(tt.body.clone()))
                .mount(&srv)
                .await;
            let mut cfg = test_config("boolean");
            cfg.provider = tt.backend.into();
            let evaluator = new_backend(
                &Context::background(),
                &cfg,
                Some(no_env()),
                vec![with_gateway(format!(
                    "{}{}{}?tier=paid",
                    srv.uri(),
                    prefix,
                    "/"
                ))],
            )
            .await
            .expect(tt.backend)
            .into_evaluator();
            evaluator
                .evaluate(&Context::background(), json!("state"))
                .await
                .expect(tt.backend);

            let reqs = srv.received_requests().await.unwrap();
            assert_eq!(reqs.len(), 1, "{}{prefix}", tt.backend);
            assert_eq!(
                reqs[0].url.path(),
                format!("{prefix}{}", tt.path),
                "{}{prefix}",
                tt.backend
            );
            assert_eq!(
                reqs[0].url.query(),
                Some("tier=paid"),
                "{}{prefix}",
                tt.backend
            );
        }
    }
}
