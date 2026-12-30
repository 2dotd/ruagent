//! Port of `pkg/rag/rerank`.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::anyhow;
use async_trait::async_trait;
use ruagent_core::provider::Provider;
use ruagent_core::Context;

use crate::database::SearchResult;
use crate::errors::Result;
use crate::fusion::desc;
use crate::types::Document;
use crate::wrapf;

/// Go `Reranker`.
#[async_trait]
pub trait Reranker: Send + Sync {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        results: Vec<SearchResult>,
    ) -> Result<Vec<SearchResult>>;
}

/// Go `rerank.Config`.
#[derive(Clone)]
pub struct Config {
    pub model: Option<Arc<dyn Provider>>,
    /// Only rerank the top K results (0 = all).
    pub top_k: i64,
    /// Minimum score kept after reranking (0 = no filter).
    pub threshold: f64,
    pub criteria: String,
}

/// Go `LLMReranker`: any provider implementing `RerankingProvider`.
pub struct LlmReranker {
    model: Arc<dyn Provider>,
    top_k: i64,
    threshold: f64,
    criteria: String,
}

impl LlmReranker {
    /// Go `NewLLMReranker`.
    pub fn new(config: Config) -> Result<Self> {
        let model = config
            .model
            .ok_or_else(|| anyhow!("reranking model is required"))?;
        tracing::debug!(model_id = %model.id(), top_k = config.top_k, threshold = config.threshold,
            "[Reranker] Creating LLM-based reranker");
        Ok(Self {
            model,
            top_k: config.top_k,
            threshold: config.threshold,
            criteria: config.criteria,
        })
    }
}

#[async_trait]
impl Reranker for LlmReranker {
    async fn rerank(
        &self,
        ctx: &Context,
        query: &str,
        results: Vec<SearchResult>,
    ) -> Result<Vec<SearchResult>> {
        if results.is_empty() {
            return Ok(results);
        }
        let mut n = results.len();
        if self.top_k > 0 && (self.top_k as usize) < n {
            n = self.top_k as usize;
        }
        let Some(rp) = self.model.as_reranking() else {
            tracing::error!(model_id = %self.model.id(), "[Reranker] Model does not support reranking");
            return Err(anyhow!(
                "model {} does not support reranking operation",
                self.model.id()
            ));
        };
        let documents: Vec<Document> = results[..n]
            .iter()
            .map(|r| Document {
                content: r.document.content.clone(),
                source_path: r.document.source_path.clone(),
                chunk_index: r.document.chunk_index,
                metadata: BTreeMap::from([(
                    "created_at".to_string(),
                    r.document.created_at.clone(),
                )]),
            })
            .collect();
        let scores = rp
            .rerank(ctx, query, &documents, &self.criteria)
            .await
            .map_err(|e| wrapf!(e, "reranking failed"))?;
        if scores.len() != n {
            tracing::error!(
                expected = n,
                received = scores.len(),
                "[Reranker] Score count mismatch"
            );
            return Err(anyhow!(
                "reranking returned {} scores but expected {}",
                scores.len(),
                n
            ));
        }
        let (min_score, max_score, avg_score) = calculate_score_stats(&scores);
        tracing::debug!(
            num_scores = scores.len(),
            min_score,
            max_score,
            avg_score,
            "[Reranker] Received reranking scores"
        );
        let input_count = results.len();
        let mut out = Vec::with_capacity(results.len());
        let mut rest = results;
        let tail = rest.split_off(n);
        for (mut r, score) in rest.into_iter().zip(scores) {
            if self.threshold > 0.0 && score < self.threshold {
                continue;
            }
            r.similarity = score;
            out.push(r);
        }
        out.extend(tail);
        out.sort_by(|a, b| desc(a.similarity, b.similarity));
        let (final_min_score, final_max_score, final_avg_score) =
            calculate_score_stats(&extract_scores(&out));
        tracing::debug!(
            input_count,
            reranked_count = n,
            output_count = out.len(),
            final_min_score,
            final_max_score,
            final_avg_score,
            "[Reranker] Reranking complete"
        );
        Ok(out)
    }
}

/// Go `calculateScoreStats`: (min, max, avg), all zero for no scores.
fn calculate_score_stats(scores: &[f64]) -> (f64, f64, f64) {
    let Some(&first) = scores.first() else {
        return (0.0, 0.0, 0.0);
    };
    let (min, max, sum) = scores
        .iter()
        .fold((first, first, 0.0), |(lo, hi, sum), &s| {
            (lo.min(s), hi.max(s), sum + s)
        });
    (min, max, sum / scores.len() as f64)
}

