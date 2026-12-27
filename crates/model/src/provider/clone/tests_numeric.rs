//! Ports of `pkg/model/provider/clone_numeric_test.go`.
//!
//! Deviations from Go:
//! - Go distinguishes integer widths (int8 vs int64) and float32 in
//!   `ProviderOpts`; serde_json numbers are i64/u64/f64 only, so the
//!   `IsType` assertions degrade to exact value preservation (which is the
//!   property that matters across a JSON round trip).
//! - `TestClonePreservesNonFiniteConfigurationScalars` is skipped:
//!   `serde_json::Value` cannot represent NaN/Inf (`Number::from_f64`
//!   returns None), so Go's map-based inf/nan scalars have no Rust
//!   counterpart.
//! - Go mutates a clone's nested value in place to prove isolation from the
//!   source map; Rust hands out shared references over owned deep state, so
//!   the mutation runs on a detached copy and the surviving assertion is
//!   that source and provider are both unchanged.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;

use super::clone;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt, RoutingRule};
use crate::provider::contracts::Config;
use crate::provider::factory::{adapt, Registry};
use crate::provider::options;
use crate::provider::providerutil;
use futures::FutureExt;
use ruagent_core::provider::ModelId;
use serde_json::{json, Value};

type ProviderOpts = BTreeMap<String, Value>;

fn env() -> Arc<dyn crate::config::environment::Provider> {
    Arc::new(MapEnvProvider::default())
}

/// Go `cloneNumericOptions`.
fn clone_numeric_options() -> ProviderOpts {
    [
        ("int64".to_string(), json!(9007199254740993i64)),
        ("uint64".to_string(), json!(u64::MAX)),
        ("int8".to_string(), json!(-7i8)),
        ("float32".to_string(), json!(0.1f32 as f64)),
        ("top_k".to_string(), json!(40u64)),
        (
            "extra_body".to_string(),
            json!({"limit": 9007199254740993i64, "items": [-7i8, 0.1f32 as f64]}),
        ),
    ]
    .into_iter()
    .collect()
}

/// A "test" factory that stores the construction config for model "child"
/// (Go's `instrumentTestProvider` child log), mirroring the Go construction
/// path.
fn storing_factory(
    children: Option<Arc<Mutex<Vec<ModelConfig>>>>,
) -> crate::provider::factory::Factory {
    adapt(move |_ctx, cfg, env, opts| {
        let children = children.clone();
        async move {
            if let Some(children) = &children {
                if cfg.model == "child" {
                    children.lock().unwrap().push(cfg.clone());
                }
            }
            Ok(crate::provider::factory::tests::FakeProvider {
                id: ModelId::new(cfg.provider.clone(), cfg.model.clone()),
                config: Config::new(cfg, options::apply(&opts), env, ""),
            })
        }
        .boxed()
    })
}

// Go TestClonePreservesNumericTypesCumulatively: three chained clones keep
// every numeric value and its JSON type identical to the source.
#[tokio::test]
async fn clone_preserves_numeric_types_cumulatively() {
    let registry = Registry::new([("test".to_string(), storing_factory(None))].into());
    let mut model = ModelConfig::new("test", "base");
    model.provider_opts = clone_numeric_options();
    let source = model.provider_opts.clone();
    let p = registry
        .new_provider(&ruagent_core::Context::background(), &model, env(), vec![])
        .await
        .unwrap();

    let mut p = p;
    for _ in 0..3 {
        let next = clone(&ruagent_core::Context::background(), p, vec![])
            .await
            .unwrap();
        let copied = &next.base_config().model_config.provider_opts;
        assert_eq!(copied, &source);
        for key in source.keys() {
            // JSON type preserved: same variant class for every key.
            match source[key] {
                Value::Number(_) => assert!(
                    matches!(copied[key], Value::Number(_)),
                    "{key}: number lost"
                ),
                ref v => assert_eq!(&copied[key], v),
            }
        }
        assert_eq!(
            providerutil::get_provider_opt_int64(&source, "top_k"),
            providerutil::get_provider_opt_int64(copied, "top_k")
        );
        p = next;
    }

    // Go mutates the clone's nested item in place and asserts the source
    // still holds -7. Rust hands out a shared reference over owned state, so
    // the same mutation runs on a detached copy of the clone's map; what
    // remains observable is that neither the source nor the provider changed.
    let mut detached = p.base_config().model_config.provider_opts.clone();
    detached.get_mut("extra_body").unwrap()["items"][0] = json!(0);
    assert_eq!(detached["extra_body"]["items"][0], json!(0));
    assert_eq!(source["extra_body"]["items"][0], json!(-7));
    assert_eq!(
        p.base_config().model_config.provider_opts["extra_body"]["items"][0],
        json!(-7)
    );
}

