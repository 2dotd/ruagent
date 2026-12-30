//! Port of `strategy/semantic_embeddings.go`: an LLM summarises each chunk
//! and the summary (plus code metadata) is embedded.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};

use anyhow::anyhow;
use async_trait::async_trait;
use futures::StreamExt;
use ruagent_config::latest::RAGStrategyConfig;
use ruagent_core::chat::{Message, MessageRole, Usage as ChatUsage};
use ruagent_core::provider::{ModelId, Provider};
use ruagent_core::Context;
use ruagent_model::config::environment;

use super::chunked_embeddings::{new_vector_db, vector_params};
use super::{
    build_should_ignore, create_embedder, create_embedding_provider, get_param, get_param_ptr,
    merge_doc_paths, parse_chunking_config, resolve_database_path, resolve_model_config,
    BuildContext, Config, EmbeddingInputBuilder, EventSender, VectorStore, VectorStoreConfig,
};
use crate::chunk::Chunk;
use crate::errors::Result;
use crate::seams::{expand, ModelStore};
use crate::wrapf;

const MAX_EMBEDDING_INPUT_LENGTH: usize = 2000;

/// Go `NewSemanticEmbeddingsFromConfig`. Prompt placeholders: `${path}`,
/// `${basename}`, `${chunk_index}`, `${content}`, `${ast_context}`.
pub async fn new_semantic_embeddings_from_config(
    ctx: &Context,
    cfg: &RAGStrategyConfig,
    build_ctx: &BuildContext,
    events: Option<EventSender>,
) -> Result<Config> {
    const NAME: &str = "semantic-embeddings";
    let embedding_model = get_param(&cfg.params, "embedding_model", String::new());
    if embedding_model.is_empty() {
        return Err(anyhow!(
            "'embedding_model' parameter required for {NAME} strategy"
        ));
    }
    let chat_model = get_param(&cfg.params, "chat_model", String::new());
    if chat_model.trim().is_empty() {
        return Err(anyhow!(
            "'chat_model' parameter required for {NAME} strategy"
        ));
    }
    if get_param_ptr::<i64>(&cfg.params, "vector_dimensions").is_none() {
        return Err(anyhow!(
            "'vector_dimensions' parameter required for {NAME} strategy"
        ));
    }
    let emb = create_embedding_provider(ctx, &embedding_model, build_ctx).await?;
    let chat_cfg = resolve_model_config(&chat_model, &build_ctx.models)
        .map_err(|e| wrapf!(e, "invalid chat_model {chat_model:?}"))?;
    let chat = build_ctx
        .new_provider(ctx, &chat_cfg)
        .await
        .map_err(|e| wrapf!(e, "failed to create chat model provider"))?;
    let mut chat_id = chat.id();
    if chat_id.provider.is_empty()
        && chat_id.model.is_empty()
        && !chat_cfg.provider.is_empty()
        && !chat_cfg.model.is_empty()
    {
        chat_id = ModelId::new(&chat_cfg.provider, &chat_cfg.model);
    }
    let p = vector_params(cfg, NAME)?;
    let prompt = get_param(&cfg.params, "semantic_prompt", default_semantic_prompt());
    let ast_context = get_param(&cfg.params, "ast_context", false);
    if ast_context && !cfg.chunking.code_aware {
        tracing::warn!(rag = %build_ctx.rag_name, "semantic-embeddings ast_context is enabled but chunking.code_aware is false; AST metadata may be unavailable");
    }
    let docs = merge_doc_paths(&build_ctx.shared_docs, &cfg.docs, &build_ctx.parent_dir);
    let db_path = resolve_database_path(
        &cfg.database,
        &build_ctx.parent_dir,
        &format!("rag_{}_semantic_embeddings.db", build_ctx.rag_name),
    )
    .map_err(|e| wrapf!(e, "invalid database config"))?;
    let db = new_vector_db(&db_path, p.dims, NAME, true)
        .map_err(|e| wrapf!(e, "failed to create database"))?;
    let chunking = parse_chunking_config(cfg);
    let models_store = emb.models_store.clone();
    let store = Arc::new(VectorStore::new(VectorStoreConfig {
        name: NAME.into(),
        database: db,
        embedder: create_embedder(emb.provider, p.batch_size, p.max_concurrency),
        events,
        similarity_metric: p.similarity_metric,
        model_id: emb.model_id,
        models_store: emb.models_store,
        embedding_concurrency: p.max_concurrency,
        file_index_concurrency: p.file_index_concurrency,
        chunking,
        should_ignore: build_should_ignore(build_ctx, &cfg.params),
    }));
    // Go `newLLMSemanticEmbeddingBuilder`.
    store.set_embedding_input_builder(Some(Arc::new(LlmSemanticEmbeddingBuilder {
        provider: chat,
        env: Some(build_ctx.env.clone()),
        prompt,
        usage: Some(UsageTracker {
            store: Arc::downgrade(&store),
            models_store,
            chat_id,
        }),
        ast_context,
    })));
    Ok(Config {
        name: NAME.into(),
        strategy: store,
        docs,
        limit: if cfg.limit == 0 {
            5
        } else {
            cfg.limit as usize
        },
        threshold: p.threshold,
        chunking,
    })
}

