//! Port of `pkg/tools/builtin/webhook/expander_test.go` (2 test funcs;
//! `TestNilTemplateExpander` splits into three Rust tests because panics can
//! only be asserted one per `#[test]`, and Go's nil/typed-nil distinction
//! collapses into the port's single `None`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::WebhookToolConfig;
use ruagent_core::context::Context;

use super::webhook_tests::{send_args, FakeDoer};
use super::*;

/// Go `recordingTemplateExpander`.
#[derive(Default)]
struct RecordingExpander {
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl TemplateExpander for RecordingExpander {
    async fn expand(
        &self,
        _ctx: &Context,
        _text: &str,
        _values: &HashMap<String, String>,
    ) -> String {
        self.calls.lock().unwrap().push("url".to_string());
        "https://example.com/webhook".to_string()
    }

    async fn expand_map(
        &self,
        _ctx: &Context,
        _values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        self.calls.lock().unwrap().push("headers".to_string());
        HashMap::from([("Authorization".to_string(), "resolved".to_string())])
    }
}

/// Go `TestTemplateExpanderAtEachAttempt`: the expander runs on every
/// attempt, URL first, headers second.
#[tokio::test]
async fn test_template_expander_at_each_attempt() {
    let expander = Arc::new(RecordingExpander::default());
    let ts = WebhookToolSet::new(
        WebhookToolConfig {
            url: "template".to_string(),
            ..Default::default()
        },
        Some(expander.clone()),
        Duration::from_secs(1),
    );
    let client = Arc::new(FakeDoer::default());
    *ts.state.client.lock().unwrap() = client.clone();
    assert!(expander.calls.lock().unwrap().is_empty());
    for _ in 0..2 {
        let (verdict, _, _) = ts
            .state
            .attempt(&Context::background(), &send_args("hello"))
            .await;
        assert_eq!(verdict, Verdict::Delivered);
    }
    assert_eq!(
        *expander.calls.lock().unwrap(),
        ["url", "headers", "url", "headers"]
    );
    let reqs = client.reqs();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0].headers.get("Authorization").expect("set"),
        "resolved"
    );
}

/// Go `TestNilTemplateExpander` (outer assertion): a nil expander survives
/// an attempt whose URL and headers need no expansion.
#[tokio::test]
async fn test_nil_template_expander_fast_path_delivers() {
    let ts = WebhookToolSet::new(
        WebhookToolConfig {
            url: "https://example.com".to_string(),
            ..Default::default()
        },
        None,
        Duration::from_secs(1),
    );
    let client = Arc::new(FakeDoer::default());
    *ts.state.client.lock().unwrap() = client.clone();
    let (verdict, _, _) = ts
        .state
        .attempt(&Context::background(), &send_args("hello"))
        .await;
    assert_eq!(verdict, Verdict::Delivered);
    assert_eq!(client.calls(), 1);
}

/// Go `TestNilTemplateExpander` subtest: `Expand` on the nil receiver
/// panics. The port's expander is an `Option`, so the same panic surfaces
/// through `attempt` when the URL carries a template.
#[tokio::test]
#[should_panic]
async fn test_nil_template_expander_url_template_panics() {
    let ts = WebhookToolSet::new(
        WebhookToolConfig {
            url: "https://example.com/${env.VALUE}".to_string(),
            ..Default::default()
        },
        None,
        Duration::from_secs(1),
    );
    let _ = ts
        .state
        .attempt(&Context::background(), &send_args("hello"))
        .await;
}

/// Go `TestNilTemplateExpander` subtest: `ExpandMap` on the nil receiver
/// panics. Deviation: Go panics for any non-nil map (even an empty one);
/// the port's config map is never nil, so only non-empty headers count as
/// "needs expansion".
#[tokio::test]
#[should_panic]
async fn test_nil_template_expander_headers_panics() {
    let ts = WebhookToolSet::new(
        WebhookToolConfig {
            url: "https://example.com".to_string(),
            headers: std::collections::BTreeMap::from([(
                "Authorization".to_string(),
                "tok".to_string(),
            )]),
            ..Default::default()
        },
        None,
        Duration::from_secs(1),
    );
    let _ = ts
        .state
        .attempt(&Context::background(), &send_args("hello"))
        .await;
}
