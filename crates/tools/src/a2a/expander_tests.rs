//! Port of `pkg/tools/a2a/expander_test.go`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ruagent_core::context::Context;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::testserver::{ctx, v0_agent};
use super::{A2aToolset, HeaderExpander, Options};

/// Go `recordingHeaderExpander`.
#[derive(Default)]
struct RecordingHeaderExpander {
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl HeaderExpander for RecordingHeaderExpander {
    async fn expand_map(
        &self,
        _ctx: &Context,
        _values: Option<&BTreeMap<String, String>>,
    ) -> Option<BTreeMap<String, String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Some(BTreeMap::from([(
            "Authorization".to_string(),
            "resolved".to_string(),
        )]))
    }
}

/// Go `TestNilExpander`: Go's nil and typed-nil expanders are both the
/// port's default (None) expander.
#[tokio::test]
async fn nil_expander() {
    let tool = A2aToolset::new("test", "https://example.com", None, Options::default());
    assert!(tool.expander().expand_map(&ctx(), None).await.is_none());
}

#[tokio::test]
#[should_panic(expected = "nil pointer dereference")]
async fn nil_expander_nonempty_map() {
    let tool = A2aToolset::new("test", "https://example.com", None, Options::default());
    tool.expander()
        .expand_map(&ctx(), Some(&BTreeMap::new()))
        .await;
}

/// The card, checking it is fetched without the expanded headers.
struct CardWithoutAuth {
    rpc_url: String,
}

impl Respond for CardWithoutAuth {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        assert!(
            !req.headers.contains_key("Authorization"),
            "the card fetch must not carry the agent's headers"
        );
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "name": "test", "url": self.rpc_url, "version": "1.0.0", "protocolVersion": "0.3.0",
            "preferredTransport": "JSONRPC", "capabilities": {"streaming": true},
            "defaultInputModes": ["text/plain"], "defaultOutputModes": ["text/plain"],
        }))
    }
}

#[tokio::test]
async fn header_expander_at_start() {
    let server = MockServer::start().await;
    v0_agent("/", "ok").mount(&server).await;
    let card_server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(CardWithoutAuth {
            rpc_url: server.uri(),
        })
        .mount(&card_server)
        .await;

    let expander = Arc::new(RecordingHeaderExpander::default());
    let tool = A2aToolset::new(
        "test",
        &card_server.uri(),
        Some(BTreeMap::from([(
            "Authorization".to_string(),
            "template".to_string(),
        )])),
        Options {
            expander: Some(expander.clone()),
            allow_private_ips: true,
            ..Default::default()
        },
    );
    assert_eq!(expander.calls.load(Ordering::SeqCst), 0);
    tool.start_toolset(&ctx()).await.expect("Start()");
    assert_eq!(expander.calls.load(Ordering::SeqCst), 1);
    tool.stop_toolset();
}
