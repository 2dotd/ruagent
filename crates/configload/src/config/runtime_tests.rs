//! Port of `runtime_test.go`, `runtime_clone_test.go` and
//! `runtime_env_override_test.go`. Tests touching process-global state (env
//! vars, the config dir) hold [`GLOBAL`].

use ruagent_core::Context;
use ruagent_platform::environment::{MapEnvProvider, Provider};
use tempfile::TempDir;

use super::*;

use crate::testutil::GLOBAL;

fn ctx() -> Context {
    Context::background()
}

fn rc(config: Config) -> RuntimeConfig {
    RuntimeConfig::from(config)
}

fn map_env(k: &str, v: &str) -> DynProvider {
    Arc::new(MapEnvProvider::new([(k, v)]))
}

fn store() -> Arc<Store> {
    Arc::new(Store::new())
}

#[test]
fn test_clone_change_working_dir() {
    let mut original = rc(Config {
        env_files: vec!["file1.env".into(), "file2.env".into()],
        models_gateway: "http://models.gateway".into(),
        global_code_mode: true,
        working_dir: "/app".into(),
        ..Default::default()
    });
    original.env_provider_override = Some(map_env("A", "b"));
    let mut clone = original.clone_config();
    original.working_dir = "/newapp".into();
    clone.working_dir = "/cloneapp".into();
    assert_eq!(original.working_dir, "/newapp");
    assert_eq!(clone.working_dir, "/cloneapp");
}

#[tokio::test]
async fn test_env_files_error() {
    let d = TempDir::new().unwrap();
    let missing = d.path().join("missing.env").to_string_lossy().into_owned();
    let err = rc(Config { env_files: vec![missing.clone()], ..Default::default() })
        .env_files_error()
        .expect("missing file");
    assert!(err.contains("missing.env"), "{err}");

    let bad = d.path().join("bad.env");
    std::fs::write(&bad, "NOT_A_PAIR\n").unwrap();
    let err = rc(Config { env_files: vec![bad.to_string_lossy().into_owned()], ..Default::default() })
        .env_files_error()
        .expect("malformed file");
    assert!(err.contains("bad.env"), "{err}");

    let ok = d.path().join("ok.env");
    std::fs::write(&ok, "SOME_TEST_ONLY_VAR=some-value\n").unwrap();
    let r = rc(Config { env_files: vec![ok.to_string_lossy().into_owned()], ..Default::default() });
    assert!(r.env_files_error().is_none());
    assert_eq!(r.env_provider().get(&ctx(), "SOME_TEST_ONLY_VAR").await.as_deref(), Some("some-value"));

    let r = rc(Config { env_files: vec![missing], ..Default::default() });
    assert!(r.clone_config().env_files_error().is_some(), "clone preserves error");
}

#[tokio::test]
async fn test_env_provider_override_spans_env_files_and_default_chain() {
    let _g = GLOBAL.lock().await;
    let d = TempDir::new().unwrap();
    let f = d.path().join("agent.env");
    std::fs::write(&f, "RCFG_OVERRIDE_TEST_A=from-file\nDOCKER_AGENT_ENV_RCFG_OVERRIDE_TEST_B=from-file\n").unwrap();
    std::env::set_var("DOCKER_AGENT_ENV_RCFG_OVERRIDE_TEST_A", "from-shell");
    std::env::set_var("RCFG_OVERRIDE_TEST_B", "from-shell");
    let env = rc(Config { env_files: vec![f.to_string_lossy().into_owned()], ..Default::default() }).env_provider();
    let a = env.get(&ctx(), "RCFG_OVERRIDE_TEST_A").await;
    let b = env.get(&ctx(), "RCFG_OVERRIDE_TEST_B").await;
    std::env::remove_var("DOCKER_AGENT_ENV_RCFG_OVERRIDE_TEST_A");
    std::env::remove_var("RCFG_OVERRIDE_TEST_B");
    assert_eq!(a.as_deref(), Some("from-shell"), "a shell override beats a plain name in --env-from-file");
    assert_eq!(b.as_deref(), Some("from-file"), "an override in --env-from-file beats a plain shell export");
}

