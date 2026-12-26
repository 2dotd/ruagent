//! Port of docker-agent root-package (`pkg/config`) tests whose production
//! code lives in this crate or in the versioned loader:
//!
//! - `evaluators_test.go`: `TestEvaluatorCredentialsRespectModelsGateway`,
//!   `TestGoogleEvaluatorCredentialsMatchGoogleModels`,
//!   `TestGoogleEvaluatorPreflightRejectsBlankKeys` — Go's
//!   `RequiredEvaluatorEnvVars` / `CheckRequiredEnvVars` / `MergeAgentHooks`
//!   are `config::gather` / `config::hooks` here.
//! - `types_test.go`: `TestLoad_RAGStrategyLimit_OlderVersion` — a Load-level
//!   test over the frozen v15 schema (`ruagent_config::legacy::register`).
//!
//! `TestAgents_InstructionListHintsAtNewerVersion` (types_test.go) is deferred:
//! the legacy parser is key-only (documented deviation), so a v14 document with
//! an instruction list loads and joins instead of erroring with the "config
//! version 15" bump hint (see `docs/port/configload.md`).
//!
//! The two `evaluators_test.go` JSON-schema tests
//! (`TestEvaluatorHookSchemaEventRestrictions`,
//! `TestEvaluatorSchemaRejectsInvalidDefinitions`) are deferred: they need
//! `agent-schema.json` plus a JSON-schema validator (see `docs/port/config.md`).
//!
//! Integration-test view: public APIs only (ruagent-configload,
//! ruagent-config, ruagent-platform, ruagent-model, ruagent-core).

use std::collections::BTreeMap;
use std::sync::Arc;

use ruagent_config::latest::{
    self, EvaluatorPolicy, HookDefinition, HookMatcherConfig, HookMatcherConfigs, HookDefinitions,
    HooksConfig,
};
use ruagent_configload::config::{
    check_required_env_vars, load, merge_agent_hooks, new_bytes_source,
    required_evaluator_env_vars, LoadOptions,
};
use ruagent_configload::Error;
use ruagent_core::Context;
use ruagent_model::provider::options;
use ruagent_platform::environment::{DynProvider, MapEnvProvider, NoEnvProvider};

/// Go `t.Context()`.
fn ctx() -> Context {
    Context::background()
}

/// Go `environment.NewNoEnvProvider()`.
fn no_env() -> DynProvider {
    Arc::new(NoEnvProvider::new())
}

/// Go `environment.NewMapEnvProvider(pairs)`.
fn env(pairs: &[(&str, &str)]) -> DynProvider {
    Arc::new(MapEnvProvider::new(pairs.iter().copied()))
}

/// Go `mapsMerge(env, "OPENAI_API_KEY")`: the case env plus the model
/// credential, so only the evaluator key can go missing.
fn env_with_openai(pairs: &[(&str, &str)]) -> DynProvider {
    let mut all = vec![("OPENAI_API_KEY", "test")];
    all.extend_from_slice(pairs);
    env(&all)
}

/// The `MergeAgentHooks` argument of the Go evaluator tests: a tool_guard
/// hook referencing evaluator "risk" with a boolean policy.
fn risk_tool_guard() -> HooksConfig {
    HooksConfig {
        tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
            hooks: HookDefinitions(vec![HookDefinition {
                r#type: "evaluator".into(),
                evaluator: "risk".into(),
                evaluator_policy: Some(EvaluatorPolicy {
                    decisions: BTreeMap::from([("true".to_string(), "ask".to_string())]),
                    min_probability: 0.9,
                    fallback: "ask".into(),
                }),
                ..Default::default()
            }]),
            ..Default::default()
        }]),
        ..Default::default()
    }
}

/// Go `require.ErrorAs(t, err, &missing)` + field reads: the missing vars and
/// whether any of them is a model credential.
fn required_env_parts(err: Error) -> (Vec<String>, bool) {
    match err {
        Error::RequiredEnv(e) => (e.missing, e.missing_model_credentials),
        other => panic!("unexpected error: {other}"),
    }
}

/// Go `Load(ctx, NewBytesSource("config.yaml", ...), WithVersions(legacy.Register))`.
async fn load_legacy(input: &str) -> std::result::Result<latest::Config, Error> {
    let source = new_bytes_source("config.yaml", input);
    load(
        &ctx(),
        &*source,
        LoadOptions::new().with_versions(Some(ruagent_config::legacy::register)),
    )
    .await
}

