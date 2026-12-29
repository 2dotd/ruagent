//! Port of docker-agent `pkg/runtime/fallback_test.go`.

use std::sync::Arc;
use std::time::Duration;

use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error};

use super::*;
use crate::modelerrors::{StatusError, to_error};
use crate::runtime::{Event, LocalRuntime, Runtime};
use crate::session::Session;
use crate::team::Team;
use crate::testutil::{FakeProvider, Script, StreamBuilder};

fn ok(content: &str) -> Script {
    Script::Stream(
        StreamBuilder::new()
            .add_content(content)
            .add_stop_with_usage(10, 5),
    )
}
fn fail(msg: &'static str) -> Script {
    Script::fail_with(move || Error::Provider(msg.into()))
}
fn status(code: u16) -> Script {
    Script::fail_with(move || to_error(StatusError::new(code, "err")))
}

async fn run(rt: &LocalRuntime) -> Vec<Event> {
    let sess = Session::new().with_user_message("test").shared();
    let mut rx = rt.run_stream(&Context::background(), sess);
    let mut out = Vec::new();
    while let Some(e) = rx.recv().await {
        out.push(e);
    }
    out
}

fn got_content(evs: &[Event], s: &str) -> bool {
    evs.iter()
        .any(|e| matches!(e, Event::AgentChoice { content, .. } if content == s))
}
fn errors(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match e {
            Event::Error { error, .. } => Some(error.clone()),
            _ => None,
        })
        .collect()
}

fn rt_for(a: Arc<crate::agent::Agent>) -> LocalRuntime {
    LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .build()
        .unwrap()
}

#[test]
fn build_model_chain_shapes() {
    let p: Arc<dyn Provider> = FakeProvider::new("p/primary");
    let c = build_model_chain(p.clone(), &[]);
    assert_eq!(c.len(), 1);
    assert!(!c[0].is_fallback && c[0].index.is_none());
    let f: Arc<dyn Provider> = FakeProvider::new("p/fb");
    let c = build_model_chain(p, &[f.clone(), f]);
    assert_eq!(c.len(), 3);
    assert_eq!((c[1].index, c[2].index), (Some(0), Some(1)));
    assert!(c[2].is_fallback);
}

#[test]
fn effective_retries_and_cooldown() {
    let a = |r| {
        crate::agent::Agent::builder("a", "")
            .with_fallback_retries(r)
            .build()
    };
    assert_eq!(get_effective_retries(&a(0)), DEFAULT_RETRIES as usize);
    assert_eq!(get_effective_retries(&a(-1)), 0);
    assert_eq!(get_effective_retries(&a(5)), 5);
    let a = crate::agent::Agent::new("a", "");
    assert_eq!(get_effective_cooldown(&a), DEFAULT_COOLDOWN);
    let a = crate::agent::Agent::builder("a", "")
        .with_fallback_cooldown(Duration::from_secs(5))
        .build();
    assert_eq!(get_effective_cooldown(&a), Duration::from_secs(5));
}

#[test]
fn idle_retry_eligibility() {
    let idle = Error::Other(anyhow::Error::new(
        crate::runtime::streaming::StreamIdleError,
    ));
    let allow = IdleStreamRetryAllowance::enabled("p");
    assert!(allow.eligible(&idle, &StreamResult::default()));
    let started = StreamResult {
        response_started: true,
        ..Default::default()
    };
    assert!(
        !allow.eligible(&idle, &started),
        "a started response is not retried"
    );
    assert!(!allow.eligible(&Error::Provider("x".into()), &StreamResult::default()));
}

