//! Port of docker-agent `pkg/runtime/modelcatalog` — the wire types and the
//! pure helpers of `catalog.go`.
//!
//! Ported: `ModelChoice`, `SessionModelsResponse`, `DecorateModelChoices`,
//! `isEmbeddingModel`, `mapModelsDevProvider`, `deliverableInputModalities`.
//!
//! Deferred (blocked on pieces owned by other crates — see
//! `docs/port/runtime.md` "Seams"):
//! - `Config` / `Store` / `Catalog` and `AvailableModels`: `Store::GetDatabase`
//!   needs `modelsdev::Database`, `applyCatalogMetadata` needs
//!   `modelsdev::Model::{Family, Cost}` (ru-model/ru-platform owns modelsdev).
//! - `getAvailableProviders`: needs `config::DiscoveryAvailableProviders`
//!   (ru-config does not have it yet).
//! - `discovery_cache.go`, `dmr_models.go`, `gateway_models.go`: built on the
//!   Catalog above; gateway discovery also needs the models-gateway client.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Go `modelcatalog.ModelChoice`.
///
/// JSON tags are part of the public wire format used by
/// `GET /api/sessions/:id/models`; renaming a tag is a breaking change.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelChoice {
    /// The display name (config key).
    #[serde(default)]
    pub name: String,
    /// The model reference used internally (e.g., "my_model" or "openai/gpt-4o").
    #[serde(rename = "ref", default)]
    pub r#ref: String,
    /// The provider name (e.g., "openai", "anthropic").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// The specific model name (e.g., "gpt-4o", "claude-sonnet-4-0").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// This is the agent's configured default model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// This is the currently active model for the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_current: bool,
    /// This is a custom model from the session history (not from config).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_custom: bool,
    /// This is a model from the models.dev catalog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_catalog: bool,

    // Local model metadata reported by Docker Model Runner.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub architecture: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parameters: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quantization: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,

    // The fields below are populated (best-effort) from the models.dev
    // catalog. They are optional and may all be zero/empty when no
    // catalog entry is found for the model.
    /// The model family (e.g., "claude", "gpt").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// The price (in USD) per 1M input tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub input_cost: f64,
    /// The price (in USD) per 1M output tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub output_cost: f64,
    /// The price (in USD) per 1M cached input tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub cache_read_cost: f64,
    /// The price (in USD) per 1M cache-write tokens.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub cache_write_cost: f64,
    /// The maximum context window size in tokens.
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub context_limit: i64,
    /// The maximum number of tokens the model can produce in a single
    /// response.
    #[serde(default, skip_serializing_if = "is_zero_i")]
    pub output_limit: i64,
    /// The input modalities supported by the model (e.g., "text", "image",
    /// "audio").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<String>,
    /// The output modalities the model can produce.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<String>,
}

fn is_zero_f(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_i(v: &i64) -> bool {
    *v == 0
}

/// Go `modelcatalog.SessionModelsResponse`. `current_model_ref` is the active
/// override for the named agent (empty when the agent is using its configured
/// default).
///
/// Deviation: Go serializes a nil `Models` slice as `null`; the Rust port
/// always emits `[]`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionModelsResponse {
    #[serde(default)]
    pub agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_model_ref: String,
    #[serde(default)]
    pub models: Vec<ModelChoice>,
}

