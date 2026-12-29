//! Port of `pkg/tools/a2a/v1_server_test.go`: `docker agent serve a2a`
//! publishes A2A 1.0 cards (supportedInterfaces, no top-level url).

use serde_json::json;
use wiremock::MockServer;

use super::client::{TRANSPORT_JSONRPC, WELL_KNOWN_AGENT_CARD_PATH};
use super::testserver::{
    allow_private, assert_tool_set_calls, card_at, v1_agent, v1_card, v1_interface,
};
use super::A2aToolset;

#[tokio::test]
async fn tool_set_calls_a2a_v1_server() {
    let server = MockServer::start().await;
    let card = v1_card(json!([v1_interface(
        &format!("{}/invoke", server.uri()),
        TRANSPORT_JSONRPC
    )]));
    card_at(WELL_KNOWN_AGENT_CARD_PATH, card)
        .mount(&server)
        .await;
    v1_agent("/invoke").mount(&server).await;

    assert_tool_set_calls(A2aToolset::new(
        "test",
        &server.uri(),
        None,
        allow_private(),
    ))
    .await;
}