#[test]
fn test_clone_default_model_deep_copy() {
    let mut original = rc(Config {
        default_model: Some(latest::ModelConfig {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            temperature: Some(0.7),
            ..Default::default()
        }),
        working_dir: "/original".into(),
        ..Default::default()
    });
    original.env_provider_override = Some(map_env("A", "b"));
    let clone = original.clone_config();
    let dm = original.default_model.as_mut().unwrap();
    dm.temperature = Some(0.9);
    dm.model = "gpt-4o-mini".into();
    let c = clone.default_model.as_ref().unwrap();
    assert!((c.temperature.unwrap() - 0.7).abs() < 0.001);
    assert_eq!(c.model, "gpt-4o");
}

#[test]
fn test_clone_nil_default_model_and_models() {
    let mut original = rc(Config { working_dir: "/app".into(), ..Default::default() });
    original.env_provider_override = Some(map_env("A", "b"));
    let clone = original.clone_config();
    assert!(clone.default_model.is_none());
    assert!(clone.models.is_none());
    assert_eq!(clone.working_dir, "/app");
}

#[test]
fn test_clone_env_files_and_models_isolated() {
    let mut original = rc(Config {
        env_files: vec!["a.env".into(), "b.env".into()],
        models: Some(BTreeMap::from([(
            "model1".to_string(),
            latest::ModelConfig { provider: "openai".into(), model: "gpt-4o".into(), temperature: Some(0.7), ..Default::default() },
        )])),
        ..Default::default()
    });
    original.env_provider_override = Some(map_env("A", "b"));
    let mut clone = original.clone_config();
    clone.env_files.push("c.env".into());
    let models = clone.models.as_mut().unwrap();
    models.insert("model2".into(), latest::ModelConfig { provider: "anthropic".into(), model: "claude-3".into(), ..Default::default() });
    models.insert("model1".into(), latest::ModelConfig { provider: "openai".into(), model: "gpt-4o-mini".into(), temperature: Some(0.9), ..Default::default() });

    assert_eq!(original.env_files.len(), 2);
    assert_eq!(clone.env_files.len(), 3);
    let om = original.models.as_ref().unwrap();
    assert_eq!(om.len(), 1);
    assert_eq!(om["model1"].model, "gpt-4o");
    assert_eq!(clone.models.as_ref().unwrap().len(), 2);
}

#[tokio::test]
async fn test_env_provider_override() {
    let mut cfg = rc(Config { env_files: vec!["/does-not-exist.env".into()], ..Default::default() });
    cfg.env_provider_override = Some(map_env("TOKEN", "session-secret"));
    cfg.env_provider_for_tests = Some(map_env("TOKEN", "legacy"));
    cfg.models_dev_store_override = Some(store());
    let clone = cfg.clone_config();
    for c in [&cfg, &clone] {
        assert!(c.env_files_error().is_none());
        assert_eq!(c.env_provider().get(&ctx(), "TOKEN").await.as_deref(), Some("session-secret"));
    }
}

#[tokio::test]
async fn test_legacy_env_provider_override() {
    let cfg = RuntimeConfig { env_provider_for_tests: Some(map_env("TOKEN", "legacy")), ..Default::default() };
    assert_eq!(cfg.env_provider().get(&ctx(), "TOKEN").await.as_deref(), Some("legacy"));
}

#[tokio::test]
async fn test_clone_with_fresh_environment() {
    let d = TempDir::new().unwrap();
    let path = d.path().join("credentials.env");
    std::fs::write(&path, "ACP_REFRESH_KEY=old\n").unwrap();
    let mut r = rc(Config { env_files: vec![path.to_string_lossy().into_owned()], ..Default::default() });
    r.models_dev_store_override = Some(store());
    let original = r.env_provider();
    std::fs::write(&path, "ACP_REFRESH_KEY=new\n").unwrap();
    let fresh = r.clone_with_fresh_environment();
    assert_eq!(fresh.env_provider().get(&ctx(), "ACP_REFRESH_KEY").await.as_deref(), Some("new"));
    assert_eq!(original.get(&ctx(), "ACP_REFRESH_KEY").await.as_deref(), Some("old"));
    assert!(Arc::ptr_eq(&original, &r.env_provider()));
    assert!(Arc::ptr_eq(r.models_dev_store_override.as_ref().unwrap(), fresh.models_dev_store_override.as_ref().unwrap()));
}

