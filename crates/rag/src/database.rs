//! Port of `pkg/rag/database`.

use serde::{Deserialize, Serialize};

/// A chunk of text: the base type returned by every strategy.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub source_path: String,
    pub chunk_index: i64,
    pub content: String,
    pub file_hash: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SearchResult {
    pub document: Document,
    pub similarity: f64,
}

/// Indexed-file metadata used for change detection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileMetadata {
    pub source_path: String,
    pub file_hash: String,
    pub last_indexed: String,
    pub chunk_count: i64,
}

/// Go `CosineSimilarity`: 0 for mismatched lengths or zero vectors.
pub fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_cases() {
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]), 1.0);
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 2.0]), 0.0);
        let s = cosine_similarity(&[1.0, 0.0, 0.0], &[1.0, 1.0, 0.0]);
        assert!((s - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert_eq!(cosine_similarity(&[], &[]), 0.0);
    }

    #[test]
    fn json_tags_match_go() {
        let v = serde_json::to_value(Document {
            source_path: "a".into(),
            ..Default::default()
        })
        .unwrap();
        for k in ["id", "source_path", "chunk_index", "content", "file_hash", "created_at"] {
            assert!(v.get(k).is_some(), "{k}");
        }
    }
}
