//! Port of `pkg/tools/builtin/webhook/webhook_test.go` (23 test funcs).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_config::latest::{Toolset, WebhookToolConfig};
use ruagent_core::context::Context;
use ruagent_core::tools::{Capability, ToolRuntime, ToolSet};
use ruagent_core::Result;

use super::*;
use crate::capabilities::{Instructable, Startable};

/// Go `fakeDoer`: records requests, replays a queued list of statuses (the
/// last one repeats once the queue runs out), and can fail every call.
#[derive(Default)]
pub(super) struct FakeDoer {
    pub(super) mu: Mutex<Vec<HttpRequest>>,
    pub(super) statuses: Vec<u16>,
    pub(super) retry_after: String,
    pub(super) err: Option<String>,
}

impl FakeDoer {
    /// Go `(*fakeDoer).calls`.
    pub(super) fn calls(&self) -> usize {
        self.mu.lock().unwrap().len()
    }

    /// Go `(*fakeDoer).lastBody`: the most recent payload as a map.
    pub(super) fn last_body(&self) -> HashMap<String, String> {
        let g = self.mu.lock().unwrap();
        let last = g.last().expect("no request recorded");
        serde_json::from_slice(&last.body).expect("valid JSON payload")
    }

    pub(super) fn reqs(&self) -> Vec<HttpRequest> {
        self.mu.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpDoer for FakeDoer {
    async fn do_req(&self, req: HttpRequest) -> std::result::Result<HttpResponse, HttpDoError> {
        // Go holds `f.mu` for the whole call; nothing here awaits.
        let mut g = self.mu.lock().unwrap();
        g.push(req);
        if let Some(e) = &self.err {
            return Err(HttpDoError(e.clone()));
        }
        let n = g.len();
        let status = if self.statuses.is_empty() {
            200
        } else if n - 1 < self.statuses.len() {
            self.statuses[n - 1]
        } else {
            *self.statuses.last().expect("non-empty")
        };
        Ok(HttpResponse {
            status,
            retry_after: self.retry_after.clone(),
            body: b"resp".to_vec(),
        })
    }
}

/// Go `fakeRuntime`: records recall messages; optionally claims the Recall
/// capability. Go embeds `tools.NopRuntime` and no-ops `EmitOutput`; the
/// port's `ToolRuntime` defaults already do.
#[derive(Default)]
pub(super) struct FakeRuntime {
    pub(super) recall_enabled: bool,
    mu: Mutex<Vec<String>>,
}

impl FakeRuntime {
    /// Go `&fakeRuntime{recall: true}`.
    pub(super) fn recalling() -> Self {
        Self {
            recall_enabled: true,
            ..Default::default()
        }
    }

    /// Go `(*fakeRuntime).messages`.
    pub(super) fn messages(&self) -> Vec<String> {
        self.mu.lock().unwrap().clone()
    }
}

#[async_trait]
impl ToolRuntime for FakeRuntime {
    async fn recall(&self, _ctx: &Context, message: &str) -> Result<()> {
        self.mu.lock().unwrap().push(message.to_string());
        Ok(())
    }

    fn supports(&self, capability: Capability) -> bool {
        self.recall_enabled && capability == Capability::Recall
    }
}

/// Stands in for Go's `js.NewJsExpander((&config.RuntimeConfig{}).EnvProvider())`:
/// the test URLs and headers carry no `${...}`, so expansion is the identity
/// — exactly what Go's expander does for non-template strings.
#[derive(Default)]
struct PassthroughExpander;

#[async_trait]
impl TemplateExpander for PassthroughExpander {
    async fn expand(
        &self,
        _ctx: &Context,
        text: &str,
        _values: &HashMap<String, String>,
    ) -> String {
        text.to_string()
    }

    async fn expand_map(
        &self,
        _ctx: &Context,
        values: &HashMap<String, String>,
    ) -> HashMap<String, String> {
        values.clone()
    }
}

/// Go's injected `sleep` field: records durations, never interrupts.
pub(super) struct RecordingSleeper(Arc<Mutex<Vec<Duration>>>);

#[async_trait]
impl Sleeper for RecordingSleeper {
    async fn sleep(&self, _ctx: &Context, d: Duration) -> bool {
        self.0.lock().unwrap().push(d);
        true
    }
}

/// Go `newTS`: a slack set on the given doer with the clock pinned to
/// `testNow` and a sleep recorder.
pub(super) fn new_ts(fd: Arc<FakeDoer>) -> (Arc<WebhookToolSet>, Arc<Mutex<Vec<Duration>>>) {
    let ts = WebhookToolSet::new(
        WebhookToolConfig {
            provider: "slack".to_string(),
            url: "https://example.com/hook".to_string(),
            chat_id: "42".to_string(),
            ..Default::default()
        },
        Some(Arc::new(PassthroughExpander)),
        Duration::from_secs(1),
    );
    *ts.state.client.lock().unwrap() = fd;
    *ts.state.now.lock().unwrap() = Arc::new(test_now);
    let slept = Arc::new(Mutex::new(Vec::new()));
    *ts.state.sleep.lock().unwrap() = Arc::new(RecordingSleeper(slept.clone()));
    (ts, slept)
}

/// `SendArgs{Message: message}` (Go's zero Value2/Value3).
pub(super) fn send_args(message: &str) -> SendArgs {
    SendArgs {
        message: message.to_string(),
        ..Default::default()
    }
}

fn webhook_toolset(cfg: WebhookToolConfig) -> Toolset {
    Toolset {
        r#type: "webhook".to_string(),
        webhook_config: cfg,
        ..Default::default()
    }
}

/// Go `TestProviderPayloads`.
#[test]
fn test_provider_payloads() {
    for (provider, want_key) in [
        ("slack", "text"),
        ("mattermost", "text"),
        ("rocketchat", "text"),
        ("googlechat", "text"),
        ("teams", "text"),
        ("msteams", "text"),
        ("generic", "text"),
        ("", "text"),
        ("discord", "content"),
    ] {
        let body =
            build_payload(&normalize_provider(provider), "hello", "", "", "").expect(provider);
        let m: HashMap<String, String> = serde_json::from_slice(&body).expect(provider);
        assert_eq!(m[want_key], "hello", "{provider}");
    }
}

/// Go `TestProviderPayloadIFTTTAndTelegram`.
#[test]
fn test_provider_payload_ifttt_and_telegram() {
    let body = build_payload("ifttt", "msg", "two", "three", "").expect("ifttt");
    let m: HashMap<String, String> = serde_json::from_slice(&body).expect("ifttt JSON");
    assert_eq!(
        m,
        HashMap::from([
            ("value1".to_string(), "msg".to_string()),
            ("value2".to_string(), "two".to_string()),
            ("value3".to_string(), "three".to_string()),
        ])
    );

    let body = build_payload("telegram", "hi", "", "", "42").expect("telegram");
    let tg: HashMap<String, String> = serde_json::from_slice(&body).expect("telegram JSON");
    assert_eq!(
        tg,
        HashMap::from([
            ("chat_id".to_string(), "42".to_string()),
            ("text".to_string(), "hi".to_string()),
        ])
    );
}

/// Go `TestBuildPayloadUnknownProvider`.
#[test]
fn test_build_payload_unknown_provider() {
    assert!(build_payload("webex", "x", "", "", "").is_err());
}

/// Go `TestCreateToolSetRequiresURL`.
#[test]
fn test_create_tool_set_requires_url() {
    let err = WebhookToolSet::create_tool_set(
        &webhook_toolset(WebhookToolConfig::default()),
        Arc::new(PassthroughExpander),
    )
    .expect_err("missing url");
    assert!(err.to_string().contains("url"), "{err}");
}

/// Go `TestCreateToolSetRejectsUnknownProvider`.
#[test]
fn test_create_tool_set_rejects_unknown_provider() {
    assert!(WebhookToolSet::create_tool_set(
        &webhook_toolset(WebhookToolConfig {
            url: "https://x/y".to_string(),
            provider: "webex".to_string(),
            ..Default::default()
        }),
        Arc::new(PassthroughExpander),
    )
    .is_err());
}

/// Go `TestCreateToolSetTelegramRequiresChatID`.
#[test]
fn test_create_tool_set_telegram_requires_chat_id() {
    let err = WebhookToolSet::create_tool_set(
        &webhook_toolset(WebhookToolConfig {
            url: "https://x/y".to_string(),
            provider: "telegram".to_string(),
            ..Default::default()
        }),
        Arc::new(PassthroughExpander),
    )
    .expect_err("telegram without chat_id");
    assert!(err.to_string().contains("chat_id"), "{err}");
}

/// Go `TestCreateToolSetOK`.
#[tokio::test]
async fn test_create_tool_set_ok() {
    let ts = WebhookToolSet::create_tool_set(
        &webhook_toolset(WebhookToolConfig {
            url: "https://x/y".to_string(),
            provider: "slack".to_string(),
            ..Default::default()
        }),
        Arc::new(PassthroughExpander),
    )
    .expect("valid slack webhook");
    let toolz = ts.tools(&Context::background()).await.expect("tools");
    assert_eq!(toolz.len(), 1);
    assert_eq!(toolz[0].name, TOOL_NAME_SEND_WEBHOOK);
}

/// Go `TestDeliverSucceedsFirstAttempt`.
#[tokio::test]
async fn test_deliver_succeeds_first_attempt() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, slept) = new_ts(fd.clone());

