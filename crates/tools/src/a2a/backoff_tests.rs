//! Port of `pkg/tools/a2a/backoff_test.go`: drives a real toolset through
//! `StartableToolSet::try_start` against a card server, proving the chain
//! enrich_card_error → start → the backoff gate end to end.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::tools::ToolSet;
use ruagent_support::modelerrors::StatusError;
use tokio::time::Instant;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::client::WELL_KNOWN_AGENT_CARD_PATH;
use super::testserver::{allow_private, ctx, v0_agent, v0_card};
use super::A2aToolset;
use crate::errors::find;
use crate::startable::{StartableOpts, StartableToolSet};

async fn always(status: u16) -> MockServer {
    let srv = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(status))
        .mount(&srv)
        .await;
    srv
}

async fn attempts(srv: &MockServer) -> usize {
    srv.received_requests().await.unwrap_or_default().len()
}

/// A fake clock the test moves forward, and identity jitter.
fn fake_clock() -> (Arc<Mutex<Instant>>, StartableOpts) {
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock = now.clone();
    let opts = StartableOpts::default()
        .with_start_retry_clock(move || *clock.lock().unwrap())
        .with_start_retry_jitter(|d| d);
    (now, opts)
}

fn startable(url: &str, opts: StartableOpts) -> Arc<StartableToolSet> {
    let toolset: Arc<dyn ToolSet> = Arc::new(A2aToolset::new("test", url, None, allow_private()));
    StartableToolSet::new(toolset, opts)
}

#[tokio::test]
async fn backoff_gate_a2a_retryable_status_paces_start() {
    let srv = always(503).await;
    let (now, opts) = fake_clock();
    let s = startable(&srv.uri(), opts);

    // Attempt 1: the gate is idle, the real resolution runs, fails, and
    // arms the gate.
    let err = s.try_start(&ctx()).await.expect_err("first TryStart fails");
    let after_first = attempts(&srv).await;
    assert!(after_first > 0, "first TryStart must hit the server");
    let se = find::<StatusError>(&err).expect("the gate-arming error must carry the StatusError");
    assert_eq!(se.status_code, 503);

    // Immediately after: the gate blocks the retry.
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(
        attempts(&srv).await,
        after_first,
        "gate must block the retry from reaching the server"
    );

    // Past the backoff window (beyond the 5-minute cap): the gate opens.
    *now.lock().unwrap() += Duration::from_secs(6 * 60);
    assert!(s.try_start(&ctx()).await.is_err());
    assert!(
        attempts(&srv).await > after_first,
        "gate must open and retry once the window elapses"
    );
}

#[tokio::test]
async fn backoff_gate_a2a_non_retryable_status_fails_promptly() {
    let srv = always(403).await;
    let s = startable(&srv.uri(), StartableOpts::default());

    let mut prev = 0;
    for _ in 0..3 {
        assert!(s.try_start(&ctx()).await.is_err());
        let cur = attempts(&srv).await;
        assert!(
            cur > prev,
            "403 must reach the server every turn, no pacing"
        );
        prev = cur;
    }
}

/// The card endpoint: 503 while failing, else a working card.
struct Recovering {
    failing: Arc<AtomicBool>,
    card: serde_json::Value,
}

impl Respond for Recovering {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.failing.load(Ordering::SeqCst) {
            ResponseTemplate::new(503)
        } else {
            ResponseTemplate::new(200).set_body_json(self.card.clone())
        }
    }
}

#[tokio::test]
async fn backoff_gate_a2a_recovers_after_backoff_window() {
    let rpc = MockServer::start().await;
    v0_agent("/", "ok").mount(&rpc).await;

    let failing = Arc::new(AtomicBool::new(true));
    let card_server = MockServer::start().await;
    Mock::given(wiremock::matchers::path(WELL_KNOWN_AGENT_CARD_PATH))
        .respond_with(Recovering {
            failing: failing.clone(),
            card: v0_card(&rpc.uri(), true),
        })
        .mount(&card_server)
        .await;

    let (now, opts) = fake_clock();
    let s = startable(&card_server.uri(), opts);

    // Attempt 1: failing, the gate arms.
    let err = s.try_start(&ctx()).await.expect_err("first TryStart fails");
    assert!(find::<StatusError>(&err).is_some());

    // Attempt 2, within the window: blocked, no new request.
    let after_first = attempts(&card_server).await;
    assert!(s.try_start(&ctx()).await.is_err());
    assert_eq!(
        attempts(&card_server).await,
        after_first,
        "gate must block the retry from reaching the server"
    );

    // The server recovers and the window elapses: the toolset starts.
    failing.store(false, Ordering::SeqCst);
    *now.lock().unwrap() += Duration::from_secs(6 * 60);
    let started = s.try_start(&ctx()).await.expect("TryStart after recovery");
    assert!(
        started,
        "toolset must actually start once the server recovers, not merely stop erroring"
    );
}
