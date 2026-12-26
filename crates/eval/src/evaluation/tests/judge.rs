//! Ports of `judge_test.go`, `judge_llm_test.go`, `judge_model_test.go` and
//! `judge_evaluator_test.go`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ruagent_core::Context;
use serde_json::json;
use tokio::sync::{mpsc, Semaphore};

use super::support::*;
use crate::evaluation::judge_evaluator::EvaluatorJudge;
use crate::evaluation::judge_factory::create_judge_model;
use crate::evaluation::*;

/// Go `judgeBackendFunc` (synchronous form).
pub struct BackendFn<F>(pub F);

#[async_trait]
impl<F> JudgeBackend for BackendFn<F>
where
    F: Fn(&str, &str) -> crate::evaluation::Result<Judgment> + Send + Sync,
{
    async fn check(&self, _: &Context, transcript: &str, criterion: &str) -> crate::evaluation::Result<Judgment> {
        (self.0)(transcript, criterion)
    }
}

fn dummy_model() -> Arc<dyn ruagent_core::provider::Provider> {
    ReplayProvider::new(vec![])
}

#[test]
fn test_new_judge() {
    for (name, concurrency, want) in [
        ("concurrency 0 defaults to 1", 0, 1),
        ("custom concurrency", 5, 5),
        ("negative concurrency defaults to 1", -3, 1),
    ] {
        let judge = Judge::new(dummy_model(), concurrency);
        assert_eq!(judge.concurrency(), want, "{name}");
        assert_eq!(judge.backend_kind(), "llm");
    }
}

#[tokio::test]
async fn test_judge_check_relevance_empty_criteria() {
    let (results, err) = Judge::new(dummy_model(), 1)
        .check_relevance(&Context::background(), "some response", &[])
        .await;
    assert!(results.is_empty());
    err.unwrap();
}

#[tokio::test]
async fn test_judge_check_relevance_context_canceled() {
    let ctx = Context::background();
    ctx.cancel.cancel();
    let criteria = strings(&["criterion1", "criterion2", "criterion3"]);
    let (results, err) = Judge::new(dummy_model(), 2)
        .check_relevance(&ctx, "some response", &criteria)
        .await;
    assert_eq!(results.len(), 3);
    let err = err.unwrap_err();
    assert!(err.to_string().contains("context cancelled"), "{err}");
    assert!(err.is_canceled());
    assert_eq!(err.to_string().lines().count(), 3, "one joined line per criterion");
    assert!(err.to_string().starts_with(r#"checking "criterion1": context cancelled: context canceled"#));
}

#[tokio::test]
async fn test_judge_backend_validation() {
    for (name, verdict, fail, want) in [
        ("pass", Judgment { passed: true, ..Default::default() }, false, ""),
        ("fail", Judgment::default(), false, "expected the test criterion to pass"),
        ("error", Judgment::default(), true, "judge model validation failed"),
    ] {
        let backend = BackendFn(move |t: &str, c: &str| {
            assert_eq!(t, "The sky is blue.");
            assert_eq!(c, "The response mentions a color.");
            if fail {
                Err(Error::DeadlineExceeded)
            } else {
                Ok(verdict.clone())
            }
        });
        let res = Judge::with_backend(Arc::new(backend), 1).validate(&Context::background()).await;
        if want.is_empty() {
            res.unwrap();
        } else {
            let err = res.unwrap_err();
            assert!(err.to_string().contains(want), "{name}: {err}");
            if fail {
                assert!(err.is(&|e| matches!(e, Error::DeadlineExceeded)), "{name}");
            }
        }
    }
}

struct GatedBackend {
    entered: mpsc::UnboundedSender<String>,
    release: Arc<Semaphore>,
}

#[async_trait]
impl JudgeBackend for GatedBackend {
    async fn check(&self, _: &Context, transcript: &str, criterion: &str) -> crate::evaluation::Result<Judgment> {
        assert_eq!(transcript, "transcript");
        self.entered.send(criterion.to_string()).unwrap();
        self.release.acquire().await.unwrap().forget();
        Ok(Judgment { passed: criterion == "first", reason: criterion.into(), probability: Some(0.75) })
    }
}

#[tokio::test]
async fn test_judge_backend_concurrency_and_order() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let release = Arc::new(Semaphore::new(0));
    let judge = Arc::new(Judge::with_backend(Arc::new(GatedBackend { entered: tx, release: release.clone() }), 2));
    let j = judge.clone();
    let task = tokio::spawn(async move {
        j.check_relevance(&Context::background(), "transcript", &strings(&["first", "second"])).await
    });
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("backend checks did not run concurrently");
    }
    release.add_permits(2);
    let (results, err) = tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    err.unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!((results[0].criterion.as_str(), results[0].passed), ("first", true));
    assert_eq!((results[1].criterion.as_str(), results[1].passed), ("second", false));
    assert_eq!(results[1].reason, "second");
    assert!((results[1].probability.unwrap() - 0.75).abs() < 1e-9);
}

