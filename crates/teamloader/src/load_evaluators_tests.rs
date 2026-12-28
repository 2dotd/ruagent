//! Ports of the Go evaluator teamloader tests (teamloader):
//!
//! | Go test (evaluators_test.go) | Rust test |
//! |---|---|
//! | `TestLoadEvaluatorsIntegration` (:61) | [`load_evaluators_integration`] |
//! | `TestLoadEvaluatorsStrictBeforeCredentials` (:182) | [`load_evaluators_strict_before_credentials`] |
//! | `TestLoadBindsEmptyEvaluatorScope` (:223) | [`load_binds_empty_evaluator_scope`] |
//! | `TestLoadEvaluatorsInheritedHooksPreflight` (:249) | [`load_evaluators_inherited_hooks_preflight`] |
//! | `TestLoadIgnoresUnusedGlobalProviderAuth` (:280) | [`load_ignores_unused_global_provider_auth`] |
//! | `TestLoadValidatesInheritedHooks` (:295) | [`load_validates_inherited_hooks`] |
//! | `TestLoadLayaEvaluatorExample` (:309) | [`load_laya_evaluator_example`] |
//! | `TestLoadEvaluatorsThroughGateway` (:359) | [`load_evaluators_through_gateway`] |
//! | `TestImportedEvaluatorGatewayScope` (:406) | [`imported_evaluator_gateway_scope`] |
//! | `TestEvaluatorPreflightEffectiveOptions` (:450) | [`evaluator_preflight_effective_options`] |
//!
//! `TestLoadRoutedImportKeepsItsOwnEvaluatorBindings`
//! (routing_evaluators_test.go) is ported next to the other two routing
//! ports in `load_external_tests.rs`.
//!
//! Deviations from the Go tests:
//! - Go asserts inside the `httptest` handler while the request is in
//!   flight; wiremock has no handler hook, so request assertions run
//!   against `received_requests()` after the fact.
//! - Go's `userAgentTransport` stamps `X-Cagent-Session-Id`; the Rust
//!   httpclient port does not, so the gateway tests assert the session
//!   indirectly (the same deviation the model-level gateway tests
//!   document).
//! - Go's `assert.JSONEq` is order-insensitive; the workspace enables
//!   serde_json's `preserve_order`, so the [`json_eq`] helper normalizes
//!   object key order before comparing.
//! - Go's `TestEvaluatorHookImportedAgentScope` lives in the runtime
//!   crate: its tool-call firing half needs `processToolCalls`
//!   (qw-g1). The teamloader-side scope bindings it also asserts are
//!   covered by [`load_binds_empty_evaluator_scope`] and
//!   [`imported_evaluator_gateway_scope`].

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::{
    AuthConfig, EvaluatorPolicy, HookDefinition, HookDefinitions, HookMatcherConfig,
    HookMatcherConfigs, HooksConfig, ProviderConfig,
};
use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::requirements::Feature;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_model::provider::options;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::{
    MapEnvProvider, NoEnvProvider, Provider, DOCKER_DESKTOP_TOKEN_ENV,
};
use ruagent_platform::httpclient::context_with_session_id;
use ruagent_tools::builtin::filesystem::FilesystemToolSet;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::loader::SourceResolver;
use crate::registry::{new_toolset_registry, ToolsetCreator};
use crate::testutil::shell_creator;

use super::*;

/// Go `evaluatorTeamYAML` (evaluators_test.go:26): one referenced choice
/// evaluator and one unreferenced boolean evaluator sharing a provider.
const EVALUATOR_TEAM_YAML: &str = r#"
evaluators:
  safety:
    provider: risk_api
    model: jev
    type: choice
    instructions: Classify the proposed tool call.
    choices:
      safe: Safe to proceed
      unsafe: Do not proceed
  unused:
    provider: risk_api
    model: jev
    type: boolean
    instructions: Is the state safe?
    token_key: UNUSED_EVALUATOR_KEY
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    hooks:
      tool_guard:
        - matcher: shell
          hooks:
            - type: evaluator
              evaluator: safety
              evaluator_policy:
                decisions:
                  safe: allow
                  unsafe: deny
                min_probability: 0.9
                fallback: ask
"#;

