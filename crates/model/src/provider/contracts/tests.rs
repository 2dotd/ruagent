//! Port of `pkg/model/provider/base/base_test.go` (5 test fns) and
//! `track_usage_test.go` (1 test fn): the `contracts::Config` methods Go
//! hosts on `base.Config` (`base.go` aliases `Config = contracts.Config`;
//! the method bodies live in `contracts/contracts.go:76-119`).
//!
//! Deviations from Go:
//! - Go's `ToolCallSupport`/`ImageOutputEnabled` thread a `context.Context`
//!   for models.dev cancellation; RU's store lookup is synchronous and
//!   in-memory, so the thin methods take no ctx.
//! - Go builds catalogue stores with `modelsdev.NewDatabaseStore`; RU uses
//!   the in-memory `Store` with the same entries.
//! - `tool_call_support`/`image_output_enabled` are new thin methods on
//!   `contracts::Config` delegating to `modelinfo::resolve_tool_call_support`
//!   / `resolve_output_image` (Go contracts.go:91-101); the other four
//!   methods already existed on the Rust `Config`.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::config::environment::{self, MapEnvProvider};
use crate::config::{
    CapabilitiesConfig, ModelConfig, ModelConfigExt, OutputCapabilitiesConfig,
};
use crate::modelinfo::{CapsOverride, ToolCallSupport};
use crate::modelsdev::{new_id, Modalities, Model, Store};
use crate::provider::contracts::Config;
use crate::provider::options::{self, ModelOptions};

/// Go's `Config` literals carry a zero env; RU's `Config::new` requires one.
/// None of the ported methods read it.
fn env() -> Arc<dyn environment::Provider> {
    Arc::new(MapEnvProvider::default())
}

/// `options.Apply` with or without a models.dev store (Go `ModelOptions`).
fn model_opts(store: Option<Arc<Store>>) -> ModelOptions {
    match store {
        Some(s) => options::apply(&[options::with_models_dev_store(s)]),
        None => options::apply(&[]),
    }
}

/// Go `modelsdev.NewDatabaseStore` → RU's in-memory `Store`.
fn store_with(entries: &[(&str, &str, Model)]) -> Arc<Store> {
    let mut store = Store::new();
    for (provider, model, m) in entries {
        store = store.with_model(new_id(provider, model), m.clone());
    }
    Arc::new(store)
}

/// `ModelConfig` with extra `provider_opts` entries (Go struct literals).
fn cfg_with(provider: &str, model: &str, extra: &[(&str, Value)]) -> ModelConfig {
    let mut cfg = ModelConfig::new(provider, model);
    for (k, v) in extra {
        cfg.provider_opts.insert((*k).to_owned(), v.clone());
    }
    cfg
}

/// Port of track_usage_test.go TestTrackUsageEnabled (3 subcases).
#[test]
fn track_usage_enabled_table() {
    // Defaults to on when unset.
    let c = Config::new(ModelConfig::default(), model_opts(None), env(), "");
    assert!(c.track_usage_enabled(), "unset must default to on");

    // Explicit true.
    let cfg = ModelConfig {
        track_usage: Some(true),
        ..Default::default()
    };
    let c = Config::new(cfg, model_opts(None), env(), "");
    assert!(c.track_usage_enabled(), "explicit true");

    // Explicit false disables.
    let cfg = ModelConfig {
        track_usage: Some(false),
        ..Default::default()
    };
    let c = Config::new(cfg, model_opts(None), env(), "");
    assert!(!c.track_usage_enabled(), "explicit false disables");
}