    let (msg, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(!failed, "{msg}");
    assert_eq!(fd.calls(), 1);
    assert!(slept.lock().unwrap().is_empty());
    assert_eq!(fd.last_body()["text"], "hi");
}

/// Go `TestDeliverRetriesTransientThenSucceeds`.
#[tokio::test]
async fn test_deliver_retries_transient_then_succeeds() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![500, 503, 200],
        ..Default::default()
    });
    let (ts, slept) = new_ts(fd.clone());

    let (msg, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(!failed, "{msg}");
    assert_eq!(fd.calls(), 3);
    assert_eq!(slept.lock().unwrap().len(), 2);
}

/// Go `TestDeliverHonoursRetryAfter`.
#[tokio::test]
async fn test_deliver_honours_retry_after() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![429, 200],
        retry_after: "2".to_string(),
        ..Default::default()
    });
    let (ts, slept) = new_ts(fd.clone());

    let (_, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(!failed);
    assert_eq!(*slept.lock().unwrap(), [Duration::from_secs(2)]);
}

/// Go `TestDeliverPermanentFailureDoesNotRetry`.
#[tokio::test]
async fn test_deliver_permanent_failure_does_not_retry() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![400],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());

    let (msg, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(failed);
    assert!(msg.contains("permanently"), "{msg}");
    assert_eq!(fd.calls(), 1);
}

