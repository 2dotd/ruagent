//! Go ships no tests for `pkg/ahphost/agents` (it is exercised through the
//! `chats` and root-server tests); these pin the backend's agent listing,
//! safety resolution and the chat history operations.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ruagent_config::latest::ModelConfig;
use ruagent_configload::config::sources::{resolve, ResolveOptions};
use ruagent_core::tools::{Tool, ToolSet};
use ruagent_core::Context;
use ruagent_model::provider::providers::new_default_registry;
use ruagent_runtime::session::{self, SafetyPolicy};
use ruagent_teamloader::loader::LoadOptions;

use super::*;

const TEAM: &str = r#"version: "2"
agents:
  helper:
    model: fast
    description: Helps out
    instruction: help
  root:
    model: fast
    description: The root agent
    instruction: lead
    max_iterations: 7
    sub_agents: [helper]
models:
  fast:
    provider: openai
    model: gpt-4o-mini
  big:
    provider: anthropic
    model: claude-sonnet-4-0
"#;

fn options(dir: &tempfile::TempDir) -> Options {
    // Go tests set OPENAI_API_KEY/ANTHROPIC_API_KEY=DUMMY for the loader's
    // required-env check.
    std::env::set_var("OPENAI_API_KEY", "DUMMY");
    std::env::set_var("ANTHROPIC_API_KEY", "DUMMY");
    let path = dir.path().join("team.yaml");
    std::fs::write(&path, TEAM).unwrap();
    let source = resolve(path.to_str().unwrap(), None, &ResolveOptions::default()).unwrap();
    Options {
        source: Some(source),
        // Go loaderdefaults.Opts(): the default provider registry builds the
        // configured models; the legacy registrar accepts the v2 YAML.
        load_opts: LoadOptions::new()
            .with_provider_registry(Some(new_default_registry()))
            .with_config_versions(Some(ruagent_config::legacy::register)),
        ..Default::default()
    }
}

fn wd(dir: &tempfile::TempDir) -> String {
    dir.path().to_str().unwrap().to_string()
}

struct EmptyToolSet;

#[async_trait::async_trait]
impl ToolSet for EmptyToolSet {
    async fn tools(&self, _ctx: &Context) -> ruagent_core::Result<Vec<Tool>> {
        Ok(Vec::new())
    }
}

#[test]
fn configured_models_are_sorted_with_vendor_and_display_name() {
    let mut models = BTreeMap::new();
    models.insert(
        "zeta".to_string(),
        ModelConfig {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            ..Default::default()
        },
    );
    models.insert("alpha".to_string(), ModelConfig::default());

    let got = configured_models("root", &models);

    assert_eq!(got.len(), 2);
    assert_eq!(got[0].id, "alpha");
    assert_eq!(
        got[0].name, "alpha",
        "no display name or model falls back to the ID"
    );
    assert_eq!(got[0].vendor, None);
    assert_eq!(got[1].id, "zeta");
    assert_eq!(got[1].provider, "root");
    assert_eq!(got[1].name, "gpt-4o");
    assert_eq!(got[1].vendor.as_deref(), Some("openai"));
}

#[test]
fn agent_info_names_the_provider_and_lists_no_models() {
    let info = agent_info("root", "desc");
    assert_eq!(info.provider, "root");
    assert_eq!(info.display_name, "root");
    assert_eq!(info.description, "desc");
    // Go marshals an empty, non-nil list: `"models": []`.
    let json = serde_json::to_value(&info).unwrap();
    assert_eq!(json["models"], serde_json::json!([]));
}

#[tokio::test]
async fn new_lists_the_default_agent_first() {
    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut opts = options(&dir);
    let record = Arc::clone(&seen);
    opts.on_safety = Some(Arc::new(move |name: &str, resolved| {
        record
            .lock()
            .unwrap()
            .push((name.to_string(), resolved.policy));
    }));

    let b = Backend::new(&Context::background(), &wd(&dir), opts)
        .await
        .unwrap();

    let names: Vec<_> = b.agents().iter().map(|a| a.provider.clone()).collect();
    assert_eq!(names, ["root", "helper"]);
    assert_eq!(b.default_provider(), "root");
    assert_eq!(b.agents()[0].description, "The root agent");
    let models: Vec<_> = b.agents()[0].models.iter().map(|m| m.id.clone()).collect();
    assert_eq!(models, ["big", "fast"]);

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "OnSafety learns every agent's policy");
    for (name, policy) in seen.iter() {
        assert_eq!(b.safety(name), *policy);
    }
}