/// Port of base_test.go TestConfigCapsOverride (4 subcases).
#[test]
fn config_caps_override() {
    // Nil when config declares no capabilities.
    let c = Config::new(
        ModelConfig::new("openai", "gpt-4o"),
        model_opts(None),
        env(),
        "",
    );
    assert!(c.caps_override().is_none(), "no declared capabilities");

    // Mirrors the declared capabilities.
    let mut cfg = ModelConfig::new("ollama", "llava");
    cfg.capabilities = Some(CapabilitiesConfig {
        image: true,
        pdf: false,
        ..Default::default()
    });
    let c = Config::new(cfg, model_opts(None), env(), "");
    assert_eq!(
        c.caps_override(),
        Some(CapsOverride {
            image: true,
            pdf: false,
            audio: false,
            video: false,
        }),
        "declared capabilities mirror"
    );

    // Mirrors declared audio/video capabilities.
    let mut cfg = ModelConfig::new("vision-proxy", "gemini-2.5-pro");
    cfg.capabilities = Some(CapabilitiesConfig {
        image: true,
        pdf: true,
        audio: true,
        video: true,
    });
    let c = Config::new(cfg, model_opts(None), env(), "");
    assert_eq!(
        c.caps_override(),
        Some(CapsOverride {
            image: true,
            pdf: true,
            audio: true,
            video: true,
        }),
        "audio/video mirror"
    );

    // Omitted audio/video default to false.
    let mut cfg = ModelConfig::new("ollama", "llava");
    cfg.capabilities = Some(CapabilitiesConfig {
        image: true,
        pdf: false,
        ..Default::default()
    });
    let c = Config::new(cfg, model_opts(None), env(), "");
    let got = c.caps_override().expect("declared");
    assert!(!got.audio && !got.video, "omitted audio/video default to false");
}

/// Port of base_test.go TestConfigToolCallSupport: the catalogue's
/// `tool_call` flag decides. Plus edges Go doesn't cover (flag absent,
/// store miss, no store).
#[test]
fn config_tool_call_support() {
    let store = store_with(&[
        (
            "google",
            "tool-model",
            Model {
                tool_call: true,
                ..Default::default()
            },
        ),
        ("google", "text-model", Model::default()),
    ]);
    let c = Config::new(
        ModelConfig::new("google", "tool-model"),
        model_opts(Some(store.clone())),
        env(),
        "",
    );
    assert_eq!(c.tool_call_support(), ToolCallSupport::Supported);

    // Edge: a catalogue hit without tool_call is Unsupported.
    let c = Config::new(
        ModelConfig::new("google", "text-model"),
        model_opts(Some(store)),
        env(),
        "",
    );
    assert_eq!(c.tool_call_support(), ToolCallSupport::Unsupported);

    // Edge: a store miss — and a missing store — stay Unknown.
    let c = Config::new(
        ModelConfig::new("google", "not-in-catalogue"),
        model_opts(None),
        env(),
        "",
    );
    assert_eq!(c.tool_call_support(), ToolCallSupport::Unknown);
}

