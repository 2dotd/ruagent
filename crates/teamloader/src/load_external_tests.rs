//! Ports of the Go external-agent tests (teamloader):
//!
//! | Go test | Rust test |
//! |---|---|
//! | `TestLoadExternalAgent_InheritsLoaderOptions` (strict_test.go:139) | [`external_agent_without_toon_feature_is_rejected_like_the_parent`], [`external_agent_inherits_expander_and_toon_wrap`] |
//! | `TestConfigVersionsAndExternalInheritance` (config_versions_test.go:16) | [`config_versions_and_external_inheritance`] |
//! | `TestLoadRoutedImportKeepsItsOwnEvaluatorBindings` (routing_evaluators_test.go:74) | [`load_routed_import_keeps_its_own_evaluator_bindings`] |
//! | `TestLoadRoutingRejectsExternalTargets` (routing_evaluators_test.go:138) | [`routing_rejects_external_target_before_resolution`] |
//! | `TestLoadRejectsRoutedImport` (routing_evaluators_test.go:157) | [`routed_import_is_rejected`] |
//! | `TestStreamIdleTimeoutImportedAgentAndWorkspace` (stream_idle_timeout_test.go:14) | [`imported_agent_keeps_its_own_stream_idle_timeout`] — full port incl. the `ForWorkingDir` halves |
//!
//! Deviations from the Go tests:
//! - The two routing *rejection* ports' `routedConfig` binds a routing
//!   evaluator hook; the ports use a `before_agent_run` command hook
//!   instead (written before evaluators were ported) to satisfy the same
//!   routing-hook requirement and drive the identical rejection
//!   assertions. The faithful evaluator-hook `routedConfig` is exercised
//!   by [`load_routed_import_keeps_its_own_evaluator_bindings`].
//! - The stream-idle test's `ForWorkingDir` assertions are runtime-workspace
//!   territory (the imported agent gets a workspace like any local one), so
//!   only the agent-level timeout assertions port here.
//! - The strict-inheritance port uses `EnvExpander` with `${env.REGION}`
//!   instead of Go's `js.NewJsExpander` with `${env.REGION || 'nowhere'}` —
//!   the JS expander is not ported; both resolve to `helper in eu` with
//!   `REGION=eu`.
//! - Go's `strictTestOpts` builds an anthropic-only provider registry and a
//!   think-only toolset registry; the ports use the default provider
//!   registry (anthropic included) and a think-creator stub registry, which
//!   is behaviourally identical for these configs.
//! - `TestExternalDepthContext` is already ported in loader.rs; the depth
//!   test here drives the limit end-to-end through nested loads. Go's
//!   goroutine stacks grow on demand, so the port runs the recursive load
//!   on a large-stack thread (fixed-size test threads would overflow).
//! - Go's success-path `t.Cleanup(Dispose)` is resource hygiene on real
//!   workspaces; the stub toolsets here have nothing to release, so the
//!   ports skip it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ruagent_config::versions::VersionRegistrar;
use ruagent_configload::config::new_bytes_source;
use ruagent_configload::config::requirements::Feature;
use ruagent_core::tools::ToolSet;
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_platform::environment::MapEnvProvider;
use serde_json::json;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::loader::{SourceResolver, ToonWrap};
use crate::registry::{creator, new_toolset_registry};
use crate::testutil::MockToolSet;

use super::*;

/// The custom test provider from `load_tests.rs` (base URL on port 9 — never
/// contacted at load time).
const PROVIDERS: &str = "providers:
  gw:
    base_url: http://127.0.0.1:9/v1
models:
  m:
    provider: gw
    model: test-model
";

/// Go `strictRunConfig` (strict_test.go:47): hermetic env with dummy keys.
async fn load_root<const N: usize>(
    root_yaml: &str,
    env: [(&str, &str); N],
    opts: LoadOptions,
) -> anyhow::Result<LoadResult> {
    let dir = tempfile::tempdir().unwrap();
    let mut rc = RuntimeConfig::default();
    rc.config.working_dir = dir.path().to_string_lossy().to_string();
    rc.env_provider_for_tests = Some(
        Arc::new(MapEnvProvider::new(env)) as Arc<dyn ruagent_platform::environment::Provider>
    );
    let source = new_bytes_source("root.yaml", root_yaml);
    let res = load_with_config(&Context::background(), &source, &rc, opts).await;
    drop(dir);
    res
}

