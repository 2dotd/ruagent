//! Port of `pkg/tools/builtin/fetch/expander_test.go` (2 test funcs), 1:1.
//!
//! Deviations:
//! - Go's two nil-expander cases (untyped nil interface, typed-nil
//!   `*js.Expander`) are the port's single `Option::None`. Go's nil map is
//!   the port's empty map (a Rust config header map is never nil): no
//!   expansion, no panic. Go panics on any non-nil map — even an empty one —
//!   because the method dereferences the nil receiver; the port panics only
//!   when expansion is actually needed (non-empty headers), as documented
//!   in the module docs.
//! - Go asserts the request header inside the `httptest` handler; the port
//!   checks the recorded requests via `MockServer::received_requests`.
//! - The panic subtest runs the expansion on a spawned task so the panic is
//!   observed via the `JoinHandle` (Rust panics unwind the task, they are
//!   not recoverable by `catch_unwind` around an await point).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{NoopRuntime, ToolCall};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

/// Go `recordingHeaderExpander`: counts calls and resolves every value to
/// the fixed pair.
struct RecordingExpander {
    calls: AtomicUsize,
}

#[async_trait]
impl HeaderExpander for RecordingExpander {
    async fn expand_map(
        &self,
        _ctx: &Context,
        _values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        HashMap::from([("Authorization".to_string(), "resolved".to_string())])
    }
}

/// Go `TestNilExpander`.
#[tokio::test]
async fn nil_expander() {
    // Go case "nil" / "typed nil": no expander + no headers to expand →
    // empty result, no panic.
    let tool = FetchToolSet::new(FetchOptions::default());
    let expanded = tool.state.expand_headers(&Context::background()).await;
    assert!(expanded.is_empty());

    // Go subtest "nonempty map": the port panics when a typed-nil expander
    // meets headers that actually need expansion.
    let tool = FetchToolSet::new(FetchOptions {
        headers: HashMap::from([("Authorization".to_string(), "template".to_string())]),
        ..Default::default()
    });
    let state = tool.state.clone();
    let handle = tokio::spawn(async move { state.expand_headers(&Context::background()).await });
    assert!(
        handle.await.is_err(),
        "expanding headers without an expander must panic"
    );
}

/// Go `TestHeaderExpanderAtCallSite` — the expander runs once per tool
/// call, not once at tool-creation time.
#[tokio::test]
async fn header_expander_at_call_site() {
    let srv = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&srv)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("content"))
        .mount(&srv)
        .await;

    let expander = Arc::new(RecordingExpander {
        calls: AtomicUsize::new(0),
    });
    let tool = FetchToolSet::new(FetchOptions {
        expander: Some(expander.clone()),
        headers: HashMap::from([("Authorization".to_string(), "template".to_string())]),
        allow_private_ips: true,
        ..Default::default()
    });
    let list = tool.tools(&Context::background()).await.expect("tools");
    assert_eq!(expander.calls.load(Ordering::SeqCst), 0);

    let args = format!(r#"{{"urls":["{}"],"format":"text"}}"#, srv.uri());
    for _ in 0..2 {
        let result = list[0]
            .handler
            .as_ref()
            .unwrap()
            .call(
                &Context::background(),
                &ToolCall::function("1", TOOL_NAME_FETCH, &args),
                &NoopRuntime,
            )
            .await
            .expect("call");
        assert!(!result.is_error, "{}", result.output);
    }
    assert_eq!(expander.calls.load(Ordering::SeqCst), 2);

    // Go's in-handler assertion: every request carried the resolved header.
    let reqs = srv.received_requests().await.expect("recording enabled");
    assert!(!reqs.is_empty());
    for r in &reqs {
        assert_eq!(
            r.headers.get("Authorization").and_then(|v| v.to_str().ok()),
            Some("resolved")
        );
    }
}