/// Port of Go TestEvaluatorCredentialsRespectModelsGateway
/// (pkg/config/evaluators_test.go): an evaluator's token key is required when
/// an agent hook references it, unless the models gateway (or an explicit
/// gateway bypass) supplies the credential.
#[tokio::test]
async fn test_evaluator_credentials_respect_models_gateway() {
    let mut cfg = latest::parse(
        br#"
providers:
  corp:
    provider: typesafe
    token_key: CORP_KEY
evaluators:
  risk:
    provider: corp
    model: jev-latest
    type: boolean
    instructions: Assess risk
  unused:
    provider: typesafe
    model: jev-latest
    type: boolean
    instructions: Assess risk
    token_key: UNUSED_KEY
agents:
  root:
    model: openai/gpt-5-mini
"#,
    )
    .expect("valid config");

    // No agent hook references an evaluator yet.
    assert!(
        required_evaluator_env_vars(&ctx(), &cfg, &no_env(), &[])
            .await
            .is_empty(),
        "unreferenced evaluators require nothing"
    );

    merge_agent_hooks(&mut cfg, Some(&risk_tool_guard()));
    cfg.validate().expect("merged config validates");

    // "risk" resolves through provider corp to CORP_KEY; "unused" stays out.
    assert_eq!(
        required_evaluator_env_vars(&ctx(), &cfg, &no_env(), &[]).await,
        ["CORP_KEY"]
    );

    for gateway in ["", "https://gateway.example.com"] {
        let err = check_required_env_vars(
            &ctx(),
            &cfg,
            gateway,
            &env(&[("OPENAI_API_KEY", "test")]),
            &[],
        )
        .await;
        if gateway.is_empty() {
            let (missing, model_creds) = required_env_parts(err.expect_err("CORP_KEY missing"));
            assert_eq!(missing, ["CORP_KEY"]);
            // Evaluator credentials are not model credentials.
            assert!(!model_creds);
        } else {
            err.expect("the gateway supplies evaluator credentials");
            assert!(
                required_evaluator_env_vars(
                    &ctx(),
                    &cfg,
                    &no_env(),
                    &[options::with_gateway(gateway)]
                )
                .await
                .is_empty()
            );
        }
        check_required_env_vars(
            &ctx(),
            &cfg,
            gateway,
            &env(&[("OPENAI_API_KEY", "test"), ("CORP_KEY", "test")]),
            &[],
        )
        .await
        .expect("no missing vars");
    }

    // An explicit token key overrides the provider default.
    cfg.evaluators
        .get_mut("risk")
        .expect("risk evaluator")
        .token_key = "OVERRIDE_KEY".into();
    assert_eq!(
        required_evaluator_env_vars(&ctx(), &cfg, &no_env(), &[]).await,
        ["OVERRIDE_KEY"]
    );

    // Bypassing the gateway keeps the evaluator credential required.
    cfg.evaluators
        .get_mut("risk")
        .expect("risk evaluator")
        .bypass_models_gateway = true;
    assert_eq!(
        required_evaluator_env_vars(
            &ctx(),
            &cfg,
            &no_env(),
            &[options::with_gateway("https://gateway.example.com")]
        )
        .await,
        ["OVERRIDE_KEY"]
    );
    let err = check_required_env_vars(&ctx(), &cfg, "https://gateway.example.com", &no_env(), &[])
        .await
        .expect_err("OVERRIDE_KEY missing");
    assert!(err.to_string().contains("OVERRIDE_KEY"), "{err}");
}

/// One row of the Go table: (name, token_key, env, want).
type GoogleCase = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
    Vec<&'static str>,
);