/// Go `TestDeliverExhaustsAttempts`.
#[tokio::test]
async fn test_deliver_exhausts_attempts() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![500],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());

    let (msg, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(failed);
    assert!(msg.contains("failed after"), "{msg}");
    assert_eq!(ts.state.max_attempts, fd.calls());
}

/// Go `TestRetryDelayCapsRetryAfter`.
#[tokio::test]
async fn test_retry_delay_caps_retry_after() {
    let (ts, _slept) = new_ts(Arc::new(FakeDoer::default()));
    assert_eq!(
        ts.state.retry_delay(1, Duration::from_secs(5)),
        Duration::from_secs(5)
    );
    assert_eq!(
        ts.state.retry_delay(1, Duration::from_secs(3600)),
        ruagent_support::backoff::MAX_RETRY_AFTER_WAIT
    );
    assert!(ts.state.retry_delay(1, Duration::ZERO) > Duration::ZERO);
}

/// Go `TestParseRetryAfter`.
#[test]
fn test_parse_retry_after() {
    assert_eq!(parse_retry_after("3"), Duration::from_secs(3));
    assert_eq!(parse_retry_after(""), Duration::ZERO);
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT"),
        Duration::ZERO
    );
    assert_eq!(parse_retry_after("-1"), Duration::ZERO);
}

/// Go `TestSendIsNonBlockingAndRecallsOnFailure`.
///
/// Port deviation: Go's `send` stores the call's runtime for the background
/// recall; the port recalls through the owner-injected handle, so the test
/// injects `rt` before sending.
#[tokio::test]
async fn test_send_is_non_blocking_and_recalls_on_failure() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![500],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));

    let res = ts
        .send(&Context::background(), &send_args("alert"), rt.as_ref())
        .await;
    assert!(!res.is_error, "{}", res.output);
    assert!(res.output.contains("Queued"), "{}", res.output);

    ts.stop(&Context::background()).await.expect("stop");

    let msgs = rt.messages();
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].contains("failed after"), "{}", msgs[0]);
}

