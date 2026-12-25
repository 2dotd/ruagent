//! Port of `pkg/modelsgateway/normalize.go`: transforms the raw model IDs
//! returned by a gateway's `/v1/models` endpoint into provider/model refs.

use std::sync::Arc;

use ruagent_core::Context;

/// A normalized provider/model reference served by a models gateway.
/// It is deliberately a small neutral type so both the runtime (ModelChoice)
/// and the CLI (modelRow) can adapt it without depending on each other.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ref {
    pub provider: String,
    pub model: String,
}

/// Go `Ref.String`: renders the reference in the "provider/model" form
/// used across the codebase.
impl std::fmt::Display for Ref {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

/// The subset of catalog information [`normalize_ids`] consults to filter
/// out models unsuitable for chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// The model family from the catalog (e.g. "text-embedding").
    pub family: String,
    /// The output modalities the catalog declares.
    pub output_modalities: Vec<String>,
}

/// Looks up catalog metadata for a provider/model pair. `None` means the
/// model is unknown to the catalog, in which case [`normalize_ids`] keeps
/// the model (no signal to exclude it). Callers typically back it with a
/// models.dev store; a `None` lookup skips metadata-based filtering entirely.
/// Go's `(Metadata, bool)` result becomes `Option<Metadata>`.
pub type MetadataFunc =
    Arc<dyn Fn(&Context, &str, &str) -> Option<Metadata> + Send + Sync>;

/// Port of `NormalizeIDs`:
///
/// - IDs already prefixed with a provider ("anthropic/claude-x") keep it;
///   bare IDs are routed through the openai provider, matching how the
///   gateway serves them over its OpenAI-compatible endpoint.
/// - Providers are lowercased ("OpenAI/gpt-4o" → "openai/gpt-4o") so a
///   gateway's casing matches the canonical provider IDs used for catalog
///   lookups and deduplication; the model part keeps its case.
/// - Malformed references (empty provider or model) are dropped.
/// - Embedding models are excluded, identified by the model ID or by the
///   catalog family when metadata is available.
/// - Models whose catalog metadata declares output modalities without
///   "text" are excluded (not suitable for chat); models without metadata
///   or without declared modalities are kept.
/// - Duplicates are removed; the first occurrence wins, so the result
///   order deterministically follows the gateway's order.
pub fn normalize_ids(ctx: &Context, ids: &[String], lookup: Option<&MetadataFunc>) -> Vec<Ref> {
    let mut seen = std::collections::HashSet::new();
    let mut refs = Vec::with_capacity(ids.len());

    for id in ids {
        let (prov, model) = match id.split_once('/') {
            Some((provider, model)) => (provider.to_owned(), model.to_owned()),
            None => ("openai".to_owned(), id.clone()),
        };
        let prov = prov.to_lowercase();
        if prov.is_empty() || model.is_empty() {
            continue;
        }

        // Resolve catalog metadata before the embedding filter so the
        // catalog family (e.g. "text-embedding") is consulted even when
        // the model ID itself doesn't contain "embed".
        let meta = lookup.and_then(|f| f(ctx, &prov, &model));
        let family = meta.as_ref().map_or("", |m| m.family.as_str());
        if is_embedding_model(family, &model) {
            continue;
        }
        if let Some(m) = &meta {
            if !m.output_modalities.is_empty()
                && !m.output_modalities.iter().any(|m| m == "text")
            {
                continue;
            }
        }

        let r = Ref {
            provider: prov,
            model: model.clone(),
        };
        if seen.insert(r.to_string()) {
            refs.push(r);
        }
    }

    refs
}

/// Reports whether the family or model name identifies an embedding model,
/// which is never suitable for chat.
fn is_embedding_model(family: &str, name: &str) -> bool {
    family.to_lowercase().contains("embed") || name.to_lowercase().contains("embed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ref_of(provider: &str, model: &str) -> Ref {
        Ref {
            provider: provider.into(),
            model: model.into(),
        }
    }

    #[tokio::test]
    async fn test_normalize_ids() {
        let ids = [
            "anthropic/claude-sonnet-4-6", // prefixed: preserved
            "bare-model",                  // bare: routed through openai
            "dmr/ai/qwen3:latest",         // model part may contain slashes
            "anthropic/claude-sonnet-4-6", // duplicate: first wins
            "openai/bare-model",           // duplicate of normalized bare ID
            "openai/text-embedding-3",     // embedding by ID
            "",                            // invalid
            "foo/",                        // invalid: empty model
            "/bar",                        // invalid: empty provider
        ];

        let got = normalize_ids(&Context::background(), &ids.map(str::to_owned), None);

        assert_eq!(
            got,
            vec![
                ref_of("anthropic", "claude-sonnet-4-6"),
                ref_of("openai", "bare-model"),
                ref_of("dmr", "ai/qwen3:latest"),
            ],
            "order must deterministically follow the gateway's order"
        );
    }

    #[tokio::test]
    async fn normalize_ids_provider_case_insensitive() {
        let ids = [
            "OpenAI/gpt-4o",      // mixed-case provider: lowercased
            "openai/gpt-4o",      // duplicate of the lowercased form
            "ANTHROPIC/Claude-X", // provider lowercased, model case preserved
        ];

        let got = normalize_ids(&Context::background(), &ids.map(str::to_owned), None);

        assert_eq!(
            got,
            vec![ref_of("openai", "gpt-4o"), ref_of("anthropic", "Claude-X")],
            "mixed-case providers must normalize to the canonical lowercase form and deduplicate against it"
        );
    }

    #[tokio::test]
    async fn normalize_ids_metadata_filters() {
        use std::collections::HashMap;

        let metadata: HashMap<String, Metadata> = [
            // The ID contains no "embed" substring; only the family says so.
            (
                "google/vector-model".to_owned(),
                Metadata {
                    family: "text-embedding".into(),
                    ..Default::default()
                },
            ),
            // Declared non-text output: not a chat model.
            (
                "openai/image-only".to_owned(),
                Metadata {
                    output_modalities: vec!["image".into()],
                    ..Default::default()
                },
            ),
            // Declared text output: kept.
            (
                "openai/gpt-4o".to_owned(),
                Metadata {
                    output_modalities: vec!["text".into()],
                    ..Default::default()
                },
            ),
            // No declared modalities: no signal, kept.
            ("openai/no-modalities".to_owned(), Metadata::default()),
        ]
        .into_iter()
        .collect();
        let metadata = Arc::new(metadata);
        let lookup: MetadataFunc = Arc::new({
            let metadata = metadata.clone();
            move |_, prov, model| metadata.get(&format!("{prov}/{model}")).cloned()
        });

        let ids = [
            "google/vector-model",
            "openai/image-only",
            "openai/gpt-4o",
            "openai/no-modalities",
            "openai/not-in-catalog",
        ];
        let got = normalize_ids(&Context::background(), &ids.map(str::to_owned), Some(&lookup));

        assert_eq!(
            got,
            vec![
                ref_of("openai", "gpt-4o"),
                ref_of("openai", "no-modalities"),
                ref_of("openai", "not-in-catalog"),
            ]
        );
    }

    #[test]
    fn ref_display() {
        assert_eq!(ref_of("openai", "gpt-4o").to_string(), "openai/gpt-4o");
    }
}