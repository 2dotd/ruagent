//! Port of `pkg/tools/a2a/compat_test.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use wiremock::matchers::header;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::client::{
    TRANSPORT_HTTP_JSON, TRANSPORT_JSONRPC, V0_VERSION, WELL_KNOWN_AGENT_CARD_PATH,
};
use super::testserver::{
    allow_private, assert_tool_set_calls, card_at, ctx, legacy_card_json, serve_agent, v1_agent,
    v1_card, v1_interface, IdentityExpander,
};
use super::{A2aToolset, Options};

#[tokio::test]
async fn tool_set_discovers_card_under_base_url_path() {
    let server = MockServer::start().await;
    let card = v1_card(json!([v1_interface(
        &format!("{}/subagent/invoke", server.uri()),
        TRANSPORT_JSONRPC
    )]));
    card_at(&format!("/subagent{WELL_KNOWN_AGENT_CARD_PATH}"), card)
        .mount(&server)
        .await;
    v1_agent("/subagent/invoke").mount(&server).await;

    assert_tool_set_calls(A2aToolset::new(
        "test",
        &format!("{}/subagent", server.uri()),
        None,
        allow_private(),
    ))
    .await;
}

#[tokio::test]
async fn tool_set_rejects_null_interfaces() {
    for (name, interfaces) in [
        ("first", json!([null])),
        (
            "later",
            json!([{"url": "http://127.0.0.1:1/invoke", "protocolBinding": "JSONRPC", "protocolVersion": "1.0"}, null]),
        ),
    ] {
        let server =
            serve_agent(|_| json!({"name": "bad-card", "supportedInterfaces": interfaces})).await;
        let err = A2aToolset::new("test", &server.uri(), None, allow_private())
            .start_toolset(&ctx())
            .await;
        assert!(err.is_err(), "{name}: Start() expected error");
    }
}

#[tokio::test]
async fn tool_set_sends_headers_to_selected_endpoint() {
    for name in ["older version first", "unsupported binding first"] {
        // The selected agent answers only the canary credential.
        let selected = MockServer::start().await;
        Mock::given(header("Authorization", "Bearer canary"))
            .and(wiremock::matchers::path("/"))
            .respond_with(v1_ok())
            .with_priority(1)
            .mount(&selected)
            .await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
            .with_priority(2)
            .mount(&selected)
            .await;

        let other = MockServer::start().await;
        let first = match name {
            "older version first" => json!({
                "url": format!("{}/invoke", other.uri()),
                "protocolBinding": TRANSPORT_JSONRPC,
                "protocolVersion": V0_VERSION,
            }),
            _ => v1_interface(&format!("{}/invoke", other.uri()), TRANSPORT_HTTP_JSON),
        };
        let card = v1_card(json!([
            first,
            v1_interface(&selected.uri(), TRANSPORT_JSONRPC)
        ]));
        card_at(WELL_KNOWN_AGENT_CARD_PATH, card)
            .mount(&other)
            .await;

        let headers = BTreeMap::from([("Authorization".to_string(), "Bearer canary".to_string())]);
        assert_tool_set_calls(A2aToolset::new(
            "test",
            &other.uri(),
            Some(headers),
            Options {
                expander: Some(Arc::new(IdentityExpander)),
                allow_private_ips: true,
                ..Default::default()
            },
        ))
        .await;
    }
}

/// `v1_agent`'s answer, for a mock with extra matchers.
fn v1_ok() -> ResponseTemplate {
    let frame = json!({"jsonrpc": "2.0", "id": "1", "result": {"message": {
        "messageId": "m1", "role": "ROLE_AGENT", "parts": [{"text": "ok"}],
    }}});
    ResponseTemplate::new(200).set_body_raw(format!("data: {frame}\n\n"), "text/event-stream")
}

#[tokio::test]
async fn tool_set_keeps_legacy_bindings_sharing_the_url() {
    let server = serve_agent(|url| {
        legacy_card_json(
            &format!("{url}/invoke"),
            json!({
                "preferredTransport": "HTTP+JSON",
                "additionalInterfaces": [{"url": format!("{url}/invoke"), "transport": "JSONRPC"}],
            }),
        )
    })
    .await;
    assert_tool_set_calls(A2aToolset::new(
        "test",
        &server.uri(),
        None,
        allow_private(),
    ))
    .await;
}

/// A 0.3 additional interface missing its url or transport is skipped, as
/// before the 1.0 migration; only the interfaces the client dials are
/// validated.
#[tokio::test]
async fn tool_set_skips_incomplete_legacy_interfaces() {
    let server = serve_agent(|url| {
        legacy_card_json(
            &format!("{url}/invoke"),
            json!({
                "additionalInterfaces": [
                    {"url": "", "transport": "JSONRPC"},
                    {"url": format!("{url}/other"), "transport": ""},
                ],
            }),
        )
    })
    .await;
    assert_tool_set_calls(A2aToolset::new(
        "test",
        &server.uri(),
        None,
        allow_private(),
    ))
    .await;
}

#[tokio::test]
async fn tool_set_accepts_legacy_oauth_flows() {
    for (name, flows) in [
        (
            "several",
            json!({
                "authorizationCode": {"authorizationUrl": "https://auth.example.com/authorize", "tokenUrl": "https://auth.example.com/token", "scopes": {}},
                "clientCredentials": {"tokenUrl": "https://auth.example.com/token", "scopes": {}},
            }),
        ),
        ("none", json!({})),
    ] {
        let server = serve_agent(|url| {
            legacy_card_json(
                &format!("{url}/invoke"),
                json!({
                    "securitySchemes": {"oauth": {"type": "oauth2", "flows": flows}},
                    "security": [{"oauth": []}],
                }),
            )
        })
        .await;
        let tool_set = A2aToolset::new("test", &server.uri(), None, allow_private());
        tool_set
            .start_toolset(&ctx())
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let card = super::card::normalize_oauth_flows(
            &serde_json::to_vec(
                &json!({"securitySchemes": {"oauth": {"type": "oauth2", "flows": flows}}}),
            )
            .unwrap(),
        )
        .unwrap();
        let card: serde_json::Value = serde_json::from_slice(&card).unwrap();
        match name {
            "several" => assert_eq!(
                card["securitySchemes"]["oauth"]["flows"]
                    .as_object()
                    .map(|f| f.keys().cloned().collect::<Vec<_>>()),
                Some(vec!["authorizationCode".to_string()]),
                "one flow kept, in schema order"
            ),
            _ => assert!(
                card["securitySchemes"].get("oauth").is_none(),
                "a scheme without flows is dropped"
            ),
        }
        assert_tool_set_calls(A2aToolset::new(
            "test",
            &server.uri(),
            None,
            allow_private(),
        ))
        .await;
    }
}