/// Go `DecorateModelChoices`: marks the active selection with `is_current`
/// and appends any custom (provider/model) refs from the session history that
/// the runtime does not already expose. It is used by every consumer that
/// wants to render a model picker (the TUI App, the HTTP
/// `/sessions/:id/models` endpoint, …) so they all agree on which entry is
/// current and what the final list looks like.
///
/// `current_ref` is the model override active for the agent ("" when none),
/// and `custom_refs` is the session's CustomModelsUsed history.
///
/// The input slice is never mutated (taken by shared reference): callers can
/// safely pass a slice that is shared with or backed by an internal cache.
pub fn decorate_model_choices(
    models: &[ModelChoice],
    current_ref: &str,
    custom_refs: &[String],
) -> Vec<ModelChoice> {
    // Defensive copy: AvailableModels implementations may return a slice
    // backed by an internal cache. Mutating its is_current flag in place
    // would leak picker state across sessions/agents.
    let mut result = Vec::with_capacity(models.len() + custom_refs.len() + 1);
    result.extend_from_slice(models);

    let mut existing_refs: HashSet<String> = HashSet::new();
    for m in &result {
        existing_refs.insert(m.r#ref.clone());
    }

    let mut current_found = current_ref.is_empty();
    for m in &mut result {
        if !current_ref.is_empty() {
            if m.r#ref == current_ref {
                m.is_current = true;
                current_found = true;
            }
        } else {
            m.is_current = m.is_default;
        }
    }

    for r in custom_refs {
        if !existing_refs.insert(r.clone()) {
            continue;
        }
        let (prov, name) = cut_ref(r);
        let is_current = r == current_ref;
        if is_current {
            current_found = true;
        }
        result.push(ModelChoice {
            name: r.clone(),
            r#ref: r.clone(),
            provider: prov.into(),
            model: name.into(),
            is_current,
            is_custom: true,
            ..Default::default()
        });
    }

    // If the override points at an inline provider/model not in the
    // runtime's list nor in the session's history, fabricate a synthetic
    // choice so the picker can still highlight the active selection.
    if !current_found && current_ref.contains('/') {
        let (prov, name) = cut_ref(current_ref);
        result.push(ModelChoice {
            name: current_ref.into(),
            r#ref: current_ref.into(),
            provider: prov.into(),
            model: name.into(),
            is_current: true,
            is_custom: true,
            ..Default::default()
        });
    }

    result
}

/// Go `strings.Cut(ref, "/")`: split at the first slash; a ref without one
/// keeps the whole string as the provider and an empty model.
fn cut_ref(r: &str) -> (&str, &str) {
    match r.split_once('/') {
        Some((prov, name)) => (prov, name),
        None => (r, ""),
    }
}

/// Go `isEmbeddingModel`: embedding models are not suitable for chat, keyed
/// off the family or name fields from models.dev.
pub fn is_embedding_model(family: &str, name: &str) -> bool {
    family.to_lowercase().contains("embed") || name.to_lowercase().contains("embed")
}

/// Go `mapModelsDevProvider`: maps a models.dev provider ID to a docker
/// agent provider name; returns the name and whether it's supported. Uses
/// catalog metadata to include providers that need no endpoint configuration.
pub fn map_models_dev_provider(provider_id: &str) -> (String, bool) {
    if ruagent_platform::catalog::is_catalog_provider(provider_id) {
        (provider_id.to_string(), true)
    } else {
        (String::new(), false)
    }
}