/// Go `extractScores`.
fn extract_scores(results: &[SearchResult]) -> Vec<f64> {
    results.iter().map(|r| r.similarity).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Document as DbDoc;
    use ruagent_core::chat::Message;
    use ruagent_core::provider::{MessageStream, ModelId, RerankingProvider};
    use ruagent_core::tools::Tool;
    use std::sync::Mutex;

    struct FakeReranker {
        scores: Vec<f64>,
        criteria: Mutex<String>,
    }

    #[async_trait]
    impl Provider for FakeReranker {
        fn id(&self) -> ModelId {
            ModelId::new("test", "fake-reranker")
        }
        fn as_reranking(&self) -> Option<&dyn RerankingProvider> {
            Some(self)
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> ruagent_core::Result<MessageStream> {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    #[async_trait]
    impl RerankingProvider for FakeReranker {
        async fn rerank(
            &self,
            _: &Context,
            _: &str,
            docs: &[Document],
            criteria: &str,
        ) -> ruagent_core::Result<Vec<f64>> {
            *self.criteria.lock().unwrap() = criteria.into();
            Ok((0..docs.len())
                .map(|i| self.scores.get(i).copied().unwrap_or(0.0))
                .collect())
        }
    }

    struct NoRerank;
    #[async_trait]
    impl Provider for NoRerank {
        fn id(&self) -> ModelId {
            ModelId::new("test", "fake-no-rerank")
        }
        async fn create_chat_completion_stream(
            &self,
            _: &Context,
            _: &[Message],
            _: &[Tool],
        ) -> ruagent_core::Result<MessageStream> {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    fn res(path: &str, content: &str, sim: f64) -> SearchResult {
        SearchResult {
            document: DbDoc {
                source_path: path.into(),
                content: content.into(),
                ..Default::default()
            },
            similarity: sim,
        }
    }

    fn fake(scores: Vec<f64>) -> Arc<FakeReranker> {
        Arc::new(FakeReranker {
            scores,
            criteria: Mutex::new(String::new()),
        })
    }

    // TestLLMReranker_Rerank_TopKAndThreshold
    #[tokio::test]
    async fn top_k_and_threshold() {
        let results = vec![
            res("a.txt", "", 0.1),
            res("b.txt", "", 0.2),
            res("c.txt", "", 0.3),
            res("d.txt", "", 0.4),
            res("e.txt", "", 0.5),
        ];
        let r = LlmReranker::new(Config {
            model: Some(fake(vec![0.6, 0.2, 0.9])),
            top_k: 3,
            threshold: 0.5,
            criteria: String::new(),
        })
        .unwrap();
        let got = r
            .rerank(&Context::background(), "query", results)
            .await
            .unwrap();
        let paths: Vec<_> = got
            .iter()
            .map(|r| r.document.source_path.as_str())
            .collect();
        assert_eq!(paths, ["c.txt", "a.txt", "e.txt", "d.txt"]);
        let sims: Vec<_> = got.iter().map(|r| r.similarity).collect();
        assert_eq!(sims, [0.9, 0.6, 0.5, 0.4]);
    }

    // TestDMRReranker_Rerank_EmptyResults
    #[tokio::test]
    async fn empty_results() {
        let r = LlmReranker::new(Config {
            model: Some(fake(vec![])),
            top_k: 0,
            threshold: 0.0,
            criteria: String::new(),
        })
        .unwrap();
        assert!(r
            .rerank(&Context::background(), "q", vec![])
            .await
            .unwrap()
            .is_empty());
    }

    // TestDMRReranker_Rerank_ModelWithoutRerankingSupport
    #[tokio::test]
    async fn model_without_reranking_support() {
        let r = LlmReranker::new(Config {
            model: Some(Arc::new(NoRerank)),
            top_k: 0,
            threshold: 0.0,
            criteria: String::new(),
        })
        .unwrap();
        let err = r
            .rerank(&Context::background(), "q", vec![res("a.txt", "", 0.1)])
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "model test/fake-no-rerank does not support reranking operation"
        );
    }

    // TestDMRReranker_Rerank_WithCriteria
    #[tokio::test]
    async fn with_criteria() {
        let model = fake(vec![0.8, 0.3]);
        let criteria = "Prioritize recent information and practical examples";
        let r = LlmReranker::new(Config {
            model: Some(model.clone()),
            top_k: 0,
            threshold: 0.0,
            criteria: criteria.into(),
        })
        .unwrap();
        let got = r
            .rerank(
                &Context::background(),
                "test query",
                vec![
                    res("a.txt", "content a", 0.5),
                    res("b.txt", "content b", 0.6),
                ],
            )
            .await
            .unwrap();
        assert_eq!(got[0].document.source_path, "a.txt");
        assert_eq!(got[1].document.source_path, "b.txt");
        assert!((got[0].similarity - 0.8).abs() < 1e-4 && (got[1].similarity - 0.3).abs() < 1e-4);
        assert_eq!(*model.criteria.lock().unwrap(), criteria);
    }

    #[test]
    fn model_is_required() {
        let e = LlmReranker::new(Config {
            model: None,
            top_k: 0,
            threshold: 0.0,
            criteria: String::new(),
        });
        assert_eq!(e.err().unwrap().to_string(), "reranking model is required");
    }
}