/// Port of Go TestGoogleEvaluatorCredentialsMatchGoogleModels
/// (pkg/config/evaluators_test.go): the google evaluator honors the
/// GOOGLE_API_KEY / GEMINI_API_KEY fallback chain, and the gateway always
/// supplies the credential.
#[tokio::test]
async fn test_google_evaluator_credentials_match_google_models() {
    // (name, token_key, env, want)
    let cases: Vec<GoogleCase> = vec![
        ("nothing set", "", vec![], vec!["GOOGLE_API_KEY"]),
        (
            "google key",
            "",
            vec![("GOOGLE_API_KEY", "x")],
            vec!["GOOGLE_API_KEY"],
        ),
        (
            "gemini key",
            "",
            vec![("GEMINI_API_KEY", "x")],
            vec!["GEMINI_API_KEY"],
        ),
        (
            "blank google falls back to gemini",
            "",
            vec![("GOOGLE_API_KEY", " "), ("GEMINI_API_KEY", "x")],
            vec!["GEMINI_API_KEY"],
        ),
        (
            "explicit gemini key",
            "GEMINI_API_KEY",
            vec![("GOOGLE_API_KEY", "x")],
            vec!["GEMINI_API_KEY"],
        ),
        (
            "explicit google key accepts gemini",
            "GOOGLE_API_KEY",
            vec![("GEMINI_API_KEY", "x")],
            vec!["GEMINI_API_KEY"],
        ),
    ];
    for (name, token_key, case_env, want) in &cases {
        let mut src = String::from(
            "evaluators:\n  risk:\n    provider: google\n    model: gemini-decision-1\n    type: boolean\n    instructions: Assess risk\n",
        );
        if !token_key.is_empty() {
            src.push_str(&format!("    token_key: {token_key}\n"));
        }
        src.push_str("agents:\n  root:\n    model: openai/gpt-5-mini\n");
        let mut cfg = latest::parse(src.as_bytes()).unwrap_or_else(|e| panic!("{name}: {e}"));
        merge_agent_hooks(&mut cfg, Some(&risk_tool_guard()));
        cfg.validate().unwrap_or_else(|e| panic!("{name}: {e}"));

        let case_provider = env(case_env);
        assert_eq!(
            required_evaluator_env_vars(&ctx(), &cfg, &case_provider, &[]).await,
            *want,
            "{name}"
        );
        assert!(
            required_evaluator_env_vars(
                &ctx(),
                &cfg,
                &case_provider,
                &[options::with_gateway("https://gateway.example.com")]
            )
            .await
            .is_empty(),
            "{name}: the gateway supplies the evaluator"
        );

        let result =
            check_required_env_vars(&ctx(), &cfg, "", &env_with_openai(case_env), &[]).await;
        if case_env.is_empty() {
            let (missing, _) = required_env_parts(result.expect_err(name));
            assert_eq!(missing, ["GOOGLE_API_KEY"], "{name}");
        } else if *token_key == "GEMINI_API_KEY" {
            let err = result.expect_err(name);
            assert!(err.to_string().contains("GEMINI_API_KEY"), "{name}: {err}");
        } else {
            result.unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}

/// Port of Go TestGoogleEvaluatorPreflightRejectsBlankKeys
/// (pkg/config/evaluators_test.go): whitespace-only google/gemini keys fail
/// the preflight and are still reported as GOOGLE_API_KEY.
#[tokio::test]
async fn test_google_evaluator_preflight_rejects_blank_keys() {
    let mut cfg = latest::parse(
        br#"
evaluators:
  risk:
    provider: google
    model: gemini-decision-1
    type: boolean
    instructions: Assess risk
agents:
  root:
    model: openai/gpt-5-mini
"#,
    )
    .expect("valid config");
    merge_agent_hooks(&mut cfg, Some(&risk_tool_guard()));
    cfg.validate().expect("merged config validates");

    for pairs in [
        vec![("GOOGLE_API_KEY", " ")],
        vec![("GOOGLE_API_KEY", " "), ("GEMINI_API_KEY", "\t")],
    ] {
        let err = check_required_env_vars(&ctx(), &cfg, "", &env_with_openai(&pairs), &[])
            .await
            .expect_err("blank keys rejected");
        let (missing, _) = required_env_parts(err);
        assert_eq!(missing, ["GOOGLE_API_KEY"], "{pairs:?}");
    }
}

/// Port of Go TestLoad_RAGStrategyLimit_OlderVersion
/// (pkg/config/types_test.go): through the frozen v15 schema `limit` is a
/// known field, so it is extracted and must not leak into the strategy
/// params; a non-positive limit is rejected with the parse message.
#[tokio::test]
async fn test_load_rag_strategy_limit_older_version() {
    let max_limit = i64::MAX.to_string();
    for (name, limit, want_err) in [
        (
            "zero",
            "0",
            Some("limit must be an integer of at least 1, got 0"),
        ),
        ("maximum limit", max_limit.as_str(), None),
    ] {
        let input = format!(
            "version: \"15\"\n\
             agents:\n  root:\n    model: openai/gpt-4o\n    toolsets:\n      - type: rag\n        rag_config:\n          docs: [./docs]\n          strategies:\n            - type: bm25\n              limit: {limit}\n"
        );
        let result = load_legacy(&input).await;
        if let Some(want) = want_err {
            let err = result.expect_err(name);
            assert!(err.to_string().contains(want), "{name}: {err} lacks {want:?}");
            continue;
        }
        let cfg = result.unwrap_or_else(|e| panic!("{name}: {e}"));
        let agent = cfg.agents.iter().next().expect("root agent");
        let toolset = agent.toolsets.first().expect("rag toolset");
        let rag = toolset.rag_config.as_ref().expect("rag_config");
        let strategy = rag.strategies.first().expect("bm25 strategy");
        assert_eq!(strategy.limit, i64::MAX, "{name}");
        assert!(
            !strategy.params.contains_key("limit"),
            "{name}: limit leaked into params"
        );
    }
}