/// A hermetic runtime config: temp working dir plus a map-backed env
/// provider override (Go's `EnvProviderForTests`).
fn base_rc(vars: &[(&str, &str)]) -> (RuntimeConfig, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut rc = RuntimeConfig::default();
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    rc.env_provider_override =
        Some(Arc::new(MapEnvProvider::new(vars.iter().copied())) as Arc<dyn Provider>);
    (rc, dir)
}

async fn load_yaml(
    rc: &RuntimeConfig,
    yaml: &str,
    opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    let source = new_bytes_source("evaluators.yaml", yaml);
    load_with_config(&Context::background(), &source, rc, opts).await
}

fn opts() -> LoadOptions {
    LoadOptions::new().with_provider_registry(Some(new_default_registry()))
}

/// Go's `evaluatorCredentialProbe`: counts every environment lookup.
#[derive(Default)]
struct CountingEnv {
    calls: AtomicI64,
}

#[async_trait]
impl Provider for CountingEnv {
    async fn get(&self, _ctx: &Context, _name: &str) -> Option<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        None
    }
}

/// Go's `assert.JSONEq` is order-insensitive; the workspace enables
/// serde_json's `preserve_order`, so object keys are sorted recursively
/// before comparing.
fn json_eq(actual: &Value, expected: &Value) {
    let mut a = actual.clone();
    let mut b = expected.clone();
    sort_keys(&mut a);
    sort_keys(&mut b);
    assert_eq!(a, b, "JSON payloads differ");
}

fn sort_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            *map = entries.into_iter().collect();
            for (_, v) in map.iter_mut() {
                sort_keys(v);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(sort_keys),
        _ => {}
    }
}

/// Go `filesystem.Creator` (the load_tests.rs port): the YAML declaration
/// plus the runtime config's working dir build the set.
fn filesystem_creator() -> ToolsetCreator {
    Arc::new(|_ctx, toolset, _parent_dir, run_config, _agent_name| {
        let toolset = toolset.clone();
        let working_dir = run_config.working_dir.clone();
        Box::pin(async move {
            match FilesystemToolSet::new_from_config(&toolset, &working_dir) {
                Ok(ts) => Ok(ts as Arc<dyn ToolSet>),
                Err(e) => Err(Error::Other(anyhow::anyhow!(e))),
            }
        })
    })
}

// ---- Go TestLoadEvaluatorsIntegration (evaluators_test.go:61) -------------

