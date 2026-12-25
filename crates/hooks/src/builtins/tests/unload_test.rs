//! Port of `unload_test.go` (httptest -> wiremock).

use serde_json::Value;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::support::*;
use crate::builtins::unload::unload;
use crate::builtins::UNLOAD;
use crate::types::{Input, ModelEndpoint};

fn endpoint(provider: &str, model: &str, base_url: &str) -> ModelEndpoint {
    ModelEndpoint {
        provider: provider.into(),
        model: model.into(),
        base_url: base_url.into(),
        ..Default::default()
    }
}

/// Go `dmrInput`.
fn dmr_input(server: &MockServer, unload_api: &str) -> Input {
    Input {
        from_agent: "from".into(),
        to_agent: "to".into(),
        from_agent_models: vec![ModelEndpoint {
            unload_api: unload_api.into(),
            ..endpoint("dmr", "ai/qwen3", &format!("{}/engines/v1", server.uri()))
        }],
        ..Default::default()
    }
}

/// Go `countingServer`.
async fn server(status: u16, body: &str) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .mount(&srv)
        .await;
    srv
}

async fn run(input: Input) -> Option<crate::types::Output> {
    unload(ctx(), input, Vec::new()).await.unwrap()
}

fn body_model(body: &[u8]) -> String {
    let v: Value = serde_json::from_slice(body).unwrap();
    v["model"].as_str().unwrap().to_string()
}

#[test]
fn unload_builtin_registered() {
    assert!(
        registry().lookup_builtin(UNLOAD).is_some(),
        "{UNLOAD:?} must be registered on the hook registry"
    );
}

#[tokio::test]
async fn unload_posts_to_default_endpoint() {
    let srv = server(200, "").await;
    let mut input = dmr_input(&srv, "");
    input.from_agent_models[0].base_url = format!("{}/engines/llama.cpp/v1", srv.uri());

    assert!(run(input).await.is_none(), "unload is observational; output must be nil");
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url.path(), "/engines/llama.cpp/_unload");
    let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body, serde_json::json!({"model": "ai/qwen3"}));
}

#[tokio::test]
async fn unload_honours_override_unload_api() {
    let srv = server(200, "").await;
    run(dmr_input(&srv, "/custom/unload")).await;
    let reqs = srv.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url.path(), "/custom/unload");
}

#[tokio::test]
async fn unload_filters_per_element() {
    let srv = server(200, "").await;
    let input = Input {
        from_agent: "from".into(),
        to_agent: "to".into(),
        from_agent_models: vec![
            endpoint("openai", "gpt-4", "https://api.openai.com/v1"),
            endpoint("dmr", "ai/qwen3", &format!("{}/engines/v1", srv.uri())),
            endpoint("anthropic", "claude", "https://api.anthropic.com"),
            endpoint("dmr", "ai/llama3.2", &format!("{}/engines/llama.cpp/v1", srv.uri())),
        ],
        ..Default::default()
    };
    assert!(run(input).await.is_none());
    let mut got: Vec<String> = srv
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| body_model(&r.body))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec!["ai/llama3.2", "ai/qwen3"],
        "only DMR models must be POSTed; cloud providers must be silently skipped"
    );
}

#[tokio::test]
async fn unload_no_op_inputs() {
    // Go row "nil input" is not representable in Rust.
    type NoOpCase = (&'static str, fn(&MockServer) -> Input);
    let cases: [NoOpCase; 4] = [
        ("empty FromAgent", |s| Input {
            from_agent: String::new(),
            ..dmr_input(s, "")
        }),
        ("FromAgent equals ToAgent", |s| Input {
            from_agent: "same".into(),
            to_agent: "same".into(),
            ..dmr_input(s, "")
        }),
        ("non-DMR providers only", |s| Input {
            from_agent: "from".into(),
            to_agent: "to".into(),
            from_agent_models: vec![
                endpoint("openai", "gpt-4", &s.uri()),
                endpoint("anthropic", "claude", &s.uri()),
            ],
            ..Default::default()
        }),
        ("DMR model with no endpoint", |_| Input {
            from_agent: "from".into(),
            to_agent: "to".into(),
            from_agent_models: vec![endpoint("dmr", "ai/qwen3", "")],
            ..Default::default()
        }),
    ];
    for (name, build) in cases {
        let srv = server(200, "").await;
        assert!(run(build(&srv)).await.is_none(), "{name}");
        let calls = srv.received_requests().await.unwrap().len();
        assert_eq!(calls, 0, "{name}: no HTTP call must reach the server");
    }
}

#[tokio::test]
async fn unload_swallows_server_errors() {
    let srv = server(500, "boom").await;
    assert!(run(dmr_input(&srv, "")).await.is_none());
}