/// Go `defaultSemanticPrompt`.
pub(crate) fn default_semantic_prompt() -> String {
    "You are summarizing source code for semantic search and RAG.

File path: ${path}
Chunk index: ${chunk_index}
${ast_context}

```
${content}
```

In 2-4 sentences, explain what this code does. Be specific about identifiers:
- Name the exact functions, types, and methods involved
- Mention key dependencies or libraries used (e.g., \"uses yaml.Strict()\", \"calls http.Get()\")
- Describe inputs, outputs, and notable behavior

Don't paraphrase - say \"Parse() unmarshals YAML into Config\" not \"parses data into a struct\".
Include error handling patterns and edge cases if present."
        .to_string()
}

/// Records chat-model usage on the store (weak: the store owns the builder).
pub(crate) struct UsageTracker {
    store: Weak<VectorStore>,
    models_store: Option<Arc<dyn ModelStore>>,
    chat_id: ModelId,
}

impl UsageTracker {
    async fn track(&self, ctx: &Context, usage: &ChatUsage) {
        let total = usage.input_tokens
            + usage.output_tokens
            + usage.reasoning_tokens
            + usage.cached_input_tokens
            + usage.cache_write_tokens;
        if total == 0 {
            return;
        }
        let cost = calculate_semantic_usage_cost(
            &ctx.without_cancel(),
            self.models_store.as_deref(),
            &self.chat_id,
            usage,
        )
        .await;
        if let Some(s) = self.store.upgrade() {
            s.record_usage(total, cost);
        }
    }
}

/// Go `llmSemanticEmbeddingBuilder`.
pub(crate) struct LlmSemanticEmbeddingBuilder {
    pub provider: Arc<dyn Provider>,
    pub env: Option<Arc<dyn environment::Provider>>,
    pub prompt: String,
    pub usage: Option<UsageTracker>,
    pub ast_context: bool,
}

fn truncate_bytes(s: &str, max: usize) -> String {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

#[async_trait]
impl EmbeddingInputBuilder for LlmSemanticEmbeddingBuilder {
    async fn build_embedding_input(
        &self,
        ctx: &Context,
        source_path: &str,
        ch: &Chunk,
    ) -> Result<String> {
        let ast = if self.ast_context {
            format_ast_context(&ch.metadata)
        } else {
            String::new()
        };
        let base = Path::new(source_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let values = HashMap::from([
            ("path", source_path.to_string()),
            ("basename", base),
            ("chunk_index", ch.index.to_string()),
            ("content", ch.content.clone()),
            ("ast_context", ast),
        ]);
        let text = expand(&self.prompt, &values, self.env.as_deref()).await;
        let messages = [Message {
            role: MessageRole::User,
            content: text,
            ..Default::default()
        }];
        let mut stream = self
            .provider
            .create_chat_completion_stream(ctx, &messages, &[])
            .await
            .map_err(|e| wrapf!(e, "failed to start semantic generation"))?;
        let mut sb = String::new();
        let mut usage = None;
        while let Some(resp) = stream.next().await {
            let resp =
                resp.map_err(|e| wrapf!(e, "error receiving from semantic generation stream"))?;
            if resp.usage.is_some() {
                usage = resp.usage;
            }
            for c in resp.choices {
                sb.push_str(&c.delta.content);
            }
        }
        let summary = sb.trim();
        if let (Some(u), Some(t)) = (&usage, &self.usage) {
            t.track(ctx, u).await;
        }
        if summary.is_empty() {
            tracing::warn!(
                path = source_path,
                chunk_index = ch.index,
                "Semantic model returned empty summary; falling back to truncated chunk content"
            );
            if ch.content.len() > MAX_EMBEDDING_INPUT_LENGTH {
                return Ok(truncate_bytes(&ch.content, MAX_EMBEDDING_INPUT_LENGTH));
            }
            return Ok(ch.content.clone());
        }
        let input = build_embedding_input_with_metadata(source_path, &ch.metadata, summary);
        if input.len() > MAX_EMBEDDING_INPUT_LENGTH {
            tracing::warn!(
                path = source_path,
                chunk_index = ch.index,
                "Semantic embedding input exceeds model limits; truncating"
            );
            return Ok(truncate_bytes(&input, MAX_EMBEDDING_INPUT_LENGTH));
        }
        Ok(input)
    }
}

/// Go `buildEmbeddingInputWithMetadata`: identifiers verbatim, then summary.
pub(crate) fn build_embedding_input_with_metadata(
    source_path: &str,
    md: &BTreeMap<String, String>,
    summary: &str,
) -> String {
    let get = |k: &str| md.get(k).map(String::as_str).unwrap_or_default();
    let mut s = format!("File: {source_path}\n");
    if !get("symbol_name").is_empty() {
        s.push_str("Function: ");
        s.push_str(get("symbol_name"));
        if !get("symbol_kind").is_empty() {
            s.push_str(&format!(" ({})", get("symbol_kind")));
        }
        s.push('\n');
    }
    for (key, label) in [
        ("receiver", "Receiver"),
        ("package", "Package"),
        ("signature", "Signature"),
        ("additional_symbols", "Also contains"),
    ] {
        if !get(key).is_empty() {
            s.push_str(&format!("{label}: {}\n", get(key)));
        }
    }
    s.push('\n');
    s.push_str(summary);
    s
}

/// Go `formatASTContext`: up to 8 `- Label: value` lines.
pub(crate) fn format_ast_context(md: &BTreeMap<String, String>) -> String {
    if md.is_empty() {
        return String::new();
    }
    const ORDER: &[(&str, &str)] = &[
        ("symbol_name", "Symbol"),
        ("symbol_kind", "Kind"),
        ("receiver", "Receiver"),
        ("signature", "Signature"),
        ("doc", "Doc"),
        ("package", "Package"),
        ("start_line", "Start line"),
        ("end_line", "End line"),
        ("additional_symbols", "Additional symbols"),
        ("symbol_count", "Symbol count"),
    ];
    const MAX: usize = 8;
    let mut lines = Vec::new();
    let mut used = HashSet::new();
    for (k, label) in ORDER {
        let v = md.get(*k).map(|v| v.trim()).unwrap_or_default();
        if v.is_empty() {
            continue;
        }
        lines.push(format!("- {label}: {v}"));
        used.insert(*k);
        if lines.len() >= MAX {
            break;
        }
    }
    if lines.len() < MAX {
        for (k, v) in md {
            if used.contains(k.as_str()) {
                continue;
            }
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            lines.push(format!("- {}: {v}", humanize_metadata_key(k)));
            if lines.len() >= MAX {
                break;
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("AST context:\n{}", lines.join("\n"))
}

/// Go `humanizeMetadataKey`: snake_case → Title Case.
fn humanize_metadata_key(key: &str) -> String {
    key.split('_')
        .map(|p| {
            let p = p.trim().to_lowercase();
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => p,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Go `calculateSemanticUsageCost` (context tiers apply; DMR is free).
pub(crate) async fn calculate_semantic_usage_cost(
    ctx: &Context,
    store: Option<&dyn ModelStore>,
    id: &ModelId,
    usage: &ChatUsage,
) -> f64 {
    let Some(store) = store else { return 0.0 };
    if id.provider.is_empty() || id.model.is_empty() || id.provider == "dmr" {
        return 0.0;
    }
    let cost = match store.get_cost(ctx, id).await {
        Ok(Some(c)) => c,
        Ok(None) => return 0.0,
        Err(e) => {
            tracing::debug!(model_id = %id, error = %e, "Failed to get semantic model pricing from models.dev, cost will be 0");
            return 0.0;
        }
    };
    let r = cost.rates_for(usage.prompt_tokens());
    let input = usage.input_tokens as f64 * r.input;
    let output = (usage.output_tokens + usage.reasoning_tokens) as f64 * r.output;
    let cache_read = usage.cached_input_tokens as f64 * r.cache_read;
    let cache_write = usage.cache_write_tokens as f64 * r.cache_write;
    (input + output + cache_read + cache_write) / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seams::{Cost, CostTier, MemoryModelStore, Rates};

    // TestFormatASTContext
    #[test]
    fn format_ast_context_cases() {
        let md: BTreeMap<String, String> = [
            ("symbol_name", "Init"),
            ("symbol_kind", "method"),
            ("signature", "func (p *chatPage) Init() tea.Cmd"),
            ("doc", "Init prepares the chat page."),
            ("package", "chat"),
            ("additional_symbols", "InitSidebar"),
            ("custom_note", "requires session state"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let f = format_ast_context(&md);
        assert!(f.starts_with("AST context:"));
        assert!(f.contains("- Symbol: Init"));
        assert!(f.contains("- Custom Note: requires session state"));
        assert_eq!(format_ast_context(&BTreeMap::new()), "");
    }

    // TestCalculateSemanticUsageCostContextTier
    #[tokio::test]
    async fn semantic_usage_cost_context_tier() {
        let id = ModelId::new("test", "model");
        let store = MemoryModelStore {
            models: HashMap::from([(
                id.clone(),
                Some(Cost {
                    base: Rates {
                        input: 1.0,
                        output: 2.0,
                        cache_read: 0.1,
                        cache_write: 1.25,
                    },
                    tiers: vec![CostTier {
                        rates: Rates {
                            input: 3.0,
                            output: 4.0,
                            cache_read: 0.3,
                            cache_write: 3.75,
                        },
                        tier_type: "context".into(),
                        size: 200_000,
                    }],
                }),
            )]),
        };
        let mut usage = ChatUsage {
            input_tokens: 100_000,
            cached_input_tokens: 50_000,
            cache_write_tokens: 50_000,
            output_tokens: 1_000,
            ..Default::default()
        };
        let ctx = Context::background();
        let got = calculate_semantic_usage_cost(&ctx, Some(&store), &id, &usage).await;
        assert!(
            (got - (100_000.0 + 50_000.0 * 0.1 + 50_000.0 * 1.25 + 1_000.0 * 2.0) / 1e6).abs()
                < 1e-9
        );
        usage.cache_write_tokens += 1;
        let got = calculate_semantic_usage_cost(&ctx, Some(&store), &id, &usage).await;
        assert!(
            (got - (100_000.0 * 3.0 + 50_000.0 * 0.3 + 50_001.0 * 3.75 + 1_000.0 * 4.0) / 1e6)
                .abs()
                < 1e-9
        );
        let dmr = ModelId::new("dmr", "x");
        assert_eq!(
            calculate_semantic_usage_cost(&ctx, Some(&store), &dmr, &usage).await,
            0.0
        );
    }

    #[test]
    fn embedding_input_with_metadata() {
        let md: BTreeMap<String, String> = [
            ("symbol_name", "Parse"),
            ("symbol_kind", "function"),
            ("package", "config"),
            ("signature", "func Parse()"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(
            build_embedding_input_with_metadata("p.go", &md, "S."),
            "File: p.go\nFunction: Parse (function)\nPackage: config\nSignature: func Parse()\n\nS."
        );
    }

    #[test]
    fn truncation_keeps_utf8() {
        let s = "é".repeat(1500);
        let t = truncate_bytes(&s, 2001);
        assert!(t.ends_with("...") && t.len() == 2003);
    }
}