#[tokio::test]
async fn test_llm_judge_backend() {
    for (name, response, reason, passed, want_err) in [
        ("pass", r#"{"result":"pass","reason":"satisfied"}"#, "satisfied", true, false),
        ("fail", r#"{"result":"fail","reason":"not satisfied"}"#, "not satisfied", false, false),
        ("invalid JSON", "not JSON", "", false, true),
    ] {
        let judge = Judge::new(ReplayProvider::content(response), 1);
        let (results, err) = judge
            .check_relevance(&Context::background(), "transcript", &strings(&["criterion"]))
            .await;
        if want_err {
            let err = err.unwrap_err();
            assert!(err.to_string().contains("parsing judge response (length=8)"), "{name}: {err}");
            continue;
        }
        err.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].passed, passed, "{name}");
        assert_eq!(results[0].reason, reason);
        assert!(results[0].probability.is_none());
    }
}

struct FailingProvider;

#[async_trait]
impl ruagent_core::provider::Provider for FailingProvider {
    fn id(&self) -> ruagent_core::provider::ModelId {
        ruagent_core::provider::ModelId::new("test", "fail")
    }
    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[ruagent_core::chat::Message],
        _: &[ruagent_core::tools::Tool],
    ) -> ruagent_core::Result<ruagent_core::provider::MessageStream> {
        Ok(Box::pin(futures::stream::iter([Err(ruagent_core::Error::Provider("stream broke".into()))])))
    }
}

#[tokio::test]
async fn llm_judge_stream_error_is_wrapped() {
    let judge = Judge::new(Arc::new(FailingProvider), 1);
    let err = judge.validate(&Context::background()).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "judge model validation failed: streaming judge response: provider: stream broke"
    );
}

/// Go `TestCreateJudgeModelKnownProvider` (issue #3219), adapted: concrete
/// providers are not ported, so a registry with fake factories checks that
/// the configured registry (not the empty default) builds the judge with the
/// structured-output schema.
#[tokio::test]
async fn test_create_judge_model_known_provider() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rc = RuntimeConfig {
        env_provider: Some(map_env(&[
            ("ANTHROPIC_API_KEY", "test-key"),
            ("OPENAI_API_KEY", "test-key"),
            ("GOOGLE_API_KEY", "test-key"),
        ])),
        provider_registry: Some(fake_registry(&["anthropic", "openai", "google"], seen.clone())),
        ..Default::default()
    };
    for model in [
        "anthropic/claude-opus-4-5-20251101",
        "anthropic/claude-sonnet-4-0",
        "openai/gpt-5",
        "openai/gpt-5.6-terra",
        "google/gemini-2.5-flash",
    ] {
        let judge = create_judge_model(&Context::background(), model, &rc).await.unwrap();
        assert!(judge.is_some(), "{model}");
    }
    {
        // Scoped so the guard drops before the awaits below (the fake
        // registry locks the same mutex inside its factory).
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert!(seen.iter().all(|s| s.structured_output.as_deref() == Some("judge_response")));
        assert_eq!((seen[0].provider.as_str(), seen[0].model.as_str()), ("anthropic", "claude-opus-4-5-20251101"));
        assert!(seen[0].gateway.is_empty(), "no gateway unless configured");
    }

    // The empty default registry reports the unknown provider.
    let err = create_judge_model(&Context::background(), "anthropic/x", &RuntimeConfig::default())
        .await
        .err()
        .unwrap();
    assert!(err.to_string().starts_with("creating judge model: "), "{err}");
    assert!(err.to_string().contains("unknown provider type \"anthropic\""), "{err}");
    assert!(create_judge_model(&Context::background(), "", &rc).await.unwrap().is_none());
}