/// Go `strictTestOpts`'s think-only toolset registry (strict_test.go:42):
/// `has("think")` passes the strict audit; creation returns an empty stub
/// (the think creator itself is app-layer territory).
fn think_registry() -> Arc<dyn crate::registry::ToolsetRegistry> {
    new_toolset_registry(HashMap::from([(
        "think".to_string(),
        creator(|| async { Ok(Arc::new(MockToolSet::with_tools(vec![])) as Arc<dyn ToolSet>) }),
    )]))
}

fn strict_opts(
    resolver: SourceResolver,
    features: impl IntoIterator<Item = Feature>,
) -> LoadOptions {
    LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        .with_toolset_registry(think_registry())
        .with_source_resolver(resolver)
        .with_strict(features)
}

// ---- Go TestLoadExternalAgent_InheritsLoaderOptions (strict_test.go:139) --

/// Go `helperYAML` — the `||` fallback syntax is JS-expander-only; see the
/// module doc deviation.
const HELPER_YAML: &str = r#"models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: helper in ${env.REGION}
    toolsets:
      - type: think
        toon: ".*"
"#;

const ROOT_YAML: &str = r#"models:
  main:
    provider: anthropic
    model: claude-sonnet-5-5
agents:
  root:
    model: main
    instruction: root
    sub_agents: [myorg/helper]
"#;

fn helper_resolver() -> SourceResolver {
    Arc::new(
        |r: &str, _env: Arc<dyn ruagent_platform::environment::Provider>| {
            assert_eq!(r, "myorg/helper", "unexpected external reference");
            Ok(new_bytes_source("helper.yaml", HELPER_YAML))
        },
    )
}

const STRICT_ENV: [(&str, &str); 2] = [("ANTHROPIC_API_KEY", "dummy"), ("REGION", "eu")];