/// Go `TestSendAsyncSuccessDoesNotRecall`.
#[tokio::test]
async fn test_send_async_success_does_not_recall() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd);
    let rt = Arc::new(FakeRuntime::recalling());
    ts.set_runtime(Some(rt.clone()));

    ts.send(&Context::background(), &send_args("ok"), rt.as_ref())
        .await;
    ts.stop(&Context::background()).await.expect("stop");
    assert!(rt.messages().is_empty());
}

/// Go `TestSendFallsBackToSyncWithoutRecall`.
#[tokio::test]
async fn test_send_falls_back_to_sync_without_recall() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());

    let res = ts
        .send(
            &Context::background(),
            &send_args("hi"),
            &FakeRuntime::default(),
        )
        .await;
    assert!(!res.is_error);
    assert!(res.output.contains("Delivered"), "{}", res.output);
    assert_eq!(fd.calls(), 1);
}

/// Go `TestSendSuppressesDuplicates`.
#[tokio::test]
async fn test_send_suppresses_duplicates() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());
    *ts.state.min_interval.lock().unwrap() = Duration::ZERO;

    ts.send(
        &Context::background(),
        &send_args("same"),
        &FakeRuntime::default(),
    )
    .await;

    let res = ts
        .send(
            &Context::background(),
            &send_args("same"),
            &FakeRuntime::default(),
        )
        .await;
    assert!(res.output.contains("Suppressed"), "{}", res.output);
    assert_eq!(fd.calls(), 1);
}

/// Go `TestSendRateLimits`.
#[tokio::test]
async fn test_send_rate_limits() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());

    ts.send(
        &Context::background(),
        &send_args("first"),
        &FakeRuntime::default(),
    )
    .await;

    let res = ts
        .send(
            &Context::background(),
            &send_args("second"),
            &FakeRuntime::default(),
        )
        .await;
    assert!(res.is_error);
    assert!(res.output.contains("rate limited"), "{}", res.output);
    assert_eq!(fd.calls(), 1);
}

/// Go `TestSendRequiresMessage`.
#[tokio::test]
async fn test_send_requires_message() {
    let (ts, _slept) = new_ts(Arc::new(FakeDoer::default()));
    let res = ts
        .send(
            &Context::background(),
            &send_args("  "),
            &FakeRuntime::default(),
        )
        .await;
    assert!(res.is_error);
}

/// Go `TestRequestCarriesHeadersAndUserAgent`.
#[tokio::test]
async fn test_request_carries_headers_and_user_agent() {
    let fd = Arc::new(FakeDoer {
        statuses: vec![200],
        ..Default::default()
    });
    let (ts, _slept) = new_ts(fd.clone());
    ts.state
        .cfg
        .lock()
        .unwrap()
        .headers
        .insert("Authorization".to_string(), "Bearer tok".to_string());

    let (_, failed) = ts.deliver(&Context::background(), &send_args("hi")).await;
    assert!(!failed);

    let req = fd.reqs().into_iter().next().expect("recorded");
    assert_eq!(req.method, reqwest::Method::POST);
    assert_eq!(
        req.headers.get("Content-Type").expect("set"),
        "application/json"
    );
    assert_eq!(req.headers.get("Authorization").expect("set"), "Bearer tok");
    assert!(!req.headers.get("User-Agent").expect("set").is_empty());
}

/// Go `TestStartStopIsClean`.
#[tokio::test]
async fn test_start_stop_is_clean() {
    let (ts, _slept) = new_ts(Arc::new(FakeDoer::default()));
    ts.start(&Context::background()).await.expect("start");
    ts.stop(&Context::background()).await.expect("stop");
}

/// Go `TestInstructions`.
#[tokio::test]
async fn test_instructions() {
    let (ts, _slept) = new_ts(Arc::new(FakeDoer::default()));
    assert!(!ts.instructions().is_empty());
}
