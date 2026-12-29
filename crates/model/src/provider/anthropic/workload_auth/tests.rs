//! Workload identity federation exchange (anthropic-sdk-go
//! `internal/auth`): the important paths only.

use std::sync::Arc;

use futures::StreamExt;
use pretty_assertions::assert_eq;
use ruagent_core::chat::Message;
use ruagent_core::provider::Provider;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::{AuthConfig, ModelConfig, ModelConfigExt};
use crate::provider::anthropic::client::tests::TEXT_SSE;
use crate::provider::anthropic::Client;

fn sse() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(TEXT_SSE)
}

fn token(access: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({"access_token": access, "token_type": "Bearer", "expires_in": 3600}))
}

fn header(r: &Request, k: &str) -> String {
    r.headers
        .get(k)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned()
}

async fn wif_client(base: &str) -> Client {
    let mut cfg = ModelConfig::new("anthropic", "claude-sonnet-4-6");
    cfg.base_url = base.into();
    let auth: AuthConfig = serde_json::from_value(json!({
        "type": "workload_identity_federation",
        "workload_identity_federation": {
            "federation_rule_id": "fdrl_1", "organization_id": "org_1", "service_account_id": "svac_1",
            "identity_token": {"env": "ID_TOKEN"}
        }
    }))
    .unwrap();
    cfg.auth = Some(auth);
    // An API key in the environment must not be used instead.
    let env = Arc::new(MapEnvProvider::new([
        ("ID_TOKEN", "jwt-1"),
        ("ANTHROPIC_API_KEY", "k"),
    ]));
    Client::new(&Context::background(), cfg, env, vec![])
        .await
        .unwrap()
}

async fn turn(c: &Client) {
    let mut s = c
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .unwrap();
    while let Some(item) = s.next().await {
        item.unwrap();
    }
}

#[tokio::test]
async fn exchanges_the_identity_token_and_sends_a_bearer() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_ENDPOINT))
        .respond_with(token("at-1"))
        .expect(1)
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse())
        .mount(&srv)
        .await;
    let client = wif_client(&srv.uri()).await;
    turn(&client).await;
    turn(&client).await;

    let reqs = srv.received_requests().await.unwrap();
    let exchange = &reqs[0];
    assert_eq!(exchange.url.path(), TOKEN_ENDPOINT);
    assert_eq!(
        header(exchange, "anthropic-beta"),
        format!("{OAUTH_API_BETA},{FEDERATION_BETA}")
    );
    let body: Value = serde_json::from_slice(&exchange.body).unwrap();
    assert_eq!(
        body,
        json!({"grant_type": GRANT_TYPE_JWT_BEARER, "assertion": "jwt-1", "federation_rule_id": "fdrl_1",
               "organization_id": "org_1", "service_account_id": "svac_1"})
    );
    let calls: Vec<&Request> = reqs
        .iter()
        .filter(|r| r.url.path() == "/v1/messages")
        .collect();
    assert_eq!(calls.len(), 2, "the cached token serves the second turn");
    for r in calls {
        assert_eq!(header(r, "authorization"), "Bearer at-1");
        assert!(header(r, "x-api-key").is_empty(), "no API key fallback");
        assert!(header(r, "anthropic-beta").contains(OAUTH_API_BETA));
    }
}

#[tokio::test]
async fn a_401_refreshes_the_token_once() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_ENDPOINT))
        .respond_with(token("stale"))
        .up_to_n_times(1)
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path(TOKEN_ENDPOINT))
        .respond_with(token("fresh"))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(wiremock::matchers::header("authorization", "Bearer stale"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse())
        .mount(&srv)
        .await;
    turn(&wif_client(&srv.uri()).await).await;
    let reqs = srv.received_requests().await.unwrap();
    let auths: Vec<String> = reqs
        .iter()
        .filter(|r| r.url.path() == "/v1/messages")
        .map(|r| header(r, "authorization"))
        .collect();
    assert_eq!(auths, ["Bearer stale", "Bearer fresh"]);
}

#[tokio::test]
async fn exchange_errors_are_actionable_and_redacted() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_ENDPOINT))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header("request-id", "req_9")
                .set_body_json(json!({"error": "invalid_grant", "error_description": "bad jwt", "secret": "x"})),
        )
        .mount(&srv)
        .await;
    let client = wif_client(&srv.uri()).await;
    let err = client
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .err()
        .expect("the exchange fails")
        .to_string();
    assert!(
        err.contains(
            "oauth token request failed (status 401); request id req_9; invalid_grant: bad jwt"
        ),
        "{err}"
    );
    assert!(err.contains("Ensure your federation rule matches"), "{err}");
    assert!(!err.contains("secret"), "{err}");
    assert_eq!(
        redact_oauth_error_body("<html>"),
        "[redacted; not a JSON error response]"
    );
}

#[test]
fn credentials_only_travel_over_https_or_loopback() {
    for ok in [
        "https://api.anthropic.com",
        "http://127.0.0.1:8080",
        "http://localhost",
        "",
    ] {
        assert!(require_secure_token_endpoint(ok).is_ok(), "{ok}");
    }
    let err = require_secure_token_endpoint("http://proxy.example.com").unwrap_err();
    assert!(
        err.contains("refusing to send credential over non-https token endpoint"),
        "{err}"
    );
}
