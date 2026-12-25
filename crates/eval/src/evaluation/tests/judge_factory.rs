//! Ports of `judge_factory_test.go` and `eval_judge_test.go`. The Go tests
//! drive the real `evaluator/provider` HTTP client against `httptest`; that
//! package is not ported, so a recording [`FakeEvaluatorFactory`] asserts the
//! resolved configuration and options the factory receives instead.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{self, CostConfig, EvaluatorConfig, ProviderConfig};
use ruagent_core::Context;
use ruagent_platform::environment::{Provider as EnvProvider, DOCKER_DESKTOP_TOKEN_ENV};
use serde_json::json;

use super::support::*;
use crate::evaluation::judge_evaluator::RELEVANCE_EVALUATOR_INSTRUCTIONS;
use crate::evaluation::judge_factory::create_judge;
use crate::evaluation::*;

fn base_rc(factory: Arc<FakeEvaluatorFactory>) -> RuntimeConfig {
    RuntimeConfig {
        env_provider: Some(map_env(&[("OPENAI_API_KEY", "test")])),
        provider_registry: Some(fake_registry(&["openai"], Arc::default())),
        evaluator_factory: Some(factory),
        ..Default::default()
    }
}

fn judge_cfg(kind: &str, model: &str) -> Config {
    Config {
        judge_type: kind.into(),
        judge_model: model.into(),
        concurrency: 3,
        ..Default::default()
    }
}

#[tokio::test]
async fn test_create_judge_selects_backend() {
    let rc = base_rc(FakeEvaluatorFactory::new(0.9));
    for (name, kind, model, want_err, evaluator, empty) in [
        ("default LLM", "", "openai/gpt-5", "", false, false),
        ("explicit LLM", "llm", "openai/gpt-5", "", false, false),
        ("evaluator", "evaluator", "typesafe/jev-latest", "", true, false),
        ("empty LLM", "llm", "", "", false, true),
        ("empty evaluator", "evaluator", "", "", false, true),
        ("unknown type", "typo", "typesafe/jev-latest", "invalid judge type", false, false),
        ("bad LLM ref", "llm", "invalid", "invalid judge model format", false, false),
        ("bad evaluator ref", "evaluator", "missing", "expected 'provider/model' or a named evaluator", false, false),
        ("openai evaluator", "evaluator", "openai/gpt-6-luna", "", true, false),
        ("google evaluator", "evaluator", "google/gemini-decision-1", "", true, false),
        ("unsupported evaluator", "evaluator", "anthropic/claude", "unsupported evaluator provider", false, false),
    ] {
        let res = create_judge(&Context::background(), &judge_cfg(kind, model), &rc, None).await;
        if !want_err.is_empty() {
            let err = res.err().unwrap_or_else(|| panic!("{name}: expected error"));
            assert!(err.to_string().contains(want_err), "{name}: {err}");
            continue;
        }
        let judge = res.unwrap();
        if empty {
            assert!(judge.is_none(), "{name}");
            continue;
        }
        let judge = judge.unwrap();
        assert_eq!(judge.concurrency(), 3, "{name}");
        assert_eq!(judge.backend_kind(), if evaluator { "evaluator" } else { "llm" }, "{name}");
    }
}