/// Go subtests "agent provider", "global provider" and "agent provider
/// overrides global": the loaded team and agents carry the built evaluator
/// clients, loading never calls the API, and each evaluation reaches the
/// configured endpoint with the configured credential.
#[tokio::test]
async fn load_evaluators_integration() {
    for source in [
        "agent provider",
        "global provider",
        "agent provider overrides global",
    ] {
        let srv = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/custom/v1/systemone"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"model":"jev-resolved","answers":{"evaluation":{"type":"choice","choice":"safe","probabilities":{"safe":0.98,"unsafe":0.02}}},"usage":{"input_tokens":12,"output_tokens":3}}"#,
            ))
            .mount(&srv)
            .await;

        let base = format!("{}/custom", srv.uri());
        let provider = ProviderConfig {
            provider: "typesafe".into(),
            base_url: base.clone(),
            token_key: "CUSTOM_EVALUATOR_KEY".into(),
            ..Default::default()
        };
        let (mut rc, dir) = base_rc(&[
            ("OPENAI_API_KEY", "fake-chat-key"),
            ("CUSTOM_EVALUATOR_KEY", "custom-evaluator-secret"),
            ("TYPESAFE_API_KEY", "wrong-default-key"),
        ]);
        let mut data = EVALUATOR_TEAM_YAML.to_string();
        match source {
            "global provider" => {
                rc.config.providers =
                    Some(BTreeMap::from([("risk_api".to_string(), provider.clone())]));
            }
            _ => {
                data = format!(
                    "providers:\n  risk_api:\n    provider: typesafe\n    base_url: {base}\n    token_key: CUSTOM_EVALUATOR_KEY\n"
                ) + EVALUATOR_TEAM_YAML;
                if source == "agent provider overrides global" {
                    let wrong = ProviderConfig {
                        provider: "typesafe".into(),
                        base_url: format!("{}/wrong", srv.uri()),
                        token_key: "WRONG_GLOBAL_KEY".into(),
                        ..Default::default()
                    };
                    rc.config.providers = Some(BTreeMap::from([("risk_api".to_string(), wrong)]));
                }
            }
        }

        let loaded = load_yaml(&rc, &data, opts())
            .await
            .unwrap_or_else(|e| panic!("{source}: {e:#}"));
        assert!(
            srv.received_requests().await.unwrap().is_empty(),
            "{source}: loading evaluator definitions must not call the API"
        );
        assert_eq!(
            loaded.providers["risk_api"], provider,
            "{source}: the resolved provider definition must win"
        );

        let team = loaded.team.as_ref().expect("team");
        let client = team.evaluator("safety").expect("safety");
        let unused = team
            .evaluator("unused")
            .expect("all definitions must be built, including unreferenced evaluators");
        assert!(!Arc::ptr_eq(&client, &unused), "{source}: distinct clients");
        assert!(team.evaluator("missing").is_none(), "{source}");

        let root = team.agent("root").unwrap();
        assert!(root.has_evaluator_scope(), "{source}");
        let scoped = root.evaluator("safety").expect("scoped");
        assert!(Arc::ptr_eq(&client, &scoped), "{source}: same client");
        let hooks = root.hooks().expect("hooks");
        assert_eq!(hooks.tool_guard.0.len(), 1);
        let matcher = &hooks.tool_guard.0[0];
        assert_eq!(matcher.matcher, "shell");
        assert_eq!(matcher.hooks.0.len(), 1);
        let hook = &matcher.hooks.0[0];
        assert_eq!(hook.r#type, "evaluator");
        assert_eq!(hook.evaluator, "safety");
        let policy = hook.evaluator_policy.as_ref().expect("policy");
        assert_eq!(
            policy.decisions,
            BTreeMap::from([
                ("safe".to_string(), "allow".to_string()),
                ("unsafe".to_string(), "deny".to_string()),
            ])
        );
        assert!((policy.min_probability - 0.9).abs() < 1e-9);
        assert_eq!(policy.fallback, "ask");

        for _ in 0..2 {
            let reused = team.evaluator(&hook.evaluator).expect("reused");
            assert!(Arc::ptr_eq(&client, &reused));
            let result = reused
                .evaluate(
                    &Context::background(),
                    json!({"tool_name": "shell", "tool_input": {"cmd": "git status"}}),
                )
                .await
                .expect("evaluate");
            assert_eq!(result.r#type, "choice");
            assert_eq!(result.choice, "safe");
            assert_eq!(result.model, "jev-resolved");
            assert_eq!(
                result.probabilities,
                BTreeMap::from([("safe".to_string(), 0.98), ("unsafe".to_string(), 0.02),])
            );
            assert_eq!(result.usage.input_tokens, 12);
            assert_eq!(result.usage.output_tokens, 3);
        }

        // Go asserts these inside the handler; wiremock exposes them after
        // the fact.
        let requests = srv.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2, "{source}: one request per evaluation");
        for req in &requests {
            assert_eq!(
                req.headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap()),
                Some("Bearer custom-evaluator-secret"),
                "{source}"
            );
            assert_eq!(
                req.headers.get("content-type").map(|v| v.to_str().unwrap()),
                Some("application/json"),
                "{source}"
            );
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            json_eq(
                &body,
                &json!({
                    "model": "jev",
                    "state": {"tool_name": "shell", "tool_input": {"cmd": "git status"}},
                    "questions": {"evaluation": {
                        "type": "choice",
                        "instructions": "Classify the proposed tool call.",
                        "criteria": {"safe": "Safe to proceed", "unsafe": "Do not proceed"}
                    }}
                }),
            );
        }
        drop(dir);
    }
}

// ---- Go TestLoadEvaluatorsStrictBeforeCredentials (evaluators_test.go:182) -

