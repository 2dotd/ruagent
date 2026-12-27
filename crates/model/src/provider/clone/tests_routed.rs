//! Ports of `pkg/model/provider/clone_routed_test.go`.
//!
//! Deviations from Go:
//! - `TestCloneRejectsUncopyableRoutedChild` is skipped: Go rejects
//!   uncopyable child configs with `ErrUncopyableConfig`, which has no Rust
//!   counterpart (owned `ModelConfig` clones are deep and infallible; see
//!   the clone module header). Its `calls == 0` leg ("nothing is
//!   constructed for a child that is never used") survives as the
//!   `unreferenced_routed_models_are_never_constructed` edge case below.
//! - The Go "unused" model entry carrying a `chan int` exists only to prove
//!   unreferenced models are never deep-copied; Rust has no uncopyable
//!   values, so the entry is dropped from the main test and the property is
//!   stated directly by that edge case.
//! - Go mutates each constructed child in place to prove per-child
//!   independence; Rust children are captured clones behind shared
//!   references, and per-child independence is structural (owned deep
//!   state). The isolation legs that survive are the caller-map mutation and
//!   the rebuilder-snapshot legs below.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use super::clone;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt, RoutingRule, ThinkingBudget};
use crate::provider::contracts::Config;
use crate::provider::factory::{adapt, Registry};
use crate::provider::options;
use futures::FutureExt;
use ruagent_core::provider::ModelId;
use ruagent_core::Context;
use serde_json::json;

fn env() -> Arc<dyn crate::config::environment::Provider> {
    Arc::new(MapEnvProvider::default())
}

/// Leaf factory recording every construction config with model "child" (Go's
/// `instrumentTestProvider` child log filters on `cfg.Model == "child"`).
fn logging_factory(log: Arc<Mutex<Vec<ModelConfig>>>) -> crate::provider::factory::Factory {
    adapt(move |_ctx, cfg, env, opts| {
        let log = log.clone();
        async move {
            if cfg.model == "child" {
                log.lock().unwrap().push(cfg.clone());
            }
            Ok(crate::provider::factory::tests::FakeProvider {
                id: ModelId::new(cfg.provider.clone(), cfg.model.clone()),
                config: Config::new(cfg, options::apply(&opts), env, ""),
            })
        }
        .boxed()
    })
}

// Go TestCloneRoutedConfigurationsAreIsolated: routed children snapshot the
// referenced model definitions at construction; later caller-map mutations
// and rebuilds never see them.
#[tokio::test]
async fn clone_routed_configurations_are_isolated() {
    let log: Arc<Mutex<Vec<ModelConfig>>> = Arc::default();
    let registry = Registry::new([("test".to_string(), logging_factory(log.clone()))].into());

    let mut target = ModelConfig::new("test", "child");
    target.name = "named".into();
    target.display_model = "display".into();
    target.thinking_budget = Some(ThinkingBudget::tokens(8192));
    target.max_tokens = Some(16384);
    target
        .provider_opts
        .insert("nested".into(), json!({"value": "initial"}));
    let mut models = HashMap::new();
    models.insert("target".to_string(), target);

    let mut cfg = ModelConfig::new("test", "fallback");
    cfg.routing.push(RoutingRule {
        model: "target".into(),
        examples: vec!["hello".into()],
    });
    let original = registry
        .new_with_models(&Context::background(), &cfg, Some(&models), env(), vec![])
        .await
        .unwrap();

    // Caller mutates its own map after construction.
    let target = models.get_mut("target").unwrap();
    target
        .provider_opts
        .insert("nested".into(), json!({"value": "input changed"}));
    target.thinking_budget = Some(ThinkingBudget::tokens(1));

    let first = clone(
        &Context::background(),
        original,
        vec![options::with_max_tokens(128)],
    )
    .await
    .unwrap();
    let second = clone(&Context::background(), first, vec![]).await.unwrap();

    let children = log.lock().unwrap().clone();
    assert_eq!(children.len(), 3, "original + two clones");
    for (i, child) in children.iter().enumerate() {
        assert_eq!(
            child.provider_opts["nested"],
            json!({"value": "initial"}),
            "child {i} must hold the construction-time snapshot"
        );
        assert_eq!(
            child.thinking_budget,
            Some(ThinkingBudget::tokens(8192)),
            "child {i}"
        );
        if i == 0 {
            assert_eq!(child.max_tokens, Some(16384), "child {i}");
        } else {
            assert_eq!(child.max_tokens, Some(128), "child {i}");
        }
        assert_eq!(child.name, "named", "child {i}");
        assert_eq!(child.display_model, "display", "child {i}");
    }

    // The caller's map carries the mutations; no provider does.
    assert_eq!(
        models["target"].provider_opts["nested"],
        json!({"value": "input changed"})
    );
    assert_eq!(
        models["target"].thinking_budget,
        Some(ThinkingBudget::tokens(1))
    );

    // Replacing the caller's entry must not reach the rebuilder: it replays
    // the captured snapshot.
    models.insert(
        "target".to_string(),
        ModelConfig::new("test", "replacement"),
    );
    let _third = clone(&Context::background(), second, vec![]).await.unwrap();
    let children = log.lock().unwrap().clone();
    assert_eq!(children.len(), 4);
    assert_eq!(children[3].model, "child", "rebuild replays the snapshot");
    assert_eq!(
        children[3].provider_opts["nested"],
        json!({"value": "initial"})
    );
    assert_eq!(
        children[3].thinking_budget,
        Some(ThinkingBudget::tokens(8192))
    );
}

// Edge case ported from Go TestCloneRejectsUncopyableRoutedChild (and the
// "unused" map entry of TestCloneRoutedConfigurationsAreIsolated): Go proves
// with an uncopyable child that a routed model map is never copied wholesale.
// Rust has no uncopyable values, so the surviving property is stated
// directly: an entry no routing rule references never reaches a factory, at
// construction or on clone.
#[tokio::test]
async fn unreferenced_routed_models_are_never_constructed() {
    fn model_counter(seen: Arc<Mutex<Vec<String>>>) -> crate::provider::factory::Factory {
        adapt(move |_ctx, cfg, env, opts| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(cfg.model.clone());
                Ok(crate::provider::factory::tests::FakeProvider {
                    id: ModelId::new(cfg.provider.clone(), cfg.model.clone()),
                    config: Config::new(cfg, options::apply(&opts), env, ""),
                })
            }
            .boxed()
        })
    }
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let registry = Registry::new([("test".to_string(), model_counter(seen.clone()))].into());

    let mut models = HashMap::new();
    models.insert("target".to_string(), ModelConfig::new("test", "child"));
    models.insert(
        "unused".to_string(),
        ModelConfig::new("test", "never-constructed"),
    );
    let mut cfg = ModelConfig::new("test", "fallback");
    cfg.routing.push(RoutingRule {
        model: "target".into(),
        examples: vec![],
    });
    let original = registry
        .new_with_models(&Context::background(), &cfg, Some(&models), env(), vec![])
        .await
        .unwrap();
    // The clone rebuilds once more through the same factory snapshot.
    clone(&Context::background(), original, vec![])
        .await
        .unwrap();

    let seen = seen.lock().unwrap().clone();
    assert!(
        !seen.iter().any(|model| model == "never-constructed"),
        "unreferenced model must never reach a factory: {seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|model| *model == "child").count(),
        2,
        "the routed child is built once per construction: {seen:?}"
    );
}
