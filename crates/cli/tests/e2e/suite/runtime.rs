//! Ports of docker-agent `e2e/runtime_test.go`: the runtime API driven
//! in-process (Go calls `teamloader.Load` + `runtime.New` directly) against
//! the cassette replay proxy — a local mock OpenAI-compatible server, no
//! real network, no real API keys.

use std::sync::{Arc, RwLock};

use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_configload::config::RuntimeConfig;
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_runtime::runtime::{LocalRuntime, Runtime};
use ruagent_runtime::session::store::{SqliteSessionStore, Store};
use ruagent_runtime::session::{Message, Session};
use ruagent_runtime::team::Team;
use ruagent_teamloader::load::load_with_config;
use ruagent_teamloader::loader::LoadOptions;

use super::harness::{self, ReplayProxy};

/// Go `startRecordingAIProxy`'s `runConfig`: the gateway pointed at the
/// replay proxy, plus a hermetic env file with dummy keys so credential
/// discovery never touches the host (`.env` contents match the CLI harness).
fn runtime_config(proxy: &ReplayProxy, home: &std::path::Path) -> RuntimeConfig {
    let dot_env = home.join(".env");
    std::fs::write(&dot_env, "OPENAI_API_KEY=DUMMY\nDOCKER_TOKEN=DUMMY").unwrap();
    let mut rc = RuntimeConfig::default();
    rc.config.models_gateway = proxy.url().to_owned();
    rc.config.env_files = vec![dot_env.display().to_string()];
    rc
}

/// Go `teamloader.Load(ctx, agentSource, runConfig, opts...)` for a
/// testdata agent file, with optional model overrides (Go
/// `teamloader.WithModelOverrides`).
async fn load_team(
    agent_file: &str,
    rc: &RuntimeConfig,
    model_overrides: Vec<String>,
) -> Arc<Team> {
    let source = resolve(
        &harness::tests_dir().join(agent_file).display().to_string(),
        None,
        &ResolveOptions::default(),
    )
    .expect("resolve agent source");
    let opts = LoadOptions::new()
        .with_provider_registry(Some(new_default_registry()))
        // Go `loaderdefaults.Opts()` registers the frozen config versions
        // (the testdata YAMLs are v2/v15).
        .with_config_versions(Some(ruagent_config::legacy::register))
        .with_model_overrides(model_overrides);
    let loaded = load_with_config(&Context::background(), &source, rc, opts)
        .await
        .expect("load team");
    loaded.team.expect("team")
}

/// Go `TestRuntime_OpenAI_Basic` (runtime_test.go:18).
#[test]
fn runtime_openai_basic() {
    let proxy = ReplayProxy::start("TestRuntime_OpenAI_Basic");
    let home = tempfile::tempdir().unwrap();
    let rc = runtime_config(&proxy, home.path());
    let tok = tokio::runtime::Runtime::new().unwrap();
    let team = tok.block_on(load_team("testdata/basic.yaml", &rc, Vec::new()));

    let rt = LocalRuntime::builder((*team).clone()).build().unwrap();

    let gctx = Context::background();
    let sess = Session::new().with_user_message("What's 2+2?").shared();
    tok.block_on(rt.run(&gctx, sess.clone())).unwrap();

    let response = sess.read().unwrap().get_last_assistant_message_content();
    assert_eq!(response, "2 + 2 equals 4.");
    // Title generation is handled by pkg/app or pkg/server, not the runtime.
}

/// Go `TestRuntime_MultiAgent_SessionReload` (runtime_test.go:55): a
/// multi-agent task transfer must not corrupt the parent session's persisted
/// history (PR #2058 regression).
#[test]
fn runtime_multi_agent_session_reload() {
    let proxy = ReplayProxy::start("TestRuntime_MultiAgent_SessionReload");
    let dir = tempfile::tempdir().unwrap();
    let rc = runtime_config(&proxy, dir.path());
    let tok = tokio::runtime::Runtime::new().unwrap();
    let team = tok.block_on(load_team("testdata/multi_transfer.yaml", &rc, Vec::new()));

    // Go: `sqlitestore.New` — real persistence and reload.
    let store = Arc::new(
        SqliteSessionStore::open(dir.path().join("session.db")).unwrap(),
    );
    let rt = LocalRuntime::builder((*team).clone())
        .with_session_store(store.clone() as Arc<dyn Store>)
        .build()
        .unwrap();

    let gctx = Context::background();

    // --- Turn 1: trigger a task transfer ---
    let sess = Session::new()
        .with_user_message("What's the weather in Paris? Delegate to the weather agent.")
        .shared();
    tok.block_on(rt.run(&gctx, sess.clone()))
        .unwrap_or_else(|e| panic!("{e}\n{}", proxy.report()));
    let response = sess.read().unwrap().get_last_assistant_message_content();
    assert!(!response.is_empty(), "first turn should produce a response");

    // --- Reload the session from the store ---
    let sess_id = sess.read().unwrap().id.clone();
    let mut reloaded = tok.block_on(store.get_session(&sess_id)).unwrap();

    // --- Turn 2: follow-up on the reloaded session ---
    reloaded.add_message(Message::user("Can you summarize what you found?"));
    reloaded.send_user_message = true;
    let reloaded = Arc::new(RwLock::new(reloaded));
    tok.block_on(rt.run(&gctx, reloaded.clone())).unwrap_or_else(|e| {
        panic!(
            "follow-up on reloaded session should not fail; orphan sub-agent messages \
             in the persisted parent session would cause model API errors due to \
             corrupted message sequence: {e}\n{}",
            proxy.report()
        )
    });

    let response2 = reloaded.read().unwrap().get_last_assistant_message_content();
    assert!(!response2.is_empty(), "second turn should produce a response");
}

/// Go `TestRuntime_Mistral_Basic` (runtime_test.go:104): same as the OpenAI
/// basic test but with `teamloader.WithModelOverrides`.
#[test]
fn runtime_mistral_basic() {
    let proxy = ReplayProxy::start("TestRuntime_Mistral_Basic");
    let home = tempfile::tempdir().unwrap();
    let rc = runtime_config(&proxy, home.path());
    let tok = tokio::runtime::Runtime::new().unwrap();
    let team = tok.block_on(load_team(
        "testdata/basic.yaml",
        &rc,
        vec!["mistral/mistral-small".to_string()],
    ));

    let rt = LocalRuntime::builder((*team).clone()).build().unwrap();
    let gctx = Context::background();
    let sess = Session::new().with_user_message("What's 2+2?").shared();
    tok.block_on(rt.run(&gctx, sess.clone())).unwrap();

    let response = sess.read().unwrap().get_last_assistant_message_content();
    assert_eq!(response, "The sum of 2 + 2 is 4.");
    // Title generation is handled by pkg/app or pkg/server, not the runtime.
}