/// Strict-mode gating: each feature alone rejects the other capability
/// before any credential access; enabling both reaches the credential
/// preflight, which reports the referenced evaluator's key and the chat key
/// but never the unreferenced evaluator's.
#[tokio::test]
async fn load_evaluators_strict_before_credentials() {
    struct Case {
        name: &'static str,
        features: Vec<Feature>,
        missing: Option<&'static str>,
    }
    let cases = [
        Case {
            name: "hooks alone do not enable evaluators",
            features: vec![Feature::Hooks],
            missing: Some(r#"feature "evaluators" at evaluators.safety"#),
        },
        Case {
            name: "evaluators alone do not enable hooks",
            features: vec![Feature::Evaluators],
            missing: Some(r#"feature "hooks" at agents.root.hooks"#),
        },
        Case {
            name: "both capabilities reach credential preflight",
            features: vec![Feature::Hooks, Feature::Evaluators],
            missing: None,
        },
    ];
    for case in cases {
        let env = Arc::new(CountingEnv::default());
        let mut rc = RuntimeConfig::default();
        rc.config.providers = Some(BTreeMap::from([(
            "risk_api".to_string(),
            ProviderConfig {
                provider: "typesafe".into(),
                token_key: "CUSTOM_EVALUATOR_KEY".into(),
                ..Default::default()
            },
        )]));
        rc.env_provider_override = Some(env.clone() as Arc<dyn Provider>);
        let load_opts = LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_strict(case.features.iter().copied());
        let err = load_yaml(&rc, EVALUATOR_TEAM_YAML, load_opts)
            .await
            .err()
            .unwrap_or_else(|| panic!("{}: load must fail", case.name));
        let msg = format!("{err:#}");
        match case.missing {
            Some(m) => {
                assert!(msg.contains(m), "{}: {msg}", case.name);
                assert_eq!(
                    env.calls.load(Ordering::SeqCst),
                    0,
                    "unsupported capabilities must fail before any credential access"
                );
            }
            None => {
                assert!(msg.contains("CUSTOM_EVALUATOR_KEY"), "{msg}");
                assert!(msg.contains("OPENAI_API_KEY"), "{msg}");
                assert!(
                    !msg.contains("UNUSED_EVALUATOR_KEY"),
                    "unreferenced evaluators must not require credentials: {msg}"
                );
                assert!(
                    env.calls.load(Ordering::SeqCst) > 0,
                    "credential preflight must query the environment"
                );
            }
        }
    }
}

// ---- Go TestLoadBindsEmptyEvaluatorScope (evaluators_test.go:223) ----------

/// Every loaded agent gets a bound (non-nil, here empty) evaluator scope,
/// even for imported agents, so the runtime hook lookup never falls back to
/// the team's map.
#[tokio::test]
async fn load_binds_empty_evaluator_scope() {
    const AGENT_YAML: &str = "agents:
  root:
    model: openai/gpt-4o
    instruction: test
";
    let parent_yaml = format!("{AGENT_YAML}    sub_agents: [child:example/helper]\n");
    let resolver: SourceResolver = Arc::new(|r: &str, _env| {
        assert_eq!(r, "example/helper");
        Ok(new_bytes_source("child.yaml", AGENT_YAML))
    });
    let (rc, dir) = base_rc(&[("OPENAI_API_KEY", "fake-chat-key")]);
    let load_opts = opts().with_source_resolver(resolver);
    let loaded = load_yaml(&rc, &parent_yaml, load_opts).await.expect("load");
    let team = loaded.team.expect("team");
    for name in ["root", "child"] {
        let a = team.agent(name).unwrap();
        assert!(
            a.has_evaluator_scope(),
            "loaded agents must not inherit team-level evaluators"
        );
        assert!(a.evaluator("safety").is_none());
    }
    drop(dir);
}

// ---- Go TestLoadEvaluatorsInheritedHooksPreflight (evaluators_test.go:249) -

/// Global (drop-in/settings) hooks merged into an agent participate in
/// evaluator validation and the credential preflight like inline hooks.
#[tokio::test]
async fn load_evaluators_inherited_hooks_preflight() {
    const MANIFEST: &str = "
evaluators:
  risk:
    provider: typesafe
    model: jev-latest
    type: boolean
    instructions: Assess risk.
agents:
  root:
    model: openai/gpt-4o
";
    for (reference, want) in [
        ("risk", "TYPESAFE_API_KEY"),
        ("missing", "unknown evaluator"),
    ] {
        let (mut rc, dir) = base_rc(&[("OPENAI_API_KEY", "test")]);
        rc.config.global_hooks = Some(HooksConfig {
            tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
                hooks: HookDefinitions(vec![HookDefinition {
                    r#type: "evaluator".into(),
                    evaluator: reference.into(),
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
        });
        let err = load_yaml(&rc, MANIFEST, opts())
            .await
            .err()
            .unwrap_or_else(|| panic!("inherited hook {reference:?}: load must fail"));
        let msg = format!("{err:#}");
        assert!(msg.contains(want), "inherited hook {reference:?}: {msg}");
        drop(dir);
    }
}

// ---- Go TestLoadIgnoresUnusedGlobalProviderAuth (evaluators_test.go:280) ---

/// A runtime-level provider no model or evaluator references — even with an
/// invalid auth scheme — never contributes credential requirements.
#[tokio::test]
async fn load_ignores_unused_global_provider_auth() {
    let (mut rc, dir) = base_rc(&[("OPENAI_API_KEY", "test")]);
    rc.config.providers = Some(BTreeMap::from([(
        "unused".to_string(),
        ProviderConfig {
            provider: "anthropic".into(),
            auth: Some(AuthConfig {
                r#type: "typo".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    )]));
    let loaded = load_yaml(&rc, "agents:\n  root:\n    model: openai/gpt-4o\n", opts()).await;
    assert!(loaded.is_ok(), "{:?}", loaded.err());
    drop(dir);
}

// ---- Go TestLoadValidatesInheritedHooks (evaluators_test.go:295) -----------

/// Inherited hooks are validated like inline ones: an invalid matcher
/// rejects the load.
#[tokio::test]
async fn load_validates_inherited_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let mut rc = RuntimeConfig::default();
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    rc.env_provider_override = Some(Arc::new(NoEnvProvider::new()) as Arc<dyn Provider>);
    rc.config.global_hooks = Some(HooksConfig {
        tool_guard: HookMatcherConfigs(vec![HookMatcherConfig {
            matcher: "[".into(),
            hooks: HookDefinitions(vec![HookDefinition {
                r#type: "command".into(),
                command: "echo test".into(),
                ..Default::default()
            }]),
            ..Default::default()
        }]),
        ..Default::default()
    });
    let err = load_yaml(&rc, "agents:\n  root:\n    model: openai/gpt-4o\n", opts())
        .await
        .err()
        .expect("an invalid inherited matcher must reject the load");
    assert!(format!("{err:#}").contains("invalid matcher"), "{err:#}");
    drop(dir);
}

// ---- Go TestLoadLayaEvaluatorExample (evaluators_test.go:309) --------------

/// The shipped Laya example loads and evaluates against a stand-in Baseten
/// endpoint: strict hooks+evaluators, real shell/filesystem toolset
/// creators, and the example's own credential wiring.
#[tokio::test]
async fn load_laya_evaluator_example() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/development/predict"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"model":"laya-rl-agent","answers":{"evaluation":{"type":"choice","choice":"read_only","probabilities":{"read_only":0.98,"risky":0.01,"unknown":0.01}}},"usage":{"input_tokens":45,"output_tokens":0},"routing":{"model":"english"}}"#,
        ))
        .mount(&srv)
        .await;

    let data = include_str!("../testdata/evaluators-laya.yaml")
        .replace("https://model-YOUR_MODEL_ID.api.baseten.co", &srv.uri());
    let (rc, dir) = base_rc(&[
        ("OPENAI_API_KEY", "fake-chat-key"),
        ("BASETEN_API_KEY", "test-baseten-key"),
    ]);
    let registry = new_toolset_registry(HashMap::from([
        ("shell".to_string(), shell_creator()),
        ("filesystem".to_string(), filesystem_creator()),
    ]));
    let load_opts = opts()
        .with_strict([Feature::Hooks, Feature::Evaluators])
        .with_toolset_registry(registry);
    let loaded = load_yaml(&rc, &data, load_opts)
        .await
        .expect("the example must load");
    assert!(
        srv.received_requests().await.unwrap().is_empty(),
        "loading must not call the API"
    );
    let team = loaded.team.expect("team");
    let client = team.evaluator("tool_risk").expect("tool_risk");
    let result = client
        .evaluate(
            &Context::background(),
            json!({"tool_name": "shell", "tool_input": {"cmd": "git status"}, "tool_category": "shell"}),
        )
        .await
        .expect("evaluate");
    assert_eq!(result.choice, "read_only");
    assert_eq!(result.model, "laya-rl-agent");
    assert!(result.cost.is_none());
    let requests = srv.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]
            .headers
            .get("authorization")
            .map(|v| v.to_str().unwrap()),
        Some("Bearer test-baseten-key")
    );
    drop(dir);
}

// ---- Go TestLoadEvaluatorsThroughGateway (evaluators_test.go:359) ----------

/// Both evaluator backends load and evaluate through a Docker models
/// gateway: the Desktop token authenticates, the provider header routes,
/// and the encrypted agent config rides along — no upstream evaluator or
/// chat key is needed.
#[tokio::test]
async fn load_evaluators_through_gateway() {
    for backend in ["typesafe", "openai"] {
        let srv = MockServer::start().await;
        let (response, expected_path) = if backend == "openai" {
            (
                r#"{"model":"gpt-6-luna","answers":[{"type":"choice","name":"evaluation","choice":"safe","probabilities":[{"value":"safe","probability":1},{"value":"unsafe","probability":0}]}],"usage":{"input_tokens":12,"output_tokens":0}}"#,
                "/v1/decisions",
            )
        } else {
            (
                r#"{"model":"jev","answers":{"evaluation":{"type":"choice","choice":"safe","probabilities":{"safe":1,"unsafe":0}}},"usage":{"input_tokens":12,"output_tokens":0}}"#,
                "/v1/systemone",
            )
        };
        Mock::given(method("POST"))
            .and(path(expected_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(response))
            .mount(&srv)
            .await;

        let base_url = if backend == "openai" {
            "https://api.openai.com/v1"
        } else {
            "https://api.typesafe.ai"
        };
        let (mut rc, dir) = base_rc(&[(DOCKER_DESKTOP_TOKEN_ENV, "docker-token")]);
        rc.config.models_gateway = srv.uri();
        rc.config.encrypted_config = "encrypted".into();
        rc.config.providers = Some(BTreeMap::from([(
            "risk_api".to_string(),
            ProviderConfig {
                provider: backend.into(),
                base_url: base_url.into(),
                token_key: "CUSTOM_KEY".into(),
                ..Default::default()
            },
        )]));
        let load_opts = opts().with_strict([Feature::Hooks, Feature::Evaluators]);
        let loaded = load_yaml(&rc, EVALUATOR_TEAM_YAML, load_opts)
            .await
            .unwrap_or_else(|e| {
                panic!("{backend}: no upstream evaluator or chat key is needed: {e:#}")
            });
        assert!(
            srv.received_requests().await.unwrap().is_empty(),
            "{backend}: loading must not call the API"
        );
        let team = loaded.team.expect("team");
        let client = team.evaluator("safety").expect("safety");
        let result = client
            .evaluate(
                &context_with_session_id(&Context::background(), "session"),
                json!({"tool_name": "shell"}),
            )
            .await
            .expect("evaluate");
        assert_eq!(result.choice, "safe");
        let requests = srv.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "{backend}");
        let req = &requests[0];
        assert_eq!(
            req.headers
                .get("authorization")
                .map(|v| v.to_str().unwrap()),
            Some("Bearer docker-token"),
            "{backend}"
        );
        assert_eq!(
            req.headers
                .get("x-cagent-provider")
                .map(|v| v.to_str().unwrap()),
            Some(backend),
            "{backend}"
        );
        let body = String::from_utf8_lossy(&req.body);
        assert!(
            body.contains("\"encrypted_agent_config\":\"encrypted\""),
            "{backend}: {body}"
        );
        if backend == "openai" {
            assert!(body.contains("\"input\":"), "{backend}: {body}");
        }
        drop(dir);
    }
}

// ---- Go TestImportedEvaluatorGatewayScope (evaluators_test.go:406) ---------

/// An imported agent keeps the evaluator bindings of its own source
/// configuration even through a shared gateway: the parent's `risk`
/// evaluator uses the parent's provider, the child's uses the child's.
#[tokio::test]
async fn imported_evaluator_gateway_scope() {
    let srv = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/systemone"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"model":"jev","answers":{"evaluation":{"type":"noul","noul":0}},"usage":{"input_tokens":1,"output_tokens":0}}"#,
        ))
        .mount(&srv)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/decisions"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"model":"gpt-6-luna","answers":[{"type":"predicate","name":"evaluation","probability":1}],"usage":{"input_tokens":1,"output_tokens":0}}"#,
        ))
        .mount(&srv)
        .await;

    fn manifest(provider: &str, sub_agents: &str) -> String {
        format!(
            "evaluators:\n  risk:\n    provider: {provider}\n    model: model\n    type: boolean\n    instructions: Assess risk.\nagents:\n  root:\n    model: openai/gpt-4o\n{sub_agents}"
        )
    }
    let parent_yaml = manifest("openai", "    sub_agents: [child:example/helper]\n");
    let resolver: SourceResolver =
        Arc::new(|_r: &str, _env| Ok(new_bytes_source("child.yaml", manifest("typesafe", ""))));
    let (mut rc, dir) = base_rc(&[(DOCKER_DESKTOP_TOKEN_ENV, "docker-token")]);
    rc.config.models_gateway = srv.uri();
    let load_opts = opts().with_source_resolver(resolver);
    let loaded = load_yaml(&rc, &parent_yaml, load_opts).await.expect("load");
    let team = loaded.team.expect("team");

    let root = team.agent("root").unwrap();
    let root_client = root.evaluator("risk").expect("root risk");
    let root_result = root_client
        .evaluate(&Context::background(), json!("state"))
        .await
        .expect("root evaluate");
    assert!((root_result.probability.expect("probability") - 1.0).abs() < 1e-9);

    let child = team.agent("child").unwrap();
    let child_client = child.evaluator("risk").expect("child risk");
    let child_result = child_client
        .evaluate(&Context::background(), json!("state"))
        .await
        .expect("child evaluate");
    assert!(child_result.probability.expect("probability").abs() < 1e-9);
    assert!(
        !Arc::ptr_eq(&root_client, &child_client),
        "each source configuration owns its own client"
    );
    drop(dir);
}

// ---- Go TestEvaluatorPreflightEffectiveOptions (evaluators_test.go:450) ----

/// The credential preflight sees the *effective* evaluator gateway: one
/// supplied through the runtime config's evaluator options or through load
/// options satisfies it; a runtime gateway overridden to empty by load
/// options fails preflight with the direct provider credential.
#[tokio::test]
async fn evaluator_preflight_effective_options() {
    for source in ["runtime", "model options"] {
        for use_gateway in [false, true] {
            let name = format!("{source}/gateway={use_gateway}");
            let (mut rc, dir) = base_rc(&[("OPENAI_API_KEY", "chat-key")]);
            rc.config.providers = Some(BTreeMap::from([(
                "risk_api".to_string(),
                ProviderConfig {
                    provider: "typesafe".into(),
                    token_key: "CUSTOM_KEY".into(),
                    ..Default::default()
                },
            )]));
            let gateway = if use_gateway {
                "http://localhost:7777"
            } else {
                ""
            };
            if !use_gateway {
                rc.config.models_gateway = "http://localhost:7777".into();
            }
            let mut load_opts = opts();
            if source == "runtime" {
                rc.config.evaluator_options = vec![options::with_gateway(gateway)];
            } else {
                load_opts = load_opts.with_model_options([options::with_gateway(gateway)]);
            }
            let res = load_yaml(&rc, EVALUATOR_TEAM_YAML, load_opts).await;
            if use_gateway {
                assert!(
                    res.is_ok(),
                    "{name}: effective gateway must supply evaluator credentials: {:?}",
                    res.err()
                );
            } else {
                let err = res.err().unwrap_or_else(|| {
                    panic!("{name}: direct evaluator credential must fail preflight")
                });
                let msg = format!("{err:#}");
                assert!(msg.contains("CUSTOM_KEY"), "{name}: {msg}");
            }
            drop(dir);
        }
    }
}