#[tokio::test]
async fn test_clone_with_fresh_environment_errors_and_overrides() {
    for kind in ["invalid path", "missing file", "malformed file", "override", "legacy override"] {
        let d = TempDir::new().unwrap();
        let path = d.path().join("credentials.env");
        let mut r = rc(Config { env_files: vec![path.to_string_lossy().into_owned()], ..Default::default() });
        r.models_dev_store_override = Some(store());
        match kind {
            "invalid path" => r.env_files = vec!["~unsupported/path".into()],
            "malformed file" => std::fs::write(&path, "invalid").unwrap(),
            "override" => r.env_provider_override = Some(map_env("KEY", "value")),
            "legacy override" => r.env_provider_for_tests = Some(map_env("KEY", "value")),
            _ => {}
        }
        let original = r.env_provider();
        let fresh = r.clone_with_fresh_environment();
        if kind.contains("override") {
            assert!(fresh.env_files_error().is_none(), "{kind}");
            assert!(Arc::ptr_eq(&original, &fresh.env_provider()), "{kind}");
            continue;
        }
        assert!(r.env_files_error().is_some(), "{kind}");
        assert!(fresh.env_files_error().is_some(), "{kind}");
        assert!(!fresh.env_files.is_empty(), "{kind}");
        if kind != "invalid path" {
            std::fs::write(&path, "KEY=repaired\n").unwrap();
            let repaired = r.clone_with_fresh_environment();
            assert!(repaired.env_files_error().is_none(), "{kind}");
            assert_eq!(repaired.env_provider().get(&ctx(), "KEY").await.as_deref(), Some("repaired"), "{kind}");
        }
    }
}

#[tokio::test]
async fn test_clone_with_fresh_environment_new_default_file() {
    let _g = GLOBAL.lock().await;
    let dir = TempDir::new().unwrap();
    ruagent_support::paths::set_config_dir(dir.path());
    std::env::set_var("ACP_REFRESH_PRECEDENCE", "environment");
    let mut r = RuntimeConfig { models_dev_store_override: Some(store()), ..Default::default() };
    let original = r.env_provider();
    std::fs::write(dir.path().join(".env"), "ACP_REFRESH_NEW_KEY=file\nACP_REFRESH_PRECEDENCE=file\n").unwrap();
    let fresh = r.clone_with_fresh_environment();
    let new_key = fresh.env_provider().get(&ctx(), "ACP_REFRESH_NEW_KEY").await;
    let orig_key = original.get(&ctx(), "ACP_REFRESH_NEW_KEY").await;
    let prec = fresh.env_provider().get(&ctx(), "ACP_REFRESH_PRECEDENCE").await;

    let explicit_dir = TempDir::new().unwrap();
    let explicit = explicit_dir.path().join("explicit.env");
    std::fs::write(&explicit, "ACP_REFRESH_PRECEDENCE=explicit\nACP_REFRESH_PRECEDENCE=duplicate\nACP_REFRESH_EMPTY=\n").unwrap();
    r.env_files = vec![explicit.to_string_lossy().into_owned()];
    let fresh2 = r.clone_with_fresh_environment();
    let prec2 = fresh2.env_provider().get(&ctx(), "ACP_REFRESH_PRECEDENCE").await;
    let empty = fresh2.env_provider().get(&ctx(), "ACP_REFRESH_EMPTY").await;

    std::env::remove_var("ACP_REFRESH_PRECEDENCE");
    ruagent_support::paths::set_config_dir("");
    assert_eq!(new_key.as_deref(), Some("file"));
    assert!(orig_key.is_none());
    assert_eq!(prec.as_deref(), Some("environment"));
    assert_eq!(prec2.as_deref(), Some("explicit"));
    assert_eq!(empty.as_deref(), Some(""));
}

#[test]
fn test_models_dev_store_is_cached_and_shared_by_clones() {
    let r = RuntimeConfig { env_provider_override: Some(map_env("A", "b")), ..Default::default() };
    let a = r.models_dev_store().unwrap();
    assert!(Arc::ptr_eq(&a, &r.models_dev_store().unwrap()));
    assert!(Arc::ptr_eq(&a, &r.clone_config().models_dev_store().unwrap()));
}

#[test]
fn test_provider_registry_or_default() {
    let r = RuntimeConfig::default();
    let _ = r.provider_registry_or_default();
}
