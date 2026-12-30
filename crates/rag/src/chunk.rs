//! Port of `pkg/rag/chunk`.

use std::collections::BTreeMap;
use std::io::Read;

use sha2::{Digest, Sha256};

use crate::errors::Result;
use crate::wrapf;

/// A piece of text from a document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Chunk {
    pub index: usize,
    pub content: String,
    pub metadata: BTreeMap<String, String>,
}

/// Go `DocumentProcessor`. Chunking is CPU-only, so no context is taken.
pub trait DocumentProcessor: Send + Sync {
    fn process(&self, path: &str, content: &[u8]) -> Result<Vec<Chunk>>;
}

/// Go `TextDocumentProcessor`: rune-based overlapping chunks.
#[derive(Debug, Clone)]
pub struct TextDocumentProcessor {
    size: usize,
    overlap: usize,
    respect_word_boundaries: bool,
}

impl TextDocumentProcessor {
    /// Go `NewTextDocumentProcessor`.
    pub fn new(size: i64, overlap: i64, respect_word_boundaries: bool) -> Self {
        let size = if size <= 0 { 1000 } else { size as usize };
        let mut overlap = overlap.max(0) as usize;
        if overlap >= size {
            overlap = size / 2;
        }
        Self {
            size,
            overlap,
            respect_word_boundaries,
        }
    }

    pub(crate) fn chunk_text(&self, text: &str) -> Vec<Chunk> {
        let runes: Vec<char> = text.chars().collect();
        let total = runes.len();
        let mut chunks = Vec::new();
        if total == 0 {
            return chunks;
        }
        let (mut index, mut start) = (0, 0);
        while start < total {
            let mut end = (start + self.size).min(total);
            // The final chunk always takes the remainder as-is.
            if self.respect_word_boundaries && end > start && end < total {
                let target = end;
                let search_end =
                    self.find_nearest_whitespace(&runes[start..target + 1], target - start) + start;
                if search_end > start && search_end < end {
                    end = search_end;
                }
            }
            let chunk: String = runes[start..end].iter().collect();
            chunks.push(Chunk {
                index,
                content: chunk.trim().to_string(),
                metadata: BTreeMap::new(),
            });
            index += 1;
            if end >= total {
                break;
            }
            let mut next = end.saturating_sub(self.overlap);
            if next <= start {
                next = start + 1;
            }
            if self.respect_word_boundaries {
                while next < total && !is_whitespace(runes[next]) {
                    next += 1;
                }
                while next < total && is_whitespace(runes[next]) {
                    next += 1;
                }
            }
            start = next;
        }
        chunks
    }

    /// Searches backward first (within 20% of the window, clamped to
    /// 50..=500 runes), then forward; returns `target` when nothing is found.
    pub(crate) fn find_nearest_whitespace(&self, runes: &[char], target: usize) -> usize {
        let max_dist = (runes.len() / 5).clamp(50, 500);
        let mut i = 0;
        while i < max_dist && target > i {
            let mut pos = target - i;
            if is_whitespace(runes[pos]) {
                while pos > 0 && is_whitespace(runes[pos - 1]) {
                    pos -= 1;
                }
                return pos;
            }
            i += 1;
        }
        let mut i = 1;
        while i < max_dist && target + i < runes.len() {
            if is_whitespace(runes[target + i]) {
                return target + i;
            }
            i += 1;
        }
        target
    }
}

fn is_whitespace(r: char) -> bool {
    matches!(r, ' ' | '\t' | '\n' | '\r')
}

impl DocumentProcessor for TextDocumentProcessor {
    fn process(&self, _path: &str, content: &[u8]) -> Result<Vec<Chunk>> {
        Ok(self.chunk_text(&String::from_utf8_lossy(content)))
    }
}

/// Go `ProcessFile`.
pub fn process_file(dp: &dyn DocumentProcessor, path: &str) -> Result<Vec<Chunk>> {
    let content = std::fs::read(path).map_err(|e| wrapf!(e, "failed to read file"))?;
    dp.process(path, &content)
}

/// Go `FileHash`: hex SHA-256 of a file.
pub fn file_hash(path: &str) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(|e| wrapf!(e, "failed to open file"))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| wrapf!(e, "failed to hash file"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// Hex SHA-256 of bytes (same value [`file_hash`] gives for that content).
pub fn bytes_hash(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOX: &str = "The quick brown fox jumps over the lazy dog. The dog was sleeping peacefully under a tree.";

    // TestChunkText_RespectWordBoundaries
    #[test]
    fn chunk_text_respect_word_boundaries() {
        let pp = TextDocumentProcessor::new(30, 5, false);
        assert!(!pp.process("test.txt", FOX.as_bytes()).unwrap().is_empty());

        let pp = TextDocumentProcessor::new(30, 5, true);
        let chunks = pp.process("test.txt", FOX.as_bytes()).unwrap();
        assert!(!chunks.is_empty());
        for c in &chunks {
            assert!(!c.content.trim().is_empty());
        }

        let pp = TextDocumentProcessor::new(100, 0, true);
        let chunks = pp.process("test.txt", b"Hello world").unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].content, "Hello world");

        let pp = TextDocumentProcessor::new(20, 5, true);
        let chunks = pp
            .process("test.txt", b"one two three four five six seven eight")
            .unwrap();
        assert!(!chunks.is_empty());
        for c in &chunks {
            assert!(c.content.split_whitespace().next().is_some());
        }
    }

    // TestChunkText_BackwardCompatibility
    #[test]
    fn chunk_text_backward_compatibility() {
        let pp = TextDocumentProcessor::new(10, 2, false);
        let chunks = pp
            .process("test.txt", b"This is a test text for chunking")
            .unwrap();
        assert!(chunks.len() > 1);
    }

    // TestFindNearestWhitespace
    #[test]
    fn find_nearest_whitespace() {
        let pp = TextDocumentProcessor::new(1000, 0, true);
        for (text, target, want) in [
            ("hello world test", 8, 5),
            ("hello world test", 8, 5),
            ("hello world", 5, 5),
        ] {
            let runes: Vec<char> = text.chars().collect();
            let pos = pp.find_nearest_whitespace(&runes, target);
            assert!(pos <= runes.len());
            assert_eq!(pos, want, "{text}");
        }
    }

    #[test]
    fn empty_and_unicode_input() {
        let pp = TextDocumentProcessor::new(3, 1, false);
        assert!(pp.process("x", b"").unwrap().is_empty());
        let chunks = pp.process("x", "héllo wörld".as_bytes()).unwrap();
        assert_eq!(chunks[0].content, "hél", "chunks count runes, not bytes");
    }

    #[test]
    fn constructor_defaults() {
        let pp = TextDocumentProcessor::new(0, -3, false);
        assert_eq!((pp.size, pp.overlap), (1000, 0));
        let pp = TextDocumentProcessor::new(10, 10, false);
        assert_eq!(pp.overlap, 5);
    }

    #[test]
    fn file_hash_matches_bytes_hash() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        std::fs::write(&p, "ant").unwrap();
        assert_eq!(file_hash(p.to_str().unwrap()).unwrap(), bytes_hash(b"ant"));
        assert!(file_hash("/does/not/exist")
            .unwrap_err()
            .to_string()
            .starts_with("failed to open file"));
    }
}
