//! Port of `pkg/rag/fusion` (`fusion.go`, `rrf.go`, `max.go`, `weighted.go`).
//!
//! Go iterates `map[string][]SearchResult` in random order and sorts with an
//! unstable sort, so tie order is unspecified there. Here strategies are
//! visited in name order and the sort is stable: same scores, deterministic
//! tie order.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use anyhow::anyhow;

use crate::database::{Document, SearchResult};
use crate::errors::Result;

pub type StrategyResults = BTreeMap<String, Vec<SearchResult>>;

/// Go `Fusion`.
pub trait Fusion: Send + Sync {
    fn fuse(&self, strategy_results: &StrategyResults) -> Result<Vec<SearchResult>>;
}

/// Go `fusion.Config`.
#[derive(Debug, Clone, Default)]
pub struct Config {
    pub strategy: String,
    pub k: i64,
    pub weights: BTreeMap<String, f64>,
}

/// Go `fusion.New`.
pub fn new(config: &Config) -> Result<Box<dyn Fusion>> {
    match config.strategy.as_str() {
        "rrf" | "reciprocal_rank_fusion" | "" => {
            Ok(Box::new(ReciprocalRankFusion::new(if config.k == 0 {
                60
            } else {
                config.k
            })))
        }
        "weighted" => {
            if config.weights.is_empty() {
                return Err(anyhow!("weighted fusion requires strategy weights"));
            }
            Ok(Box::new(WeightedFusion::new(config.weights.clone())))
        }
        // Go `NewMaxScoreFusion`: a unit struct.
        "max" => Ok(Box::new(MaxScoreFusion)),
        other => Err(anyhow!("unknown fusion strategy: {other}")),
    }
}

fn doc_id(d: &Document) -> String {
    format!("{}_{}", d.source_path, d.chunk_index)
}

struct Fused {
    document: Document,
    score: f64,
}

/// Accumulates per-document scores keeping first-seen order.
#[derive(Default)]
struct Acc {
    order: Vec<Fused>,
    index: HashMap<String, usize>,
}

impl Acc {
    fn entry(&mut self, d: &Document, init: f64) -> (&mut f64, bool) {
        let id = doc_id(d);
        let (i, new) = match self.index.get(&id) {
            Some(i) => (*i, false),
            None => {
                self.order.push(Fused {
                    document: d.clone(),
                    score: init,
                });
                self.index.insert(id, self.order.len() - 1);
                (self.order.len() - 1, true)
            }
        };
        (&mut self.order[i].score, new)
    }

    fn finish(mut self) -> Vec<SearchResult> {
        self.order.sort_by(|a, b| desc(a.score, b.score));
        self.order
            .into_iter()
            .map(|f| SearchResult {
                document: f.document,
                similarity: f.score,
            })
            .collect()
    }
}

/// Go `cmp.Compare(b, a)`.
pub(crate) fn desc(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a).unwrap_or(Ordering::Equal)
}

/// RRF: `score(d) = Σ 1 / (k + rank(d))`, rank starting at 1.
#[derive(Debug, Clone)]
pub struct ReciprocalRankFusion {
    k: i64,
}

impl ReciprocalRankFusion {
    /// Go `NewReciprocalRankFusion`.
    pub fn new(k: i64) -> Self {
        Self {
            k: if k == 0 { 60 } else { k },
        }
    }
}

impl Fusion for ReciprocalRankFusion {
    fn fuse(&self, results: &StrategyResults) -> Result<Vec<SearchResult>> {
        tracing::debug!(
            num_strategies = results.len(),
            rrf_k = self.k,
            "[RRF Fusion] Starting fusion"
        );
        if results.is_empty() {
            return Ok(Vec::new());
        }
        if results.len() == 1 {
            return Ok(results.values().next().cloned().unwrap_or_default());
        }
        let mut acc = Acc::default();
        for list in results.values() {
            for (rank, r) in list.iter().enumerate() {
                let (score, _) = acc.entry(&r.document, 0.0);
                *score += 1.0 / (self.k + rank as i64 + 1) as f64;
            }
        }
        Ok(acc.finish())
    }
}

/// Max score per document across strategies.
#[derive(Debug, Clone, Default)]
pub struct MaxScoreFusion;

