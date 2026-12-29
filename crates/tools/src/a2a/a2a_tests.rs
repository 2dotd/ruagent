//! Port of `pkg/tools/a2a/a2a_test.go`.

use ruagent_core::tools::ToolSet;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer};

use super::testserver::{allow_private, call, ctx, v0_agent, v0_card};
use super::A2aToolset;

#[tokio::test]
async fn tool_set_rejects_private_ip_for_agent_card() {
    let tool_set = A2aToolset::new(
        "test",
        "http://127.0.0.1/.well-known/agent-card.json",
        None,
        Default::default(),
    );
    assert!(tool_set.start_toolset(&ctx()).await.is_err());
}

/// The rpc server answering `text`, and a card server pointing at it.
async fn serve(text: &str) -> (MockServer, MockServer) {
    let server = MockServer::start().await;
    v0_agent("/", text).mount(&server).await;
    let card_server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_body_json(v0_card(&server.uri(), true)),
        )
        .mount(&card_server)
        .await;
    (server, card_server)
}

#[tokio::test]
async fn tool_set_streaming_with_allow_private_ips() {
    let (_server, card_server) = serve("ok").await;
    let tool_set = A2aToolset::new("test", &card_server.uri(), None, allow_private());

    tool_set.start_toolset(&ctx()).await.expect("Start()");
    let tools = tool_set.tools(&ctx()).await.expect("Tools()");
    assert_eq!(tools.len(), 1);
    let result = call(&tools[0]).await.expect("Handler()");
    assert_eq!(result.output, "ok");
}

#[tokio::test]
async fn tool_set_empty_stream_returns_error() {
    // Go testEmptyA2AHandler: a message with empty text closes the stream
    // cleanly, and extractText yields "".
    let (_server, card_server) = serve("").await;
    let tool_set = A2aToolset::new("test", &card_server.uri(), None, allow_private());

    tool_set.start_toolset(&ctx()).await.expect("Start()");
    let tools = tool_set.tools(&ctx()).await.expect("Tools()");
    assert_eq!(tools.len(), 1);
    let result = call(&tools[0]).await.expect("Handler()");
    assert!(result.is_error);
    assert_eq!(result.output, "No response from agent");
}