#[tokio::test]
async fn new_limits_the_backend_to_the_named_agent() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(&dir);
    opts.agent_name = "helper".into();

    let b = Backend::new(&Context::background(), &wd(&dir), opts)
        .await
        .unwrap();

    let names: Vec<_> = b.agents().iter().map(|a| a.provider.clone()).collect();
    assert_eq!(names, ["helper"]);
}

#[tokio::test]
async fn new_rejects_an_unknown_agent() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(&dir);
    opts.agent_name = "nobody".into();

    assert!(Backend::new(&Context::background(), &wd(&dir), opts)
        .await
        .is_err());
}

#[tokio::test]
async fn new_takes_the_cli_safety_policy() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(&dir);
    opts.cli_safety = SafetyPolicy::parse("autonomous");

    let b = Backend::new(&Context::background(), &wd(&dir), opts)
        .await
        .unwrap();

    assert_eq!(b.safety("root"), SafetyPolicy::parse("autonomous"));
    assert_eq!(b.safety("unknown"), SafetyPolicy::default());
}

#[tokio::test]
async fn chats_truncate_and_branch_their_history() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::background();
    let b = Backend::new(&ctx, &wd(&dir), options(&dir)).await.unwrap();

    let chat = b.new_chat(&ctx, "root", &wd(&dir)).await.unwrap();
    {
        let sess = chat.history();
        let s = sess.read().unwrap();
        assert_eq!(s.max_iterations, 7, "the session takes the agent's limits");
        assert_eq!(s.working_dir, wd(&dir));
        assert!(s.non_interactive && s.tool_approval);
        assert_eq!(s.safety_policy, b.safety("root"));
    }

    let extra: Arc<dyn ToolSet> = Arc::new(EmptyToolSet);
    chat.history().write().unwrap().extra_tool_sets.0 = vec![extra.clone()];
    chat.set_client_tools(vec![Tool {
        name: "pick_color".into(),
        client_executed: true,
        ..Tool::default()
    }]);
    let runnable = chat.runnable();
    assert_eq!(
        runnable.read().unwrap().client_tools[0].name,
        "pick_color",
        "runnable installs the active clients' tools on the session"
    );

    for text in ["one", "two", "three"] {
        chat.history()
            .write()
            .unwrap()
            .add_message(session::Message::user(text));
    }
    assert_eq!(chat.position(), 3);
    let id = chat.history().read().unwrap().id.clone();

    chat.truncate(2).unwrap();
    assert_eq!(chat.position(), 2);
    {
        let sess = chat.history();
        let s = sess.read().unwrap();
        assert_eq!(s.id, id, "truncation keeps the session's identity");
        assert!(s.non_interactive && s.tool_approval);
        assert_eq!(s.extra_tool_sets.0.len(), 1);
        assert!(Arc::ptr_eq(&s.extra_tool_sets.0[0], &extra));
    }

    let branched = chat.branch(&ctx, 1, "context note").await.unwrap();
    assert_eq!(branched.position(), 2, "one copied message plus the note");
    {
        let sess = branched.history();
        let s = sess.read().unwrap();
        assert_ne!(s.id, id, "a branch is another chat");
        assert!(s.permissions.is_none());
        assert!(s.non_interactive && s.tool_approval);
        assert!(s.extra_tool_sets.0.is_empty());
        assert!(s.client_tools.is_empty());
    }
    assert_eq!(chat.position(), 2, "branching leaves the original alone");

    chat.set_client_tools(Vec::new());
    assert!(chat.client_tools().is_empty());

    branched.close(&ctx).await.unwrap();
    chat.close(&ctx).await.unwrap();
}

#[tokio::test]
async fn new_chat_rejects_an_unknown_provider() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::background();
    let b = Backend::new(&ctx, &wd(&dir), options(&dir)).await.unwrap();

    assert!(b.new_chat(&ctx, "nobody", &wd(&dir)).await.is_err());
}