#[tokio::test]
async fn test_create_evaluator_judge_configuration() {
    for mode in ["agent provider", "global provider", "named evaluator"] {
        let server = "http://judge.test";
        let (instructions, path) = if mode == "named evaluator" {
            ("Does transcript satisfy criterion?", "/development/predict")
        } else {
            (RELEVANCE_EVALUATOR_INSTRUCTIONS, "")
        };
        let connection = ProviderConfig {
            provider: "typesafe".into(),
            base_url: server.into(),
            token_key: "JUDGE_KEY".into(),
            ..Default::default()
        };
        let factory = FakeEvaluatorFactory::new(0.9);
        let mut rc = RuntimeConfig {
            providers: [("assessments".to_string(), connection.clone())].into(),
            env_provider: Some(map_env(&[("JUDGE_KEY", "secret")])),
            evaluator_factory: Some(factory.clone()),
            ..Default::default()
        };
        let mut agent = latest::Config::default();
        let mut model = "assessments/english";
        if mode != "global provider" {
            agent.providers = [("assessments".to_string(), connection.clone())].into();
            rc.providers.insert(
                "assessments".into(),
                ProviderConfig { provider: "typesafe".into(), base_url: "http://wrong.invalid".into(), token_key: "WRONG".into(), ..Default::default() },
            );
        }
        if mode == "named evaluator" {
            model = "relevance";
            agent.evaluators = [(
                "relevance".to_string(),
                EvaluatorConfig {
                    provider: "assessments".into(),
                    model: "english".into(),
                    r#type: "boolean".into(),
                    instructions: instructions.into(),
                    endpoint: format!("{server}{path}"),
                    cost: Some(CostConfig::default()),
                    ..Default::default()
                },
            )]
            .into();
        }
        let judge = create_judge(&Context::background(), &judge_cfg(JUDGE_TYPE_EVALUATOR, model), &rc, Some(&agent))
            .await
            .unwrap()
            .unwrap();
        judge.validate(&Context::background()).await.unwrap();

        let (resolved, _) = factory.seen.lock().unwrap()[0].clone();
        assert_eq!(resolved.provider, "typesafe", "{mode}");
        assert_eq!(resolved.model, "english", "{mode}");
        assert_eq!(resolved.base_url, server, "{mode}: agent definitions win over user defaults");
        assert_eq!(resolved.token_key, "JUDGE_KEY", "{mode}");
        assert_eq!(resolved.instructions, instructions, "{mode}");
        assert_eq!(resolved.r#type, "boolean");
        if mode == "named evaluator" {
            assert_eq!(resolved.endpoint, format!("{server}{path}"));
        }
        assert_eq!(
            factory.calls.lock().unwrap()[0],
            json!({"transcript": "The sky is blue.", "criterion": "The response mentions a color."})
        );
        if mode == "global provider" {
            assert!(agent.providers.is_empty(), "factory must not mutate agent config");
        }
    }
}

#[tokio::test]
async fn test_create_judge_rejects_non_boolean_evaluator() {
    for kind in ["choice", "score"] {
        let agent = agent_config(&[("relevance", EvaluatorConfig { r#type: kind.into(), ..Default::default() })], &[]);

        let err = create_judge(&Context::background(), &judge_cfg(JUDGE_TYPE_EVALUATOR, "relevance"), &RuntimeConfig::default(), Some(&agent))
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("must use type boolean"), "{err}");
    }
}

#[tokio::test]
async fn test_evaluator_judge_gateway() {
    for backend in ["typesafe", "openai"] {
        for named in [false, true] {
            let model = if backend == "openai" { "gpt-6-luna" } else { "jev-latest" };
            let mut reference = format!("{backend}/{model}");
            let mut agent = latest::Config::default();
            if named {
                reference = "relevance".into();
                agent.providers = [("corp".to_string(), ProviderConfig { provider: backend.into(), token_key: "UNNEEDED_KEY".into(), ..Default::default() })].into();
                agent.evaluators = [(
                    "relevance".to_string(),
                    EvaluatorConfig {
                        provider: "corp".into(),
                        model: model.into(),
                        r#type: "boolean".into(),
                        instructions: RELEVANCE_EVALUATOR_INSTRUCTIONS.into(),
                        ..Default::default()
                    },
                )]
                .into();
            }
            let factory = FakeEvaluatorFactory::new(1.0);
            let rc = RuntimeConfig {
                models_gateway: "http://gateway.test".into(),
                encrypted_config: "encrypted".into(),
                env_provider: Some(map_env(&[(DOCKER_DESKTOP_TOKEN_ENV, "docker-token")])),
                evaluator_factory: Some(factory.clone()),
                ..Default::default()
            };
            let judge = create_judge(&Context::background(), &judge_cfg(JUDGE_TYPE_EVALUATOR, &reference), &rc, Some(&agent))
                .await
                .unwrap()
                .unwrap();
            judge.validate(&Context::background()).await.unwrap();
            let (resolved, opts) = factory.seen.lock().unwrap()[0].clone();
            assert_eq!(resolved.provider, backend, "{backend} named={named}");
            assert_eq!(resolved.model, model);
            assert_eq!(
                opts,
                EvaluatorOptions { gateway: "http://gateway.test".into(), encrypted_config: "encrypted".into() }
            );
        }
    }
}

#[tokio::test]
async fn evaluator_judge_without_factory_errors() {
    let err = create_judge(&Context::background(), &judge_cfg(JUDGE_TYPE_EVALUATOR, "typesafe/jev"), &RuntimeConfig::default(), None)
        .await
        .err()
        .unwrap();
    assert!(err.to_string().starts_with("creating evaluator judge: "), "{err}");
}

/// Agent YAML with a named `relevance` evaluator, as in `eval_judge_test.go`.
const JUDGE_AGENT: &str = "agents:\n  root:\n    model: openai/gpt-4o\nevaluators:\n  relevance:\n    provider: typesafe\n    model: test\n    type: boolean\n    instructions: Does transcript satisfy criterion?\n    endpoint: http://judge.test/judge\n";

#[tokio::test]
async fn test_evaluate_with_evaluator_judge() {
    for (name, criteria, probability, want_err, want_calls) in [
        ("relevance", r#""relevance":["says hello"]"#, 0.9, "", 2),
        ("unused judge", r#""assertions":[{"name":"says hello","type":"contains","value":"hello"}]"#, 0.9, "", 0),
        ("malformed answer", r#""relevance":["says hello"]"#, 2.0, "judge model validation failed", 1),
        ("negative validation", r#""relevance":["says hello"]"#, 0.1, "expected the test criterion to pass", 1),
    ] {
        let dir = temp_dir_with(&[
            ("agent.yaml", JUDGE_AGENT),
            ("evals/session.json", &format!(r#"{{"evals":{{{criteria}}}}}"#)),
        ]);
        let fake = FakeRunner::new(|cmd| {
            Ok(if cmd.args[0] == "run" {
                ok(r#"{"type":"agent_choice","content":"hello"}"#)
            } else {
                ok("img")
            })
        });
        let factory = FakeEvaluatorFactory::new(probability);
        let rc = RuntimeConfig {
            env_provider: Some(map_env(&[("TYPESAFE_API_KEY", "secret")])),
            evaluator_factory: Some(factory.clone()),
            command_runner: Some(fake.arc()),
            ..Default::default()
        };
        let (run, err) = evaluate(
            &Context::background(),
            Buf::new().shared(),
            Buf::new().shared(),
            false,
            "test",
            &rc,
            Config {
                agent_filename: path_str(&dir.path().join("agent.yaml")),
                evals_dir: path_str(&dir.path().join("evals")),
                judge_type: JUDGE_TYPE_EVALUATOR.into(),
                judge_model: "relevance".into(),
                concurrency: 1,
                container_runtime: "runtime".into(),
                ..Default::default()
            },
        )
        .await;
        let calls = factory.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), want_calls, "{name}");
        if !want_err.is_empty() {
            let err = err.unwrap_err().to_string();
            assert!(err.contains(want_err), "{name}: {err}");
            assert!(fake.calls().is_empty(), "{name}: judge validation must fail before container work");
            continue;
        }
        err.unwrap();
        let run = run.unwrap();
        assert_eq!(run.results.len(), 1);
        assert_eq!(run.summary.failed_evals, 0, "{name}: {:?}", run.results[0].error);
        if want_calls != 0 {
            assert!(calls[1]["transcript"].as_str().unwrap().contains("hello"));
            assert_eq!(calls[1]["criterion"], "says hello");
            assert!((run.results[0].relevance_passed - 1.0).abs() < 1e-9);
            assert!((run.results[0].relevance_results[0].probability.unwrap() - 0.9).abs() < 1e-9);
        }
    }
}

struct MissingKeyFactory;

#[async_trait]
impl EvaluatorFactory for MissingKeyFactory {
    async fn new_evaluator(
        &self,
        _: &Context,
        _: &EvaluatorConfig,
        _: Arc<dyn EnvProvider>,
        _: &EvaluatorOptions,
    ) -> crate::evaluation::Result<Arc<dyn Evaluator>> {
        Ok(Arc::new(FnEvaluator(|_: &Context, _| Err(Error::msg("evaluator API key is missing")))))
    }
}

/// Go `TestEvaluatorJudgeExampleRequiresJudge`, adapted: inline agent and
/// eval files replace `examples/eval/*`, and the missing-key failure comes
/// from a fake factory instead of `evaluator/provider`.
#[tokio::test]
async fn test_evaluator_judge_example_requires_judge() {
    for (agent, model) in [(JUDGE_AGENT.replace("relevance:", "relevance_judge:"), "relevance_judge"), ("agents:\n  root:\n    model: openai/gpt-4o\n".to_string(), "typesafe/jev-latest")] {
        let dir = temp_dir_with(&[("agent.yaml", &agent), ("judge-evals/case.json", r#"{"evals":{"relevance":["is helpful"]}}"#)]);
        let fake = agent_choice_runner("ok");
        let out = Buf::new();
        let rc = RuntimeConfig {
            env_provider: Some(map_env(&[])),
            evaluator_factory: Some(Arc::new(MissingKeyFactory)),
            command_runner: Some(fake.arc()),
            ..Default::default()
        };
        let (run, err) = evaluate(
            &Context::background(),
            Buf::new().shared(),
            out.shared(),
            false,
            "example",
            &rc,
            Config {
                agent_filename: path_str(&dir.path().join("agent.yaml")),
                evals_dir: path_str(&dir.path().join("judge-evals")),
                judge_type: JUDGE_TYPE_EVALUATOR.into(),
                judge_model: model.into(),
                concurrency: 1,
                ..Default::default()
            },
        )
        .await;
        let err = err.unwrap_err().to_string();
        assert!(err.contains("judge model validation failed"), "{err}");
        assert!(err.contains("evaluator API key is missing"), "{err}");
        assert!(run.is_some());
        assert!(out.text().contains("Validating judge model"));
        assert!(!out.text().contains("Pre-building"));
    }
}

struct EncryptedSource(&'static str);

#[async_trait]
impl AgentSource for EncryptedSource {
    fn name(&self) -> String {
        "agent.yaml".into()
    }
    fn parent_dir(&self) -> String {
        ".".into()
    }
    async fn read(&self, _: &Context) -> crate::evaluation::Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn encrypted_config(&self) -> String {
        self.0.into()
    }
}

#[test]
fn test_judge_source_encrypted_config() {
    for explicit in ["", "explicit"] {
        let rc = RuntimeConfig {
            encrypted_config: explicit.into(),
            ..Default::default()
        };
        let runner = Runner::new(Some(Arc::new(EncryptedSource("discovered"))), Some(&rc), Config::default());
        let want = if explicit.is_empty() { "discovered" } else { explicit };
        assert_eq!(runner.run_config().encrypted_config, want);
        assert_eq!(rc.encrypted_config, explicit, "discovery must not mutate caller config");
    }
}

#[test]
fn merge_global_providers_keeps_agent_definitions() {
    let mut agent: BTreeMap<String, ProviderConfig> = [("a".to_string(), ProviderConfig { base_url: "agent".into(), ..Default::default() })].into();
    let global: BTreeMap<String, ProviderConfig> = [
        ("a".to_string(), ProviderConfig { base_url: "global".into(), ..Default::default() }),
        ("b".to_string(), ProviderConfig { base_url: "global-b".into(), ..Default::default() }),
    ]
    .into();
    crate::evaluation::runtime_config::merge_global_providers(&mut agent, &global);
    assert_eq!(agent["a"].base_url, "agent");
    assert_eq!(agent["b"].base_url, "global-b");
}