// Go TestClonePreservesYAMLNumericTypes: YAML-parsed provider opts keep
// their JSON shapes across clones. Rust deviation: Go's `require.IsType`
// distinguishes uint64 from int64; serde_json holds positive integers as u64
// and negative ones as i64, so the Go type assertions map onto the number
// class (integer vs float) plus the stored width.
#[tokio::test]
async fn clone_preserves_yaml_numeric_types() {
    let yaml = r#"provider: test
model: base
provider_opts:
  big: 9007199254740993
  negative: -5
  fractional: 0.5
  date: 2026-01-01
  quoted_date: "2026-01-01"
  timestamp: 2026-01-01T10:00:00Z
  nested: {items: [9007199254740993, -5, 0.5]}
"#;
    // Go `yaml.Unmarshal`: the config crate's strict decoder is its counterpart.
    let cfg: ModelConfig = ruagent_config::strict::from_slice(yaml.as_bytes()).unwrap();
    let opts = &cfg.provider_opts;
    assert!(
        opts["big"].is_u64(),
        "{} must decode as an unsigned integer",
        opts["big"]
    );
    assert_eq!(opts["big"], json!(9007199254740993u64));
    assert!(
        opts["negative"].is_i64(),
        "{} must decode as a signed integer",
        opts["negative"]
    );
    assert_eq!(opts["negative"], json!(-5i64));
    assert!(
        opts["fractional"].is_f64(),
        "{} must decode as a float",
        opts["fractional"]
    );
    for key in ["date", "quoted_date", "timestamp"] {
        assert!(opts[key].is_string(), "{key} stays a string: {}", opts[key]);
    }
    // Edge case (no Go counterpart): the inline flow-style list keeps its
    // element classes too.
    let items = opts["nested"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items[0].is_u64() && items[1].is_i64() && items[2].is_f64());

    let registry = Registry::new([("test".to_string(), storing_factory(None))].into());
    let p = registry
        .new_provider(&ruagent_core::Context::background(), &cfg, env(), vec![])
        .await
        .unwrap();
    let mut p = p;
    for _ in 0..3 {
        p = clone(&ruagent_core::Context::background(), p, vec![])
            .await
            .unwrap();
        assert_eq!(
            &p.base_config().model_config.provider_opts,
            &cfg.provider_opts
        );
    }
}

// Go TestCloneRoutedPreservesNumericTypes: every reconstructed routed child
// (fallback plus target, once per clone) carries the source's numeric opts.
#[tokio::test]
async fn clone_routed_preserves_numeric_types() {
    let children: Arc<Mutex<Vec<ModelConfig>>> = Arc::default();
    let registry =
        Registry::new([("test".to_string(), storing_factory(Some(children.clone())))].into());
    let source = clone_numeric_options();
    let mut target = ModelConfig::new("test", "child");
    target.provider_opts = source.clone();
    let mut models = std::collections::HashMap::new();
    models.insert("target".to_string(), target);

    let mut cfg = ModelConfig::new("test", "fallback");
    cfg.routing.push(RoutingRule {
        model: "target".into(),
        examples: vec![],
    });
    let p = registry
        .new_with_models(
            &ruagent_core::Context::background(),
            &cfg,
            Some(&models),
            env(),
            vec![],
        )
        .await
        .unwrap();

    let mut p = p;
    for _ in 0..3 {
        p = clone(&ruagent_core::Context::background(), p, vec![])
            .await
            .unwrap();
    }
    let mut children = children.lock().unwrap().clone();
    // One construction (fallback + child) plus three rebuilds: the child
    // appears once per construction, four times total.
    assert_eq!(children.len(), 4);
    for child in &children {
        assert_eq!(&child.provider_opts, &source);
    }
    // Go: mutating children[3] in place leaves children[0] and the source
    // untouched. The logged children are owned snapshots here, so the same
    // in-place mutation applies directly.
    children[3].provider_opts.get_mut("extra_body").unwrap()["limit"] = json!(0);
    assert_eq!(
        children[0].provider_opts["extra_body"]["limit"],
        json!(9007199254740993i64)
    );
    assert_eq!(source["extra_body"]["limit"], json!(9007199254740993i64));
}
