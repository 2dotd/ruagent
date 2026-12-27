//! Ports of `pkg/model/provider/clone_merge_test.go` (6 funcs), plus one
//! edge case for Go's nil-opt skip.
//!
//! Deviations from Go: `mergeCloneOptions` is infallible in Rust (see the
//! clone module header), so the Go `err` return value has no counterpart.

use std::sync::Arc;

use super::clone_with_options;
use super::merge_clone_options;
use crate::config::environment::MapEnvProvider;
use crate::config::{ModelConfig, ModelConfigExt, ThinkingBudget};
use crate::provider::contracts::{Config, ModelProvider, RebuildProviderFn};
use crate::provider::options::{self, ModelOptions};
use futures::FutureExt;
use ruagent_core::chat::Message;
use ruagent_core::provider::ModelId;
use ruagent_core::{Context, Error};

fn cfg_with(model: ModelConfig, opts: ModelOptions) -> Config {
    Config::new(model, opts, Arc::new(MapEnvProvider::default()), "")
}

// Go TestMergeCloneOptions_NoOverrides: untouched MaxTokens and
// ThinkingBudget, and no base opts plus no overrides yields an empty merged
// slice.
#[test]
fn merge_no_overrides() {
    let mut model = ModelConfig::new("openai", "gpt-4o");
    model.max_tokens = Some(8192);
    model.thinking_budget = Some(ThinkingBudget::effort("high"));
    let cfg = cfg_with(model, ModelOptions::default());

    let (got, merged_opts) = merge_clone_options(&cfg, &[]);

    assert_eq!(
        got.max_tokens,
        Some(8192),
        "MaxTokens should be untouched when no overrides"
    );
    assert_eq!(
        got.thinking_budget,
        Some(ThinkingBudget::effort("high")),
        "ThinkingBudget should be preserved"
    );
    assert!(
        merged_opts.is_empty(),
        "no base opts and no overrides -> empty merged slice"
    );
}

// Go TestMergeCloneOptions_MaxTokensOverride: an explicit cap wins, and the
// merged slice re-derived from the applied options carries exactly one cap.
#[test]
fn merge_max_tokens_override() {
    let mut model = ModelConfig::new("openai", "gpt-4o");
    model.max_tokens = Some(8192);
    let cfg = cfg_with(model, ModelOptions::default());

    let (got, merged_opts) = merge_clone_options(&cfg, &[options::with_max_tokens(2048)]);

    assert_eq!(
        got.max_tokens,
        Some(2048),
        "MaxTokens should follow explicit override"
    );
    assert_eq!(
        merged_opts.len(),
        1,
        "user-supplied option should appear in mergedOpts"
    );
    assert_eq!(options::apply(&merged_opts).max_tokens(), 2048);
}

// Go TestMergeCloneOptions_NoThinking: WithNoThinking writes the disabled
// sentinel rather than nil so a later applyProviderDefaults pass cannot
// revive a provider-level thinking_budget.
#[test]
fn merge_no_thinking() {
    let model = ModelConfig {
        provider: "openai".into(),
        model: "o3-mini".into(),
        thinking_budget: Some(ThinkingBudget::effort("medium")),
        ..Default::default()
    };
    let cfg = cfg_with(model, ModelOptions::default());

    let (got, _) = merge_clone_options(&cfg, &[options::with_no_thinking()]);

    let budget = got
        .thinking_budget
        .expect("WithNoThinking must write the disabled sentinel, not nil");
    assert!(
        budget.is_disabled(),
        "WithNoThinking must write a sentinel that IsDisabled() recognises so applyModelDefaults normalises it back to nil"
    );
}

// Go TestMergeCloneOptions_PreservesBaseOptions: base ModelOptions are
// reconstituted as Opts ahead of user-supplied overrides; all three flags
// survive the replay.
#[test]
fn merge_preserves_base_options() {
    let base_opts = options::apply(&[
        options::with_gateway("https://gw.example.com"),
        options::with_generating_title(),
    ]);
    let cfg = cfg_with(ModelConfig::new("openai", "gpt-4o"), base_opts);

    let (_, merged_opts) = merge_clone_options(&cfg, &[options::with_max_tokens(1024)]);

    // Replay the merged opts and check all three flags survived.
    let probe = options::apply(&merged_opts);
    assert_eq!(probe.gateway(), "https://gw.example.com");
    assert!(probe.generating_title());
    assert_eq!(probe.max_tokens(), 1024);
}

// Go TestMergeCloneOptions_LaterOverridesWin: the documented "later opts take
// precedence" contract — a user-supplied MaxTokens overrides the base one.
#[test]
fn merge_later_overrides_win() {
    let base_opts = options::apply(&[options::with_max_tokens(512)]);
    let cfg = cfg_with(ModelConfig::new("openai", "gpt-4o"), base_opts);

    let (got, _) = merge_clone_options(&cfg, &[options::with_max_tokens(4096)]);

    assert_eq!(
        got.max_tokens,
        Some(4096),
        "later opt must override earlier opt"
    );
}

// Go TestCloneWithOptions_ErrorProvider: a legacy clone must expose
// reconstruction failures. Rust deviation: Go asserts NotSame(original, got)
// via pointer identity; Rust checks the failed-clone stand-in replaced the
// original provider (a different concrete type behind the same trait).
#[tokio::test]
async fn clone_with_options_error_provider() {
    let fail: RebuildProviderFn = Arc::new(|_ctx, _cfg, _opts| {
        async { Err(Error::Provider("rebuild failed".into())) }.boxed()
    });
    let original: Arc<dyn ModelProvider> =
        Arc::new(crate::provider::factory::tests::FakeProvider {
            id: ModelId::new("test", "original"),
            config: Config {
                rebuild_provider: Some(fail),
                ..cfg_with(
                    ModelConfig::new("test", "original"),
                    ModelOptions::default(),
                )
            },
        });

    let got = clone_with_options(
        &Context::background(),
        original.clone(),
        vec![options::with_max_tokens(2048)],
    )
    .await;

    assert!(
        !Arc::ptr_eq(&got, &original),
        "the failed-clone stand-in must replace the original provider"
    );
    assert!(
        !got.as_any()
            .is::<crate::provider::factory::tests::FakeProvider>(),
        "the stand-in must not be the original provider"
    );
    let err = got
        .create_chat_completion_stream(&Context::background(), &[Message::user("hi")], &[])
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("rebuild failed"), "{err}");
}

// Edge case (no Go counterpart): Go skips nil opts when it collects the
// explicit cap. A `None` entry in the Rust slice is neither a cap override
// nor a no-thinking request, so the base cap survives it untouched.
#[test]
fn merge_skips_none_opts() {
    let base_opts = options::apply(&[options::with_max_tokens(512)]);
    let cfg = cfg_with(ModelConfig::new("openai", "gpt-4o"), base_opts);

    let (got, merged_opts) = merge_clone_options(&cfg, &[None, None]);

    assert_eq!(got.max_tokens, Some(512));
    let merged = options::apply(&merged_opts);
    assert_eq!(merged.max_tokens(), 512);
    assert!(!merged.no_thinking());
}
