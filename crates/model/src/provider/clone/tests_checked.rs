//! Ports of `pkg/model/provider/clone_checked_test.go`.
//!
//! Deviations from Go:
//! - Go `TestClonePreservesEmbeddingCapability` exercises the
//!   `instrument.go` wrapper (capability carried through a type assertion),
//!   which lands in wave 4 per factory.rs; skipped here.
//! - Go `TestCloneErrors` also probes optional interfaces
//!   (`EmbeddingProvider`, `ConversationCompactor`, `ContextWindowResolver`)
//!   on the failed-clone stand-in. Rust has no interface assertions on the
//!   clone path; the shared parts (error identity, failed stream, sentinel
//!   thinking budget) are ported below. Go's `errors.Is` on the rebuild
//!   failure compares pointer identity; Rust matches on the error text, and
//!   on the `ErrNoRebuilder` type for the missing-rebuilder case.
//! - Go's nil-provider check has no Rust counterpart (`Arc` is never null);
//!   see the clone module header.
//! - Go mutates the clone's `BaseConfig()` in place to prove the original is
//!   untouched; Rust `base_config()` hands out a shared reference over owned
//!   (already deep) state, so that leg is replaced by value-equality
//!   assertions on both sides, before and after the clone chain.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::OnceLock;

use super::clone;
use super::clone_with_options;
use super::CloneError;
use super::ErrNoRebuilder;
use crate::config::environment::MapEnvProvider;
use crate::config::{
    ModelConfig, ModelConfigExt, ProviderConfig, Providers, StructuredOutput, ThinkingBudget,
};
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::factory::Registry;
use crate::provider::options::{self, ModelOptions};
use futures::FutureExt;
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Error};
use serde_json::json;

fn test_config() -> Config {
    Config::new(
        ModelConfig::new("test", "original"),
        ModelOptions::default(),
        Arc::new(MapEnvProvider::default()),
        "",
    )
}

/// Go `require.ErrorAs(err, &cloneErr)`: `clone` surfaces the reconstruction
/// failure as `CloneError` in the error's source chain.
fn as_clone_error<'a>(err: &'a Error, case: &str) -> &'a CloneError {
    match err {
        Error::Other(anyhow_err) => anyhow_err
            .downcast_ref::<CloneError>()
            .unwrap_or_else(|| panic!("{case}: CloneError must wrap the failure: {err}")),
        other => panic!("{case}: unexpected error variant {other:?}"),
    }
}

/// Recursive rebuild function mirroring the Go test's self-referencing
/// closure: each rebuilt provider carries the same rebuilder.
fn recursive_rebuild() -> RebuildProviderFn {
    let cell: Arc<OnceLock<RebuildProviderFn>> = Arc::new(OnceLock::new());
    let rebuild: RebuildProviderFn = {
        let cell = cell.clone();
        Arc::new(move |_ctx, cfg, opts| {
            let Some(inner) = cell.get() else {
                panic!("rebuild cell primed");
            };
            let inner = inner.clone();
            async move {
                let p = crate::provider::factory::tests::FakeProvider {
                    id: ModelId::new(cfg.provider.clone(), cfg.model.clone()),
                    config: Config {
                        rebuild_provider: Some(inner),
                        model_config: cfg,
                        model_options: options::apply(&opts),
                        env: Arc::new(MapEnvProvider::default()),
                        ..Config::new(
                            ModelConfig::default(),
                            ModelOptions::default(),
                            Arc::new(MapEnvProvider::default()),
                            "",
                        )
                    },
                };
                Ok(Arc::new(p) as Arc<dyn ModelProvider>)
            }
            .boxed()
        })
    };
    let _ = cell.set(rebuild.clone());
    rebuild
}

fn fake(config: Config) -> Arc<dyn ModelProvider> {
    Arc::new(crate::provider::factory::tests::FakeProvider {
        id: ModelId::new(
            config.model_config.provider.clone(),
            config.model_config.model.clone(),
        ),
        config,
    })
}