#[tokio::test(start_paused = true)]
async fn fallback_order() {
    let primary =
        FakeProvider::with_scripts("primary/failing", vec![fail("500 internal server error")]);
    let fb1 =
        FakeProvider::with_scripts("fallback1/failing", vec![fail("503 service unavailable")]);
    let fb2 = FakeProvider::with_scripts("fallback2/success", vec![ok("Success from fallback2")]);
    let a = crate::agent::Agent::builder("root", "test")
        .with_model(primary)
        .with_fallback_model(fb1.clone())
        .with_fallback_model(fb2)
        .with_fallback_retries(-1)
        .build();
    let evs = run(&rt_for(a)).await;
    assert!(
        got_content(&evs, "Success from fallback2"),
        "{:?}",
        errors(&evs)
    );
    assert!(evs.iter().any(|e| matches!(e, Event::ModelFallback { fallback_model, .. } if fallback_model == "fallback2/success")));
}

#[tokio::test(start_paused = true)]
async fn non_retryable_skips_straight_to_fallback() {
    let primary = FakeProvider::with_scripts("primary/auth-fail", vec![status(401)]);
    let fb = FakeProvider::with_scripts("fallback/success", vec![ok("Should see this")]);
    let a = crate::agent::Agent::builder("root", "test")
        .with_model(primary.clone())
        .with_fallback_model(fb)
        .build();
    let evs = run(&rt_for(a)).await;
    assert!(got_content(&evs, "Should see this"));
    assert_eq!(primary.call_count(), 1, "401 is never retried");
}

#[tokio::test(start_paused = true)]
async fn fallback_retries_with_backoff() {
    let primary =
        FakeProvider::with_scripts("primary/failing", vec![fail("500 internal server error")]);
    let fb = FakeProvider::with_scripts(
        "fallback/counting",
        vec![
            fail("503 service unavailable"),
            fail("503 service unavailable"),
            ok("Success after retries"),
        ],
    );
    let a = crate::agent::Agent::builder("root", "test")
        .with_model(primary.clone())
        .with_fallback_model(fb.clone())
        .with_fallback_retries(3)
        .build();
    let evs = run(&rt_for(a)).await;
    assert!(got_content(&evs, "Success after retries"));
    assert_eq!(fb.call_count(), 3, "2 failures + 1 success");
    assert_eq!(primary.call_count(), 4, "primary gets 1 + 3 retries");
}

#[tokio::test(start_paused = true)]
async fn primary_success_never_touches_fallback() {
    let primary = FakeProvider::with_scripts("p/ok", vec![ok("hi")]);
    let fb = FakeProvider::with_scripts("p/fb", vec![ok("nope")]);
    let a = crate::agent::Agent::builder("root", "")
        .with_model(primary)
        .with_fallback_model(fb.clone())
        .build();
    let evs = run(&rt_for(a)).await;
    assert!(got_content(&evs, "hi"));
    assert_eq!(fb.call_count(), 0);
    assert!(!evs.iter().any(|e| matches!(e, Event::ModelFallback { .. })));
}