/// Go `deliverableInputModalities`: a copy of the models.dev input modalities
/// without those the provider's catalog entry marks unsupported, so the
/// picker never advertises an attachment the request would drop.
///
/// Deviation: Go compares with `strings.EqualFold` (Unicode); modalities are
/// ASCII, so the port uses `eq_ignore_ascii_case`.
pub fn deliverable_input_modalities(provider_id: &str, input: &[String]) -> Vec<String> {
    let unsupported = &ruagent_platform::catalog::lookup(provider_id).unsupported_input_modalities;
    input
        .iter()
        .filter(|m| !unsupported.iter().any(|u| u.eq_ignore_ascii_case(m)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(name: &str, r#ref: &str) -> ModelChoice {
        ModelChoice {
            name: name.into(),
            r#ref: r#ref.into(),
            ..Default::default()
        }
    }

    // Go TestDecorateModelChoices/"default marked current when no override is set".
    #[test]
    fn decorate_default_marked_current_when_no_override_is_set() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                choice("other", "openai/gpt-4o"),
            ],
            "",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert!(
            got[0].is_current,
            "the IsDefault model must be marked IsCurrent when no override is set"
        );
        assert!(!got[1].is_current);
    }

    // Go TestDecorateModelChoices/"override matching a known choice marks it current".
    #[test]
    fn decorate_override_matching_a_known_choice_marks_it_current() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                choice("other", "openai/gpt-4o"),
            ],
            "openai/gpt-4o",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert!(
            !got[0].is_current,
            "default must not be marked current when an override is active"
        );
        assert!(got[1].is_current);
    }

    // Go TestDecorateModelChoices/"synthesizes choice for inline override not in list".
    #[test]
    fn decorate_synthesizes_choice_for_inline_override_not_in_list() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            }],
            "anthropic/claude-sonnet-4-0",
            &[],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].r#ref, "anthropic/claude-sonnet-4-0");
        assert_eq!(got[1].provider, "anthropic");
        assert_eq!(got[1].model, "claude-sonnet-4-0");
        assert!(got[1].is_current);
        assert!(got[1].is_custom);
    }

    // Go TestDecorateModelChoices/"appends custom refs from session history".
    #[test]
    fn decorate_appends_custom_refs_from_session_history() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            }],
            "",
            &[
                "openai/gpt-4o".to_string(),
                "anthropic/claude-sonnet-4-0".to_string(),
            ],
        );
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].r#ref, "openai/gpt-4o-mini");
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
        assert!(got[1].is_custom);
        assert_eq!(got[2].r#ref, "anthropic/claude-sonnet-4-0");
        assert!(got[2].is_custom);
    }

    // Go TestDecorateModelChoices/"does not duplicate custom ref already in list".
    #[test]
    fn decorate_does_not_duplicate_custom_ref_already_in_list() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o".into(),
                is_default: true,
                ..Default::default()
            }],
            "",
            &["openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].r#ref, "openai/gpt-4o");
    }

    // Go TestDecorateModelChoices/"non-provider override does not synthesize
    // a fabricated choice": "my_model" is a config key (no slash); when not
    // in the runtime's list we should NOT fabricate a choice for it because
    // we have no provider/model breakdown to display.
    #[test]
    fn decorate_non_provider_override_does_not_synthesize_a_fabricated_choice() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "default".into(),
                is_default: true,
                ..Default::default()
            }],
            "my_model",
            &[],
        );
        assert_eq!(got.len(), 1);
        assert!(
            !got[0].is_current,
            "default must not be marked current when override is unknown"
        );
    }

    // Go TestDecorateModelChoices/"custom ref matching the active override is marked current".
    #[test]
    fn decorate_custom_ref_matching_the_active_override_is_marked_current() {
        let got = decorate_model_choices(
            &[ModelChoice {
                name: "default".into(),
                r#ref: "default".into(),
                is_default: true,
                ..Default::default()
            }],
            "openai/gpt-4o",
            &["openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 2);
        assert!(!got[0].is_current);
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
        assert!(got[1].is_current);
        assert!(got[1].is_custom);
    }

    // Go TestDecorateModelChoices/"does not mutate the input slice":
    // AvailableModels implementations may return a slice backed by an
    // internal cache; mutating its IsCurrent flag in place would leak
    // state across sessions. The function must therefore never modify
    // the input slice or its underlying array.
    #[test]
    fn decorate_does_not_mutate_the_input_slice() {
        let input = vec![
            ModelChoice {
                name: "default".into(),
                r#ref: "openai/gpt-4o-mini".into(),
                is_default: true,
                ..Default::default()
            },
            choice("other", "openai/gpt-4o"),
        ];
        let orig = input.clone();

        let _ = decorate_model_choices(
            &input,
            "openai/gpt-4o",
            &["anthropic/claude-sonnet-4-0".to_string()],
        );

        assert_eq!(
            orig, input,
            "decorate_model_choices must not modify the input slice"
        );
    }

    // Edge cases beyond the Go suite:

    // Duplicate refs within the custom history are appended once (Go's
    // existingRefs gate covers both list membership and intra-list repeats).
    #[test]
    fn decorate_dedupes_repeated_custom_refs() {
        let got = decorate_model_choices(
            &[choice("default", "openai/gpt-4o-mini")],
            "",
            &["openai/gpt-4o".to_string(), "openai/gpt-4o".to_string()],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].r#ref, "openai/gpt-4o");
    }

    // A stale is_current on a non-default input entry is cleared when no
    // override is set (the decoration rewrites every entry's flag).
    #[test]
    fn decorate_rewrites_stale_is_current_flags() {
        let got = decorate_model_choices(
            &[
                ModelChoice {
                    name: "default".into(),
                    r#ref: "openai/gpt-4o-mini".into(),
                    is_default: true,
                    ..Default::default()
                },
                ModelChoice {
                    name: "other".into(),
                    r#ref: "openai/gpt-4o".into(),
                    is_current: true, // stale from another agent/session
                    ..Default::default()
                },
            ],
            "",
            &[],
        );
        assert!(
            got[0].is_current,
            "the default follows the empty-override rule"
        );
        assert!(
            !got[1].is_current,
            "stale current must not survive the rewrite"
        );
    }

    // Refs with multiple slashes cut at the first slash (Go strings.Cut).
    #[test]
    fn decorate_multi_slash_ref_cuts_at_first_slash() {
        let got = decorate_model_choices(&[], "infer/acp/anthropic/claude", &[]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].provider, "infer");
        assert_eq!(got[0].model, "acp/anthropic/claude");
        assert!(got[0].is_current);
        assert!(got[0].is_custom);
    }

    // Ref matching is exact (Go `==`), never case-insensitive.
    #[test]
    fn decorate_ref_matching_is_case_sensitive() {
        let got = decorate_model_choices(&[choice("other", "openai/gpt-4o")], "OpenAI/GPT-4o", &[]);
        assert_eq!(got.len(), 2);
        assert!(!got[0].is_current, "case-different override must not match");
        assert!(
            got[1].is_current,
            "the synthesized exact-match entry is current"
        );
        assert_eq!(got[1].provider, "OpenAI");
    }

    // Go TestIsEmbeddingModel.
    #[test]
    fn is_embedding_model_table() {
        let cases = [
            // Family-based detection
            ("text-embedding", "Text Embedding 3 Large", true),
            ("cohere-embed", "Embed v4.0", true),
            ("mistral-embed", "Mistral Embed", true),
            ("gemini-embedding", "Gemini Embedding", true),
            // Name-based fallback (empty family)
            ("", "Text Embedding 3 Large", true),
            ("", "Mistral Embed", true),
            // Non-embedding models
            ("gpt", "GPT-4o", false),
            ("claude-sonnet", "Claude Sonnet 4", false),
            ("llama", "Llama 3.1 70B", false),
            ("", "GPT-4o", false),
        ];
        for (family, model, want) in cases {
            assert_eq!(
                is_embedding_model(family, model),
                want,
                "{family:?}/{model:?}"
            );
        }
    }

    // Go TestMapModelsDevProvider.
    #[test]
    fn map_models_dev_provider_table() {
        let cases = [
            ("openai", "openai", true),
            ("anthropic", "anthropic", true),
            ("google", "google", true),
            ("mistral", "mistral", true),
            ("xai", "xai", true),
            ("amazon-bedrock", "amazon-bedrock", true),
            ("unsupported-provider", "", false),
            ("cohere", "", false),
        ];
        for (provider_id, want_provider, want_support) in cases {
            let (got_provider, got_support) = map_models_dev_provider(provider_id);
            assert_eq!(got_provider, want_provider, "{provider_id}");
            assert_eq!(got_support, want_support, "{provider_id}");
        }
    }

    // Go TestCatalogMetadata_OmitsUnsupportedInputModalities (portable part:
    // the metadata application itself needs modelsdev::Model::{Family, Cost},
    // which do not exist yet). The "infer" catalog entry excludes "video",
    // "google" excludes nothing, and an unknown provider has zero metadata.
    #[test]
    fn deliverable_input_modalities_filters_unsupported() {
        let all: Vec<String> = ["text", "image", "video", "audio", "pdf"]
            .iter()
            .map(|s| s.to_string())
            .collect();

        assert_eq!(
            deliverable_input_modalities("infer", &all),
            vec!["text", "image", "audio", "pdf"],
            "infer must drop the unsupported video modality"
        );
        assert_eq!(
            deliverable_input_modalities("google", &all),
            all,
            "google carries no unsupported modalities"
        );

        // The source slice is never mutated (the models.dev entry itself is
        // left untouched, as in Go).
        let src = all.clone();
        let _ = deliverable_input_modalities("no-such-provider", &src);
        assert_eq!(src, all);
        assert_eq!(
            deliverable_input_modalities("no-such-provider", &all),
            all,
            "unknown providers have zero metadata and keep every modality"
        );
    }

    // Wire format: Go json tags are the public API of
    // GET /api/sessions/:id/models.
    #[test]
    fn model_choice_wire_format_matches_go_json_tags() {
        let c = ModelChoice {
            name: "gpt".into(),
            r#ref: "openai/gpt-4o".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            is_default: true,
            is_current: true,
            context_limit: 128_000,
            input_modalities: vec!["text".into()],
            ..Default::default()
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["name"], "gpt");
        assert_eq!(v["ref"], "openai/gpt-4o", "r#ref must serialize as \"ref\"");
        assert_eq!(v["provider"], "openai");
        assert_eq!(v["model"], "gpt-4o");
        assert_eq!(v["is_default"], true);
        assert_eq!(v["is_current"], true);
        assert_eq!(v["context_limit"], 128_000);
        assert_eq!(v["input_modalities"], serde_json::json!(["text"]));
        // omitempty: unset optional fields are absent.
        assert!(v.get("is_custom").is_none());
        assert!(v.get("is_catalog").is_none());
        assert!(v.get("input_cost").is_none());
        assert!(v.get("output_limit").is_none());
        assert!(v.get("family").is_none());
        assert!(v.get("architecture").is_none());
    }

    #[test]
    fn model_choice_roundtrips_go_shaped_json() {
        // JSON as produced by the Go endpoint.
        let json = r#"{"name":"default","ref":"openai/gpt-4o-mini","provider":"openai","model":"gpt-4o-mini","is_default":true,"is_current":true}"#;
        let c: ModelChoice = serde_json::from_str(json).unwrap();
        assert_eq!(c.name, "default");
        assert_eq!(c.r#ref, "openai/gpt-4o-mini");
        assert!(c.is_default && c.is_current);
        assert!(!c.is_custom && !c.is_catalog);
        assert!(c.input_modalities.is_empty());
        // Missing optional fields default to zero values, as Go unmarshal.
        let c2: ModelChoice = serde_json::from_str(r#"{"name":"x","ref":"y"}"#).unwrap();
        assert_eq!(c2.context_limit, 0);
        assert_eq!(c2.output_limit, 0);
        assert_eq!(c2.input_cost, 0.0);
        assert_eq!(c2.output_modalities, Vec::<String>::new());
    }

    #[test]
    fn session_models_response_wire_format() {
        let r = SessionModelsResponse {
            agent: "root".into(),
            ..Default::default()
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["agent"], "root");
        assert!(v.get("current_model_ref").is_none(), "omitempty when empty");
        // Go emits null for a nil slice; the port emits [] (documented deviation).
        assert_eq!(v["models"], serde_json::json!([]));

        let back: SessionModelsResponse = serde_json::from_str(
            r#"{"agent":"root","current_model_ref":"openai/gpt-4o","models":[{"name":"a","ref":"b","is_custom":true}]}"#,
        )
        .unwrap();
        assert_eq!(back.current_model_ref, "openai/gpt-4o");
        assert_eq!(back.models.len(), 1);
        assert!(back.models[0].is_custom);
    }
}