// Go TestCloneErrors: both table rows ("missing" -> ErrNoRebuilder,
// "reconstruction" -> the rebuild failure) surface a CloneError carrying the
// provider ID, and the legacy CloneWithOptions stand-in fails every request
// with that same error while reporting the no-thinking sentinel.
#[tokio::test]
async fn clone_errors_carry_provider_id() {
    let failure: RebuildProviderFn = Arc::new(|_ctx, _cfg, _opts| {
        async { Err(Error::Provider("synthetic rebuild failure".into())) }.boxed()
    });
    for (case, rebuild, missing) in [
        ("missing", None, true),
        ("reconstruction", Some(failure), false),
    ] {
        let original = fake(Config {
            rebuild_provider: rebuild,
            ..test_config()
        });

        let err = clone(&Context::background(), original.clone(), vec![])
            .await
            .err()
            .unwrap_or_else(|| panic!("{case}: clone must fail"));
        let clone_err = as_clone_error(&err, case);
        assert_eq!(clone_err.id, original.id(), "{case}");
        let no_rebuilder = std::error::Error::source(clone_err)
            .and_then(|inner| inner.downcast_ref::<ErrNoRebuilder>())
            .is_some();
        assert_eq!(no_rebuilder, missing, "{case}: wrapped error identity");
        if !missing {
            assert!(
                err.to_string().contains("synthetic rebuild failure"),
                "{case}: {err}"
            );
        }

        // Go: legacy := CloneWithOptions(ctx, original, options.WithNoThinking()).
        let legacy = clone_with_options(
            &Context::background(),
            original.clone(),
            vec![options::with_no_thinking()],
        )
        .await;
        let stream_err = match legacy
            .create_chat_completion_stream(&Context::background(), &[], &[])
            .await
        {
            Ok(_) => panic!("{case}: the failed-clone stand-in must not return a stream"),
            Err(err) => err,
        };
        let stream_clone_err = as_clone_error(&stream_err, case);
        assert_eq!(stream_clone_err.id, original.id(), "{case}");
        let stream_no_rebuilder = std::error::Error::source(stream_clone_err)
            .and_then(|inner| inner.downcast_ref::<ErrNoRebuilder>())
            .is_some();
        assert_eq!(
            stream_no_rebuilder, missing,
            "{case}: stand-in must fail with the clone error"
        );
        let legacy_budget = legacy.base_config().model_config.thinking_budget.as_ref();
        assert!(
            crate::config::budget_is_disabled(legacy_budget),
            "{case}: the stand-in keeps the no-thinking sentinel"
        );
    }
    // Go: Clone(ctx, nil) fails with "nil provider"; Arc is never null here.
}