/// Port of base_test.go TestConfigImageOutputEnabled (3 table rows).
/// Plus edges Go doesn't cover (empty block defers to the catalogue;
/// unknown model without a store stays disabled).
#[test]
fn config_image_output_enabled_table() {
    let store = store_with(&[
        (
            "google",
            "image-model",
            Model {
                modalities: Modalities {
                    output: ["text", "image"].iter().map(|o| (*o).to_string()).collect(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
    ]);

    // Catalogue fallback: no output_capabilities block.
    let c = Config::new(
        ModelConfig::new("google", "image-model"),
        model_opts(Some(store.clone())),
        env(),
        "",
    );
    assert!(c.image_output_enabled(), "catalogue fallback");

    // Explicit true.
    let mut cfg = ModelConfig::new("google", "image-model");
    cfg.output_capabilities = Some(OutputCapabilitiesConfig {
        image: Some(true),
    });
    let c = Config::new(cfg, model_opts(Some(store.clone())), env(), "");
    assert!(c.image_output_enabled(), "explicit true");

    // Explicit false.
    let mut cfg = ModelConfig::new("google", "image-model");
    cfg.output_capabilities = Some(OutputCapabilitiesConfig {
        image: Some(false),
    });
    let c = Config::new(cfg, model_opts(Some(store.clone())), env(), "");
    assert!(!c.image_output_enabled(), "explicit false");

    // Edge: an omitted Image flag (empty block) falls back to the catalogue.
    let mut cfg = ModelConfig::new("google", "image-model");
    cfg.output_capabilities = Some(OutputCapabilitiesConfig::default());
    let c = Config::new(cfg, model_opts(Some(store)), env(), "");
    assert!(c.image_output_enabled(), "empty block defers to catalogue");

    // Edge: a model missing from a missing store is disabled.
    let c = Config::new(
        ModelConfig::new("google", "no-such-model"),
        model_opts(None),
        env(),
        "",
    );
    assert!(!c.image_output_enabled(), "unknown model stays disabled");
}

/// Port of base_test.go TestConfigNativeToolSearchEnabled (10 table rows).
/// Go's `Config{ModelConfig: tt.cfg}` carries a zero resolved endpoint; RU's
/// fourth `Config::new` argument is that endpoint ("" on every row).
#[test]
fn config_native_tool_search_enabled_table() {
    let mut custom_base = cfg_with("openai", "gpt-5.4", &[("native_tool_search", json!(true))]);
    custom_base.base_url = "https://vllm.internal/v1".into();

    let rows: Vec<(&str, ModelConfig, bool)> = vec![
        ("off by default", cfg_with("openai", "gpt-5.4", &[]), false),
        (
            "opted in on a verified model",
            cfg_with("openai", "gpt-5.4", &[("native_tool_search", json!(true))]),
            true,
        ),
        (
            "explicit false",
            cfg_with("openai", "gpt-5.4", &[("native_tool_search", json!(false))]),
            false,
        ),
        (
            "non-bool ignored",
            cfg_with(
                "openai",
                "gpt-5.4",
                &[("native_tool_search", json!("true"))],
            ),
            false,
        ),
        (
            "unsupported model",
            cfg_with("openai", "gpt-5.2", &[("native_tool_search", json!(true))]),
            false,
        ),
        (
            "chatgpt backend excluded",
            cfg_with(
                "chatgpt",
                "gpt-5.4",
                &[
                    ("native_tool_search", json!(true)),
                    ("supports_deferred_tools", json!(true)),
                ],
            ),
            false,
        ),
        (
            "custom provider excluded",
            cfg_with(
                "proxy",
                "gpt-5.4",
                &[
                    ("native_tool_search", json!(true)),
                    ("supports_deferred_tools", json!(true)),
                ],
            ),
            false,
        ),
        ("custom base_url excluded", custom_base, false),
        (
            "explicit chat completions excluded",
            cfg_with(
                "openai",
                "gpt-5.4",
                &[
                    ("native_tool_search", json!(true)),
                    ("api_type", json!("openai_chatcompletions")),
                ],
            ),
            false,
        ),
        (
            "explicit responses allowed",
            cfg_with(
                "openai",
                "gpt-5.4",
                &[
                    ("native_tool_search", json!(true)),
                    ("api_type", json!("openai_responses")),
                ],
            ),
            true,
        ),
    ];
    for (name, cfg, want) in rows {
        let c = Config::new(cfg, model_opts(None), env(), "");
        assert_eq!(c.native_tool_search_enabled(), want, "{name}");
    }
}

/// Port of base_test.go TestConfigNativeToolSearchEnabled_ResolvedBaseURL:
/// the resolved endpoint counts like base_url — OPENAI_BASE_URL also reaches
/// an OpenAI-compatible server. The default endpoint keeps hosted tool search.
#[test]
fn config_native_tool_search_enabled_resolved_base_url() {
    let cfg = cfg_with("openai", "gpt-5.4", &[("native_tool_search", json!(true))]);

    let c = Config::new(cfg.clone(), model_opts(None), env(), "http://127.0.0.1:1234");
    assert!(
        !c.native_tool_search_enabled(),
        "resolved custom endpoint excludes"
    );

    let c = Config::new(cfg, model_opts(None), env(), "https://api.openai.com/v1");
    assert!(c.native_tool_search_enabled(), "default endpoint keeps");
}