#[tokio::test]
async fn test_evaluator_judge_check() {
    for (name, p, passed) in [
        ("zero", 0.0, false),
        ("below threshold", 0.4999, false),
        ("threshold", 0.5, true),
        ("above threshold", 0.9, true),
        ("one", 1.0, true),
    ] {
        let client = FnEvaluator(move |_: &Context, state: serde_json::Value| {
            assert_eq!(state, json!({"transcript": "evidence", "criterion": "rubric"}));
            Ok(boolean(p))
        });
        let backend = EvaluatorJudge { client: Arc::new(client) };
        let v = backend.check(&Context::background(), "evidence", "rubric").await.unwrap();
        assert_eq!(v.passed, passed, "{name}");
        assert!((v.probability.unwrap() - p).abs() < 1e-9);
        assert!(v.reason.contains("probability"));
        assert!(v.reason.contains("pass threshold 0.50"));
    }
}

#[tokio::test]
async fn test_evaluator_judge_invalid_results() {
    let r = |kind: &str, p: Option<f64>| Some(EvaluatorResult { kind: kind.into(), probability: p });
    for (name, result) in [
        ("nil result", None),
        ("missing probability", r("boolean", None)),
        ("wrong type", r("score", Some(0.9))),
        ("negative", r("boolean", Some(-0.1))),
        ("greater than one", r("boolean", Some(1.1))),
        ("nan", r("boolean", Some(f64::NAN))),
        ("infinite", r("boolean", Some(f64::INFINITY))),
    ] {
        let backend = EvaluatorJudge {
            client: Arc::new(FnEvaluator(move |_: &Context, _| Ok(result.clone()))),
        };
        assert!(backend.check(&Context::background(), "transcript", "criterion").await.is_err(), "{name}");
    }
}

#[tokio::test]
async fn test_evaluator_judge_errors() {
    let makers: [fn() -> Error; 3] = [|| Error::msg("provider failure"), || Error::Canceled, || Error::DeadlineExceeded];
    for make in makers {
        let backend = EvaluatorJudge {
            client: Arc::new(FnEvaluator(move |_: &Context, _| Err(make()))),
        };
        let judge = Judge::with_backend(Arc::new(backend), 2);
        let (results, err) = judge
            .check_relevance(&Context::background(), "transcript", &strings(&["first", "second"]))
            .await;
        let err = err.unwrap_err();
        let want = make().to_string();
        assert!(err.to_string().contains(&format!("evaluating relevance: {want}")), "{err}");
        assert_eq!(results.len(), 2);
        assert!(!results[0].passed);
        assert!(results[0].probability.is_none());
    }
}

/// Go `TestEvaluatorJudgeUsageObserver`, adapted: the request context (and
/// its values, which Go's usage observer rides on) reaches the evaluator.
#[tokio::test]
async fn test_evaluator_judge_usage_observer() {
    #[derive(Clone)]
    struct Observer(Arc<Mutex<Vec<String>>>);
    let records = Arc::new(Mutex::new(Vec::new()));
    let ctx = Context::background().with_value(Observer(records.clone()));
    let backend = EvaluatorJudge {
        client: Arc::new(FnEvaluator(|ctx: &Context, _| {
            ctx.value::<Observer>().unwrap().0.lock().unwrap().push("test".into());
            Ok(boolean(0.9))
        })),
    };
    backend.check(&ctx, "transcript", "criterion").await.unwrap();
    assert_eq!(records.lock().unwrap().len(), 1);
}

#[test]
fn test_relevance_result_probability_json() {
    for p in [None, Some(0.0), Some(0.9)] {
        let result = RelevanceResult { criterion: "criterion".into(), probability: p, ..Default::default() };
        let data = serde_json::to_string(&result).unwrap();
        assert_eq!(data.contains("probability"), p.is_some());
        let decoded: RelevanceResult = serde_json::from_str(&data).unwrap();
        assert_eq!(decoded, result);
    }
    let data = serde_json::to_string(&RelevanceResult::default()).unwrap();
    assert_eq!(data, r#"{"criterion":"","passed":false,"reason":""}"#, "Go field order, reason always present");
}