// Go TestCloneCumulativeOptionsAreIsolated: nested option state is deep
// copied, and chained clones accumulate overrides (structured output and
// gateway cleared, title generation on, last non-zero cap wins, thinking off
// sentinel). Rust deviation: Go mutates the clone's BaseConfig in place to
// prove the original is untouched; Rust `base_config()` hands out a shared
// reference over owned (already deep) state, so the mutation leg is replaced
// by value-equality assertions on both sides.
#[tokio::test]
async fn clone_cumulative_options_are_isolated() {
    let mut provider_opts: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    provider_opts.insert("nested".into(), json!({"value": "original"}));
    let mut model = ModelConfig::new("test", "original");
    model.thinking_budget = Some(ThinkingBudget::tokens(2048));
    model.provider_opts = provider_opts;

    let mut providers = Providers::new();
    providers.insert(
        "custom".into(),
        ProviderConfig {
            thinking_budget: Some(ThinkingBudget::tokens(4096)),
            ..Default::default()
        },
    );
    let base_opts = options::apply(&[
        options::with_gateway("https://gateway.example"),
        options::with_structured_output(Some(StructuredOutput {
            schema: [("nested".to_string(), json!({"type": "string"}))].into(),
            ..Default::default()
        })),
        options::with_providers(providers),
    ]);
    let cfg = Config {
        rebuild_provider: Some(recursive_rebuild()),
        model_config: model,
        model_options: base_opts,
        env: Arc::new(MapEnvProvider::default()),
        ..Config::new(
            ModelConfig::default(),
            ModelOptions::default(),
            Arc::new(MapEnvProvider::default()),
            "",
        )
    };
    let original = fake(cfg);

    let preserved = clone(&Context::background(), original.clone(), vec![])
        .await
        .unwrap();
    let c = preserved.base_config();
    let o = original.base_config();
    // Deep-copied nested state: both sides hold equal, independent values.
    assert_eq!(
        c.model_config.thinking_budget,
        Some(ThinkingBudget::tokens(2048))
    );
    assert_eq!(
        c.model_config.provider_opts["nested"],
        json!({"value": "original"})
    );
    assert_eq!(
        o.model_config.provider_opts["nested"],
        json!({"value": "original"})
    );
    assert_eq!(
        c.model_options.structured_output().unwrap().schema["nested"],
        json!({"type": "string"})
    );
    assert_eq!(
        o.model_options.structured_output().unwrap().schema["nested"],
        json!({"type": "string"})
    );
    assert_eq!(
        c.model_options.providers().unwrap()["custom"].thinking_budget,
        Some(ThinkingBudget::tokens(4096))
    );
    assert_eq!(
        o.model_options.providers().unwrap()["custom"].thinking_budget,
        Some(ThinkingBudget::tokens(4096))
    );

    let first = clone(
        &Context::background(),
        original.clone(),
        vec![
            options::with_structured_output(None),
            options::with_gateway(""),
            options::with_max_tokens(128),
            options::with_no_thinking(),
        ],
    )
    .await
    .unwrap();
    let second = clone(
        &Context::background(),
        first,
        vec![
            options::with_generating_title(),
            options::with_max_tokens(256),
        ],
    )
    .await
    .unwrap();
    let final_cfg = second.base_config();
    assert!(final_cfg.model_options.structured_output().is_none());
    assert!(final_cfg.model_options.gateway().is_empty());
    assert!(final_cfg.model_options.no_thinking());
    assert_eq!(final_cfg.model_config.max_tokens, Some(256));
    assert!(crate::config::budget_is_disabled(
        final_cfg.model_config.thinking_budget.as_ref()
    ));
    // Go re-reads the original after the clone was handed out: two chained
    // clones with overriding options leave its nested state untouched.
    let untouched = original.base_config();
    assert_eq!(
        untouched.model_config.thinking_budget,
        Some(ThinkingBudget::tokens(2048))
    );
    assert_eq!(
        untouched.model_config.provider_opts["nested"],
        json!({"value": "original"})
    );
    assert_eq!(
        untouched.model_options.structured_output().unwrap().schema["nested"],
        json!({"type": "string"})
    );
    assert_eq!(
        untouched.model_options.providers().unwrap()["custom"].thinking_budget,
        Some(ThinkingBudget::tokens(4096))
    );
    assert_eq!(untouched.model_config.max_tokens, None);
}

// Go TestCloneRestrictedRegistryReturnsActionableError: a rebuild that
// dispatches through an empty registry fails with the unknown-provider error
// and still wraps in CloneError.
#[tokio::test]
async fn clone_restricted_registry_returns_actionable_error() {
    let registry = Registry::empty();
    let rebuild: RebuildProviderFn = Arc::new(move |ctx, cfg, opts| {
        let registry = registry.clone();
        let env: Arc<dyn crate::config::environment::Provider> =
            Arc::new(MapEnvProvider::default());
        async move { registry.new_provider(&ctx, &cfg, env, opts).await }.boxed()
    });
    let original = fake(Config {
        rebuild_provider: Some(rebuild),
        ..Config::new(
            ModelConfig::new("google", "claude-sonnet-4-6"),
            ModelOptions::default(),
            Arc::new(MapEnvProvider::default()),
            "",
        )
    });

    let err = clone(&Context::background(), original.clone(), vec![])
        .await
        .err()
        .unwrap();
    assert!(
        err.to_string().contains("unknown provider type \"google\""),
        "{err}"
    );
    // Go: require.ErrorAs(err, &cloneErr).
    let clone_err = as_clone_error(&err, "restricted registry");
    assert_eq!(clone_err.id, original.id());
}