/// Go subtest 1: "without toon the external agent is rejected like the
/// parent would be".
#[tokio::test]
async fn external_agent_without_toon_feature_is_rejected_like_the_parent() {
    let err = load_root(
        ROOT_YAML,
        STRICT_ENV,
        strict_opts(helper_resolver(), [Feature::ExternalAgents]),
    )
    .await
    .err()
    .expect("the external agent's toon toolset must fail the inherited strict audit");
    let chain = format!("{err:#}");
    assert!(chain.contains(r#"feature "toon""#), "{chain}");
}

/// Go subtest 2: "parent options apply to the external agent".
#[tokio::test]
async fn external_agent_inherits_expander_and_toon_wrap() {
    let toon: ToonWrap = Arc::new(|inner: Arc<dyn ToolSet>, _spec: &str| inner);
    let opts =
        strict_opts(helper_resolver(), [Feature::ExternalAgents, Feature::Toon]).with_toon(toon);
    let res = load_root(ROOT_YAML, STRICT_ENV, opts)
        .await
        .expect("the inherited options must carry the external agent's load");
    let team = res.team.unwrap();
    let helper = team.agent("helper").unwrap();
    assert_eq!(
        helper.instruction(),
        "helper in eu",
        "the env expander must be inherited"
    );
    assert_eq!(team.agent_names(), vec!["root", "helper"]);
}

// ---- Go TestConfigVersionsAndExternalInheritance (config_versions_test.go:16)

const AGENT_YAML: &str =
    "agents:\n  root:\n    model: anthropic/test-model\n    instruction: hello\n";

/// Go's table: the version registrar is per-load capability state, and an
/// external agent's load inherits it (`inheritOptions`, teamloader.go:1372).
#[tokio::test]
async fn config_versions_and_external_inheritance() {
    let cases: Vec<(&str, Vec<Option<VersionRegistrar>>, bool)> = vec![
        ("default", vec![], false),
        ("nil", vec![None], false),
        ("legacy", vec![Some(ruagent_config::legacy::register)], true),
        (
            "reset",
            vec![Some(ruagent_config::legacy::register), None],
            false,
        ),
        (
            "enable",
            vec![None, Some(ruagent_config::legacy::register)],
            true,
        ),
    ];
    for (case_name, version_calls, want_legacy) in cases {
        for external in [false, true] {
            let label = format!("{case_name}/external={external}");
            let refs = Arc::new(Mutex::new(Vec::new()));
            let refs2 = refs.clone();
            let resolver: SourceResolver = Arc::new(move |r: &str, _env| {
                refs2.lock().unwrap().push(r.to_string());
                let mut data = format!("version: '2'\n{AGENT_YAML}");
                if r == "example/child" {
                    data.push_str("    sub_agents: [grandchild:example/grandchild]\n");
                }
                Ok(new_bytes_source(r, data))
            });
            let root = if external {
                format!("{AGENT_YAML}    sub_agents: [child:example/child]\n")
            } else {
                format!("version: '2'\n{AGENT_YAML}")
            };
            let mut opts = LoadOptions::new()
                .with_provider_registry(Some(new_default_registry()))
                .with_source_resolver(resolver);
            for call in version_calls.clone() {
                opts = opts.with_config_versions(call);
            }
            let res = load_root(
                &root,
                [("ANTHROPIC_API_KEY", "dummy"), ("OPENAI_API_KEY", "dummy")],
                opts,
            )
            .await;
            let got_refs: Vec<String> = refs.lock().unwrap().clone();
            let where_ = label.clone();
            if !want_legacy {
                let err = res.err().unwrap_or_else(|| {
                    panic!("{where_}: version '2' must be rejected without the legacy registrar")
                });
                let chain = format!("{err:#}");
                assert!(
                    chain.contains("unsupported config version: 2"),
                    "{where_}: {chain}"
                );
                if external {
                    // The child load fails inside its own prepare_config, so
                    // the child ref was resolved exactly once.
                    assert_eq!(got_refs, vec!["example/child".to_string()], "{where_}");
                } else {
                    assert!(got_refs.is_empty(), "{where_}");
                }
            } else {
                let res = res.unwrap_or_else(|e| panic!("{where_}: {e:#}"));
                let team = res.team.unwrap();
                if external {
                    assert_eq!(
                        got_refs,
                        vec![
                            "example/child".to_string(),
                            "example/grandchild".to_string()
                        ],
                        "{where_}"
                    );
                    assert!(team.agent("child").is_ok(), "{where_}");
                }
            }
        }
    }
}

// ---- Go TestLoadRoutingRejectsExternalTargets (routing_evaluators_test.go:138)

/// Routing may only name agents declared in the same configuration, so an
/// import can never become a route target. The Go config carries a routing
/// evaluator; the port drives the same assertion with a `routing:`-only
/// config (evaluators are not ported).
#[tokio::test]
async fn routing_rejects_external_target_before_resolution() {
    let yaml = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    routing:
      allowed_agents: [child:example/imported]
      default_agent: child
    hooks:
      before_agent_run:
        - type: command
          command: \"true\"
"
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let resolver: SourceResolver = Arc::new(move |_r: &str, _env| {
        calls2.fetch_add(1, Ordering::SeqCst);
        Ok(new_bytes_source(
            "child.yaml",
            "agents:\n  root:\n    model: m\n    instruction: x\n",
        ))
    });
    let err = load_root(
        &yaml,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .err()
    .expect("an external routing target must be rejected");
    let chain = format!("{err:#}");
    assert!(chain.contains("unknown local agent"), "{chain}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the target must be rejected before it is resolved"
    );
}

// ---- Go TestLoadRejectsRoutedImport (routing_evaluators_test.go:157) --------

/// An imported agent's route targets belong to its own configuration, so a
/// routed import is rejected instead of resolving them against the parent
/// team. The Go parent declares its own "helper", which the import must
/// never reach.
#[tokio::test]
async fn routed_import_is_rejected() {
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    routing:
      allowed_agents: [helper]
      default_agent: helper
    hooks:
      before_agent_run:
        - type: command
          command: \"true\"
    sub_agents: [child:example/imported]
  helper:
    model: m
    instruction: helper
"
    );
    let child = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: imported lead
    routing:
      allowed_agents: [worker]
      default_agent: worker
    hooks:
      before_agent_run:
        - type: command
          command: \"true\"
  worker:
    model: m
    instruction: worker
"
    );
    let resolver: SourceResolver =
        Arc::new(move |_r: &str, _env| Ok(new_bytes_source("child.yaml", child.clone())));
    let err = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .err()
    .expect("a routed import must be rejected");
    let chain = format!("{err:#}");
    assert!(
        chain.contains("routed agents cannot be imported"),
        "{chain}"
    );
}

// ---- Go TestLoadRoutedImportKeepsItsOwnEvaluatorBindings (routing_evaluators_test.go:74)

/// Go `choiceServer` (routing_evaluators_test.go:19): answers every
/// assessment with the given choice.
async fn choice_server(choice: &str) -> MockServer {
    let other = if choice == "yes" { "no" } else { "yes" };
    let body = format!(
        r#"{{"model":"jev","answers":{{"evaluation":{{"type":"choice","choice":"{choice}","probabilities":{{"{choice}":0.95,"{other}":0.05}}}}}},"usage":{{"input_tokens":1,"output_tokens":0}}}}"#
    );
    let srv = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(&srv)
        .await;
    srv
}

/// Go `routedConfig` (routing_evaluators_test.go:37): a routing evaluator
/// named `task_route` that talks to `url`.
fn routed_config(url: &str) -> String {
    format!(
        r#"
evaluators:
  task_route:
    provider: typesafe
    base_url: {url}
    token_key: ROUTE_KEY
    model: jev
    type: choice
    instructions: Pick a route.
    choices:
      yes: Route onward
      no: Stay
agents:
  root:
    model: openai/gpt-4o
    description: entry
    instruction: test
    routing:
      allowed_agents: [helper]
      default_agent: helper
    hooks:
      before_agent_run:
        - type: evaluator
          evaluator: task_route
          routing_policy:
            routes: {{yes: helper, no: helper}}
            min_probability: 0.5
  helper:
    model: openai/gpt-4o
    description: helper
    instruction: test
"#
    )
}

/// An imported agent keeps the evaluator bindings of its own source
/// configuration, even when the importing configuration defines the same
/// name.
#[tokio::test]
async fn load_routed_import_keeps_its_own_evaluator_bindings() {
    let parent_srv = choice_server("yes").await;
    let child_srv = choice_server("no").await;

    let parent_yaml = format!(
        "{}    sub_agents: [child:example/imported]\n",
        routed_config(&parent_srv.uri())
    );
    // Routed agents cannot be imported, so the child only declares the
    // evaluator.
    let child_yaml = format!(
        r#"
evaluators:
  task_route:
    provider: typesafe
    base_url: {}
    token_key: ROUTE_KEY
    model: jev
    type: choice
    instructions: Pick a route.
    choices:
      yes: Route onward
      no: Stay
agents:
  root:
    model: openai/gpt-4o
    description: imported
    instruction: test
"#,
        child_srv.uri()
    );

    let resolver: SourceResolver = Arc::new(move |r: &str, _env| {
        assert_eq!(r, "example/imported", "unexpected external reference");
        Ok(new_bytes_source("child.yaml", child_yaml.clone()))
    });
    let loaded = load_root(
        &parent_yaml,
        [("OPENAI_API_KEY", "fake-chat-key"), ("ROUTE_KEY", "secret")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("load");
    assert!(
        parent_srv.received_requests().await.unwrap().is_empty()
            && child_srv.received_requests().await.unwrap().is_empty(),
        "loading must not call any evaluator"
    );

    let team = loaded.team.expect("team");
    let root = team.agent("root").unwrap();
    let child = team.agent("child").unwrap();
    assert!(root.has_evaluator_scope());
    assert!(
        child.has_evaluator_scope(),
        "an imported agent must keep a bound scope"
    );

    let root_eval = root.evaluator("task_route").expect("root task_route");
    let child_eval = child.evaluator("task_route").expect("child task_route");
    assert!(
        !Arc::ptr_eq(&root_eval, &child_eval),
        "each source configuration owns its own client"
    );

    let root_result = root_eval
        .evaluate(&Context::background(), json!({"input": "q"}))
        .await
        .expect("root evaluate");
    let child_result = child_eval
        .evaluate(&Context::background(), json!({"input": "q"}))
        .await
        .expect("child evaluate");

    assert_eq!(
        root_result.choice, "yes",
        "the parent's evaluator answers for the parent"
    );
    assert_eq!(
        child_result.choice, "no",
        "the imported agent's evaluator answers for the import"
    );
    assert_eq!(
        parent_srv.received_requests().await.unwrap().len(),
        1,
        "the parent evaluator hit only the parent endpoint"
    );
    assert_eq!(
        child_srv.received_requests().await.unwrap().len(),
        1,
        "the imported evaluator hit only its own endpoint"
    );
}

// ---- Go TestStreamIdleTimeoutImportedAgentAndWorkspace (stream_idle_timeout_test.go:14)

/// The imported agent keeps the `runtime` section of its own config — the
/// parent's `stream_idle_timeout` must not leak into the import. Both
/// `ForWorkingDir` halves ported 2026-12-27 (qw-a1 workspace slice): the
/// workspace copies keep each agent's own timeout.
#[tokio::test]
async fn imported_agent_keeps_its_own_stream_idle_timeout() {
    let parent = "runtime:
  stream_idle_timeout: 9s
agents:
  root:
    model: openai/gpt-4o
    instruction: test
    sub_agents: [child:example/imported]
";
    let child = "runtime:
  stream_idle_timeout: 22s
agents:
  root:
    model: openai/gpt-4o
    instruction: test
";
    let resolver: SourceResolver =
        Arc::new(move |_r: &str, _env| Ok(new_bytes_source("child.yaml", child)));
    let res = load_root(
        parent,
        [("OPENAI_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("the imported agent must load");
    let team = res.team.unwrap();
    let root = team.agent("root").unwrap();
    assert_eq!(
        root.stream_idle_timeout().map(|s| s.0.nanos()),
        Some(9_000_000_000),
        "the parent keeps its own runtime section"
    );
    let imported = team.agent("child").unwrap();
    assert_eq!(
        imported.stream_idle_timeout().map(|s| s.0.nanos()),
        Some(22_000_000_000),
        "the import keeps its own runtime section"
    );
    // Go: each agent rebinds into a fresh temp dir and keeps its timeout.
    for (a, want, who) in [
        (root.clone(), 9_000_000_000_i64, "root"),
        (imported.clone(), 22_000_000_000, "child"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let workspace = a
            .for_working_dir(
                &Context::background(),
                dir.path().to_string_lossy().to_string(),
            )
            .await
            .unwrap_or_else(|e| panic!("{who}: workspace rebind: {e}"));
        assert_eq!(
            workspace.stream_idle_timeout().map(|s| s.0.nanos()),
            Some(want),
            "{who}: the workspace copy keeps its own runtime section"
        );
    }
}

// ---- edge cases -------------------------------------------------------------

/// The same reference string resolves once per load: Go's `externalAgents`
/// cache (teamloader.go:1280) hands the second occurrence the same agent.
#[tokio::test]
async fn external_reference_is_cached_per_ref_string() {
    let child = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: plain agent
"
    );
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    sub_agents: [example/plain]
  other:
    model: m
    instruction: other
    handoffs: [example/plain]
"
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let resolver: SourceResolver = Arc::new(move |_r: &str, _env| {
        calls2.fetch_add(1, Ordering::SeqCst);
        Ok(new_bytes_source("child.yaml", child.clone()))
    });
    let res = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("the external agent must load");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the ref must resolve once");
    let team = res.team.unwrap();
    // Locals in file order, then the external appended (teamloader.go:620).
    assert_eq!(team.agent_names(), vec!["root", "other", "plain"]);
    let root = team.agent("root").unwrap();
    let other = team.agent("other").unwrap();
    let first = &root.sub_agents()[0];
    let second = &other.handoffs()[0];
    assert_eq!(first.name(), "plain");
    assert!(
        Arc::ptr_eq(first, second),
        "both occurrences must share the cached agent"
    );
}

/// Two references parsing to the same name collide before the second load
/// (Go teamloader.go:1291).
#[tokio::test]
async fn external_name_collision_is_rejected() {
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    sub_agents: [helper:example/one, helper:example/two]
"
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let resolver: SourceResolver = Arc::new(move |_r: &str, _env| {
        calls2.fetch_add(1, Ordering::SeqCst);
        Ok(new_bytes_source(
            "child.yaml",
            format!("{PROVIDERS}agents:\n  root:\n    model: m\n    instruction: x\n"),
        ))
    });
    let err = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .err()
    .expect("the colliding reference must be rejected");
    let chain = format!("{err:#}");
    assert!(
        chain.contains("resolves to name \"helper\" which conflicts"),
        "{chain}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only the first ref loads");
}

/// Go `maxExternalDepth` (teamloader.go:1315): eleven levels of references
/// must fail at the eleventh load, before its resolver call.
///
/// Go's goroutine stacks grow on demand; Rust's test threads have a fixed
/// size, so the ten-deep recursive load runs on a thread with headroom.
#[test]
fn external_depth_limit_is_enforced() {
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(depth_limit_load())
        })
        .unwrap();
    handle.join().expect("the depth test thread must not panic");
}

async fn depth_limit_load() {
    let root = "agents:
  root:
    model: anthropic/test-model
    instruction: top
    sub_agents: [first:example/lvl1]
";
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let resolver: SourceResolver = Arc::new(move |r: &str, _env| {
        calls2.fetch_add(1, Ordering::SeqCst);
        let level: usize = r
            .strip_prefix("example/lvl")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Ok(new_bytes_source(
            r,
            format!(
                "agents:\n  root:\n    model: anthropic/test-model\n    instruction: level {level}\n    sub_agents: [next:example/lvl{}]\n",
                level + 1
            ),
        ))
    });
    let err = load_root(
        root,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .err()
    .expect("the depth limit must reject the chain");
    let chain = format!("{err:#}");
    assert!(
        chain.contains("maximum external agent nesting depth (10) exceeded"),
        "{chain}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        10,
        "lvl1..lvl10 load; lvl11 is rejected before its resolver call"
    );
}

/// Go renames the imported default agent after the load (`agent.WithName`,
/// teamloader.go:1300); the Rust port renames at build time (load.rs). The
/// child's internal references must keep resolving: `builders` stays keyed
/// by the configured names, only the default agent carries the parsed ref
/// name. "root" is deliberately not first in the child file — the rename
/// reorders it to the front so the child team's default agent is still the
/// imported one.
#[tokio::test]
async fn imported_default_agent_is_renamed_and_internal_refs_survive() {
    let child = format!(
        "{PROVIDERS}agents:
  lead:
    model: m
    instruction: lead
    sub_agents: [worker]
  root:
    model: m
    instruction: root agent
    handoffs: [lead]
  worker:
    model: m
    instruction: worker
"
    );
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: parent lead
    sub_agents: [imported:example/multi]
"
    );
    let resolver: SourceResolver =
        Arc::new(move |_r: &str, _env| Ok(new_bytes_source("child.yaml", child.clone())));
    let res = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("the external agent must load");
    let team = res.team.unwrap();
    assert_eq!(team.agent_names(), vec!["root", "imported"]);
    let imported = team.agent("imported").unwrap();
    assert_eq!(imported.instruction(), "root agent");
    let lead = imported.handoffs()[0].clone();
    assert_eq!(lead.name(), "lead");
    assert_eq!(lead.sub_agents()[0].name(), "worker");
}

/// Go `Team.DefaultAgent` (team.go:116): "root" if present, else the first
/// agent declared — the imported default follows the same rule.
#[tokio::test]
async fn imported_first_agent_is_default_when_no_root() {
    let child = format!(
        "{PROVIDERS}agents:
  solo:
    model: m
    instruction: only agent
  extra:
    model: m
    instruction: extra
"
    );
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: parent lead
    sub_agents: [renamed:example/solo]
"
    );
    let resolver: SourceResolver =
        Arc::new(move |_r: &str, _env| Ok(new_bytes_source("child.yaml", child.clone())));
    let res = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("the external agent must load");
    let team = res.team.unwrap();
    assert_eq!(team.agent_names(), vec!["root", "renamed"]);
    let renamed = team.agent("renamed").unwrap();
    assert_eq!(renamed.instruction(), "only agent");
    // Only the default agent is imported; the child's other agents stay in
    // its own team (teamloader.go:1345).
    assert!(team.agent("extra").is_err());
}

/// `force_handoff` accepts external references like `sub_agents` and
/// `handoffs` (Go teamloader.go:632-644).
#[tokio::test]
async fn force_handoff_accepts_external_reference() {
    let child = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: helper here
"
    );
    let parent = format!(
        "{PROVIDERS}agents:
  root:
    model: m
    instruction: lead
    force_handoff: helper:example/helper
"
    );
    let resolver: SourceResolver =
        Arc::new(move |_r: &str, _env| Ok(new_bytes_source("child.yaml", child.clone())));
    let res = load_root(
        &parent,
        [("ANTHROPIC_API_KEY", "dummy")],
        LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_source_resolver(resolver),
    )
    .await
    .expect("the external agent must load");
    let team = res.team.unwrap();
    let root = team.agent("root").unwrap();
    let target = root.force_handoff().expect("force_handoff must resolve");
    assert_eq!(target.name(), "helper");
    assert_eq!(target.instruction(), "helper here");
}