#[tokio::test(start_paused = true)]
async fn rate_limit_with_fallbacks_skips_and_sets_cooldown() {
    let primary = FakeProvider::with_scripts("p/primary", vec![status(429), ok("primary back")]);
    let fb = FakeProvider::with_scripts("p/fb", vec![ok("from fallback")]);
    let a = crate::agent::Agent::builder("root", "")
        .with_model(primary.clone())
        .with_fallback_model(fb.clone())
        .with_fallback_retries(3)
        .build();
    let rt = rt_for(a.clone());
    let evs = run(&rt).await;
    assert!(got_content(&evs, "from fallback"));
    assert_eq!(
        primary.call_count(),
        1,
        "429 is not retried when fallbacks exist"
    );
    let state = rt
        .inner
        .fallback
        .cooldowns
        .get("root")
        .expect("sticky cooldown");
    assert_eq!(state.fallback_index, 0);
    assert_eq!(rt.inner.fallback.chain_start_index(&a, 1), 1);

    // During the cooldown the primary is skipped entirely.
    let evs = run(&rt).await;
    assert!(got_content(&evs, "from fallback"));
    assert_eq!(primary.call_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn rate_limit_without_fallbacks_fails_immediately_by_default() {
    let primary = FakeProvider::with_scripts("p/primary", vec![status(429)]);
    let a = crate::agent::Agent::builder("root", "")
        .with_model(primary.clone())
        .with_fallback_retries(3)
        .build();
    let evs = run(&rt_for(a)).await;
    assert_eq!(primary.call_count(), 1);
    let errs = errors(&evs);
    assert_eq!(errs.len(), 1);
    assert!(errs[0].starts_with("model failed: "), "{errs:?}");
}

#[tokio::test(start_paused = true)]
async fn rate_limit_opt_in_retries_same_model() {
    let primary = FakeProvider::with_scripts(
        "p/primary",
        vec![status(429), status(429), ok("third time")],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(primary.clone())
        .with_fallback_retries(3)
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .with_retry_on_rate_limit()
        .build()
        .unwrap();
    let evs = run(&rt).await;
    assert!(got_content(&evs, "third time"));
    assert_eq!(primary.call_count(), 3);
}

#[tokio::test(start_paused = true)]
async fn retry_after_is_honoured() {
    let p = FakeProvider::with_scripts(
        "p/primary",
        vec![
            Script::fail_with(|| {
                to_error(StatusError::new(503, "busy").with_retry_after(Duration::from_secs(7)))
            }),
            ok("done"),
        ],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .build();
    let rt = rt_for(a);
    let start = tokio::time::Instant::now();
    let evs = run(&rt).await;
    assert!(got_content(&evs, "done"));
    assert!(
        start.elapsed() >= Duration::from_secs(7),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn all_models_failed_prefix_and_error_code() {
    let p = FakeProvider::with_scripts("p/primary", vec![status(400)]);
    let f = FakeProvider::with_scripts("p/fb", vec![status(400)]);
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p)
        .with_fallback_model(f)
        .build();
    let evs = run(&rt_for(a)).await;
    let err = evs
        .iter()
        .find_map(|e| match e {
            Event::Error { error, code, .. } => Some((error.clone(), code.clone())),
            _ => None,
        })
        .unwrap();
    assert!(err.0.starts_with("all models failed: "), "{err:?}");
    assert_eq!(err.1, "model_error");
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_backoff_stops() {
    let p = FakeProvider::with_scripts("p/primary", vec![status(503)]);
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .with_fallback_retries(5)
        .build();
    let rt = rt_for(a);
    let ctx = Context::background();
    let sess = Session::new().with_user_message("x").shared();
    let mut rx = rt.run_stream(&ctx, sess);
    tokio::time::sleep(Duration::from_millis(50)).await;
    ctx.cancel.cancel();
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        evs.push(e);
    }
    assert!(p.call_count() < 6, "backoff aborted on cancel");
    match evs.last().unwrap() {
        Event::StreamStopped { reason, .. } => assert_eq!(reason, "error"),
        e => panic!("last event must be stream_stopped, got {e:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn idle_retry_is_one_extra_immediate_request() {
    let p = FakeProvider::with_scripts(
        "p/primary",
        vec![
            Script::Stream(StreamBuilder::new().add_stall(Duration::from_secs(60))),
            ok("after idle"),
        ],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .with_fallback_retries(-1)
        .build();
    let mut fe = FallbackExecutor::new(Arc::new(chrono::Utc::now));
    fe.stream_idle_timeout = Some(Duration::from_secs(5));
    let sess = Session::new().shared();
    let (sink, mut rx) = EventSink::channel();
    let mut allow = IdleStreamRetryAllowance::enabled("parent");
    let (res, _) = fe
        .execute(
            &Context::background(),
            &a,
            p.clone(),
            &[],
            &[],
            &sess,
            &sink,
            Some(&mut allow),
            None::<fn() -> std::future::Ready<ruagent_core::Result<()>>>,
        )
        .await
        .unwrap();
    assert_eq!(res.content, "after idle");
    assert!(!allow.remaining, "allowance consumed");
    assert_eq!(p.call_count(), 2);
    drop(sink);
    let mut warned = false;
    while let Some(e) = rx.recv().await {
        warned |= matches!(e, Event::Warning { message, .. } if message.contains("retrying once"));
    }
    assert!(warned);

    // Without allowance the idle error is classified like any other.
    let p2 = FakeProvider::with_scripts(
        "p/primary",
        vec![Script::Stream(
            StreamBuilder::new().add_stall(Duration::from_secs(60)),
        )],
    );
    let (sink, _rx) = EventSink::channel();
    let err = fe
        .execute(
            &Context::background(),
            &a,
            p2.clone(),
            &[],
            &[],
            &sess,
            &sink,
            None,
            None::<fn() -> std::future::Ready<ruagent_core::Result<()>>>,
        )
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("model failed"), "{err}");
}

/// Go `TestFallbackExecutor_DeniedIdleRetryPreservesAllowanceAndEmitsNothing`:
/// a denial aborts the whole call with its own error — no generic model
/// handling, no allowance consumption, nothing on the sink.
#[tokio::test(start_paused = true)]
async fn denied_idle_retry_preserves_allowance_and_emits_nothing() {
    let p = FakeProvider::with_scripts(
        "p/primary",
        vec![Script::Stream(
            StreamBuilder::new().add_stall(Duration::from_secs(60)),
        )],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .with_fallback_retries(-1)
        .build();
    let mut fe = FallbackExecutor::new(Arc::new(chrono::Utc::now));
    fe.stream_idle_timeout = Some(Duration::from_secs(5));
    let sess = Session::new().shared();
    let (sink, mut rx) = EventSink::channel();
    let mut allow = IdleStreamRetryAllowance::enabled("parent");
    let err = fe
        .execute(
            &Context::background(),
            &a,
            p.clone(),
            &[],
            &[],
            &sess,
            &sink,
            Some(&mut allow),
            Some(|| std::future::ready(Err(Error::Other(anyhow::anyhow!("not admitted"))))),
        )
        .await
        .err()
        .unwrap();
    // Go asserts ErrorIs on the sentinel; the Rust Error has no identity
    // chain, so the distinguishing message stands in.
    assert!(err.to_string().contains("not admitted"), "{err}");
    assert_eq!(p.call_count(), 1, "the denial must not retry");
    assert!(allow.remaining, "denial preserves the allowance");
    drop(sink);
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        evs.push(e);
    }
    assert!(evs.is_empty(), "denial emits nothing: {evs:?}");
}

/// Go `TestFallbackExecutor_CancellationBeforeIdleRetryAdmission`: a stream
/// that cancels the run before surfacing the idle error never reaches
/// admission. Go's `cancelOnRecvIdleStream` cancels inside `Recv`; the Rust
/// provider below cancels its token in the stream's first poll, the same
/// ordering (`ctx.child()` cancels with the parent token).
#[tokio::test(start_paused = true)]
async fn cancellation_before_idle_retry_admission() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::runtime::streaming::StreamIdleError;
    use async_trait::async_trait;
    use ruagent_core::provider::{MessageStream, ModelId};

    struct CancelOnIdle(tokio_util::sync::CancellationToken, Arc<AtomicUsize>);

    #[async_trait]
    impl Provider for CancelOnIdle {
        fn id(&self) -> ModelId {
            ModelId::parse("test/model").unwrap_or_default()
        }
        async fn create_chat_completion_stream(
            &self,
            _ctx: &Context,
            _messages: &[Message],
            _tools: &[Tool],
        ) -> Result<MessageStream> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let token = self.0.clone();
            Ok(Box::pin(futures::stream::once(async move {
                token.cancel();
                Err(Error::Other(
                    anyhow::Error::new(StreamIdleError).context("stream went idle"),
                ))
            })))
        }
    }

    let ctx = Context::background();
    let calls = Arc::new(AtomicUsize::new(0));
    let p: Arc<dyn Provider> = Arc::new(CancelOnIdle(ctx.cancel.clone(), calls.clone()));
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .build();
    let mut fe = FallbackExecutor::new(Arc::new(chrono::Utc::now));
    fe.stream_idle_timeout = Some(Duration::from_secs(5));
    let sess = Session::new().shared();
    let (sink, _rx) = EventSink::channel();
    let mut allow = IdleStreamRetryAllowance::enabled("parent");
    let checks = Arc::new(AtomicUsize::new(0));
    let err = fe
        .execute(
            &ctx,
            &a,
            p.clone(),
            &[],
            &[],
            &sess,
            &sink,
            Some(&mut allow),
            Some({
                let checks = checks.clone();
                move || {
                    checks.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(Ok(()))
                }
            }),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Cancelled), "{err}");
    assert_eq!(checks.load(Ordering::SeqCst), 0, "admission never runs");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Go `TestFallbackExecutor_CancellationAfterIdleRetryAdmission`: admission
/// runs exactly once, and the cancellation observed after it stops the run
/// before the allowance is consumed.
#[tokio::test(start_paused = true)]
async fn cancellation_after_idle_retry_admission() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let p = FakeProvider::with_scripts(
        "p/primary",
        vec![Script::Stream(
            StreamBuilder::new().add_stall(Duration::from_secs(60)),
        )],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .build();
    let mut fe = FallbackExecutor::new(Arc::new(chrono::Utc::now));
    fe.stream_idle_timeout = Some(Duration::from_secs(5));
    let ctx = Context::background();
    let token = ctx.cancel.clone();
    let sess = Session::new().shared();
    let (sink, mut rx) = EventSink::channel();
    let mut allow = IdleStreamRetryAllowance::enabled("parent");
    let checks = Arc::new(AtomicUsize::new(0));
    let err = fe
        .execute(
            &ctx,
            &a,
            p.clone(),
            &[],
            &[],
            &sess,
            &sink,
            Some(&mut allow),
            Some({
                let checks = checks.clone();
                move || {
                    checks.fetch_add(1, Ordering::SeqCst);
                    token.cancel();
                    std::future::ready(Ok(()))
                }
            }),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Cancelled), "{err}");
    assert_eq!(checks.load(Ordering::SeqCst), 1);
    assert_eq!(p.call_count(), 1);
    assert!(allow.remaining, "the run stopped before consumption");
    drop(sink);
    let mut evs = Vec::new();
    while let Some(e) = rx.recv().await {
        evs.push(e);
    }
    assert!(evs.is_empty(), "{evs:?}");
}

/// Go `TestFallbackExecutor_IdleRetryStopsForBudget`: the production budget
/// admission closure denies with `Error::BudgetExhausted` (Go
/// `budgetAdmissionError`), which aborts the idle retry exactly like any
/// other denial.
#[tokio::test(start_paused = true)]
async fn idle_retry_stops_for_budget() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let p = FakeProvider::with_scripts(
        "p/primary",
        vec![Script::Stream(
            StreamBuilder::new().add_stall(Duration::from_secs(60)),
        )],
    );
    let a = crate::agent::Agent::builder("root", "")
        .with_model(p.clone())
        .build();
    let mut fe = FallbackExecutor::new(Arc::new(chrono::Utc::now));
    fe.stream_idle_timeout = Some(Duration::from_secs(5));
    let sess = Session::new().shared();
    let (sink, _rx) = EventSink::channel();
    let mut allow = IdleStreamRetryAllowance::enabled("parent");
    let checks = Arc::new(AtomicUsize::new(0));
    let err = fe
        .execute(
            &Context::background(),
            &a,
            p.clone(),
            &[],
            &[],
            &sess,
            &sink,
            Some(&mut allow),
            Some({
                let checks = checks.clone();
                move || {
                    checks.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(Err(Error::BudgetExhausted))
                }
            }),
        )
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::BudgetExhausted), "{err}");
    assert_eq!(checks.load(Ordering::SeqCst), 1);
}