impl Fusion for MaxScoreFusion {
    fn fuse(&self, results: &StrategyResults) -> Result<Vec<SearchResult>> {
        if results.is_empty() {
            return Ok(Vec::new());
        }
        let mut acc = Acc::default();
        for list in results.values() {
            for r in list {
                let (score, new) = acc.entry(&r.document, r.similarity);
                if !new && r.similarity > *score {
                    *score = r.similarity;
                }
            }
        }
        Ok(acc.finish())
    }
}

/// Weighted sum of strategy scores.
#[derive(Debug, Clone)]
pub struct WeightedFusion {
    weights: BTreeMap<String, f64>,
}

impl WeightedFusion {
    /// Go `NewWeightedFusion`.
    pub fn new(weights: BTreeMap<String, f64>) -> Self {
        Self { weights }
    }
}

impl Fusion for WeightedFusion {
    fn fuse(&self, results: &StrategyResults) -> Result<Vec<SearchResult>> {
        if results.is_empty() {
            return Ok(Vec::new());
        }
        for name in results.keys() {
            if !self.weights.contains_key(name) {
                tracing::error!(strategy = %name, "[Weighted Fusion] Missing weight for strategy");
                return Err(anyhow!("missing weight for strategy: {name}"));
            }
        }
        let mut acc = Acc::default();
        for (name, list) in results {
            let w = self.weights[name];
            for r in list {
                let (score, _) = acc.entry(&r.document, 0.0);
                *score += r.similarity * w;
            }
        }
        Ok(acc.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(path: &str, chunk: i64, sim: f64) -> SearchResult {
        SearchResult {
            document: Document {
                source_path: path.into(),
                chunk_index: chunk,
                ..Default::default()
            },
            similarity: sim,
        }
    }

    fn input() -> StrategyResults {
        BTreeMap::from([
            ("bm25".to_string(), vec![r("a", 0, 0.9), r("b", 0, 0.5)]),
            ("vec".to_string(), vec![r("b", 0, 0.8), r("c", 1, 0.7)]),
        ])
    }

    #[test]
    fn rrf_formula() {
        let out = ReciprocalRankFusion::new(60).fuse(&input()).unwrap();
        assert_eq!(out[0].document.source_path, "b");
        assert_eq!(out[0].similarity, 1.0 / 62.0 + 1.0 / 61.0);
        assert_eq!(out[1].similarity, 1.0 / 61.0);
        assert_eq!(out[2].similarity, 1.0 / 62.0);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn rrf_single_strategy_passthrough_and_empty() {
        let one = BTreeMap::from([("x".to_string(), vec![r("a", 0, 0.3)])]);
        assert_eq!(
            ReciprocalRankFusion::new(0).fuse(&one).unwrap()[0].similarity,
            0.3
        );
        assert!(ReciprocalRankFusion::new(0)
            .fuse(&BTreeMap::new())
            .unwrap()
            .is_empty());
        assert_eq!(ReciprocalRankFusion::new(0).k, 60);
    }

    #[test]
    fn max_fusion() {
        let out = MaxScoreFusion.fuse(&input()).unwrap();
        let got: Vec<_> = out
            .iter()
            .map(|r| (r.document.source_path.as_str(), r.similarity))
            .collect();
        assert_eq!(got, vec![("a", 0.9), ("b", 0.8), ("c", 0.7)]);
    }

    #[test]
    fn weighted_fusion() {
        let w = BTreeMap::from([("bm25".to_string(), 0.3), ("vec".to_string(), 0.7)]);
        let out = WeightedFusion::new(w).fuse(&input()).unwrap();
        assert_eq!(out[0].document.source_path, "b");
        assert_eq!(out[0].similarity, 0.5 * 0.3 + 0.8 * 0.7);
        let err = WeightedFusion::new(BTreeMap::from([("bm25".to_string(), 1.0)]))
            .fuse(&input())
            .unwrap_err();
        assert_eq!(err.to_string(), "missing weight for strategy: vec");
    }

    #[test]
    fn factory() {
        for s in ["rrf", "reciprocal_rank_fusion", "", "max"] {
            assert!(new(&Config {
                strategy: s.into(),
                ..Default::default()
            })
            .is_ok());
        }
        let e = new(&Config {
            strategy: "weighted".into(),
            ..Default::default()
        });
        assert_eq!(
            e.err().unwrap().to_string(),
            "weighted fusion requires strategy weights"
        );
        let e = new(&Config {
            strategy: "nope".into(),
            ..Default::default()
        });
        assert_eq!(
            e.err().unwrap().to_string(),
            "unknown fusion strategy: nope"
        );
    }
}
