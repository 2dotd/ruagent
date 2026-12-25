//! Port of `pkg/model/provider/rulebased/matcher.go`: a tiny in-memory BM25
//! ranker over short example phrases.
//!
//! It replaces the previous Bleve dependency: routing only ever needs to
//! index a handful of phrases in memory and find the best match for one
//! query, so a full-text search engine was overkill.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// BM25 ranking parameters. These are the textbook defaults and work well for
/// the short example phrases used by routing rules.
const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

/// A single indexed example, tagged with the route it belongs to.
struct Document {
    route_index: usize,
    term_freqs: HashMap<String, usize>,
    length: usize,
}

/// Go `matcher`.
#[derive(Default)]
pub struct Matcher {
    docs: Vec<Document>,
    /// term -> number of documents containing it
    doc_freq: HashMap<String, usize>,
    /// sum of all document lengths
    total_len: usize,
    avg_len: f64,
}

impl Matcher {
    /// Go `newMatcher`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `add`: indexes an example phrase under the given route index.
    ///
    /// Examples that produce no terms after stop-word filtering (empty or
    /// all-stop-word phrases) carry no routing signal and are skipped:
    /// indexing them would skew avg_len and, if every example were empty,
    /// drive avg_len to zero and produce NaN scores.
    pub fn add(&mut self, route_index: usize, text: &str) {
        let terms = tokenize(text);
        if terms.is_empty() {
            return;
        }

        let mut term_freqs: HashMap<String, usize> = HashMap::with_capacity(terms.len());
        for term in &terms {
            *term_freqs.entry(term.clone()).or_insert(0) += 1;
        }
        for term in term_freqs.keys() {
            *self.doc_freq.entry(term.clone()).or_insert(0) += 1;
        }

        self.docs.push(Document {
            route_index,
            term_freqs,
            length: terms.len(),
        });

        self.total_len += terms.len();
        self.avg_len = self.total_len as f64 / self.docs.len() as f64;
    }

    /// Go `bestRoute`: returns the route index of the highest-scoring
    /// document for the query. It reports `false` when no document shares
    /// any term with the query, so the caller can fall back to the default
    /// provider.
    pub fn best_route(&self, query: &str) -> (usize, bool) {
        let query_terms = dedupe(&tokenize(query));
        if query_terms.is_empty() || self.docs.is_empty() {
            return (0, false);
        }

        let mut best_score = 0.0;
        let mut best_route = 0;
        let mut found = false;
        for doc in &self.docs {
            let score = self.score(doc, &query_terms);
            if score > best_score {
                best_score = score;
                best_route = doc.route_index;
                found = true;
            }
        }

        (best_route, found)
    }

    /// Number of indexed documents (Go `len(m.docs)`; tests assert on it).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.docs.len()
    }

    #[cfg(test)]
    fn avg_len(&self) -> f64 {
        self.avg_len
    }

    /// Go `score`: computes the BM25 score of a single document for the
    /// query terms.
    fn score(&self, doc: &Document, query_terms: &[String]) -> f64 {
        let n = self.docs.len() as f64;
        let mut score = 0.0;
        for term in query_terms {
            let Some(&freq) = doc.term_freqs.get(term) else {
                continue;
            };
            let df = *self.doc_freq.get(term).unwrap_or(&0) as f64;

            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            let tf = freq as f64;
            let norm = tf * (BM25_K1 + 1.0)
                / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * doc.length as f64 / self.avg_len));
            score += idf * norm;
        }
        score
    }
}

/// Go `tokenize`: lowercases the text, splits on non-alphanumeric runes, and
/// drops English stop words. Removing stop words is what lets an unrelated
/// query fall through to the fallback model instead of matching on filler
/// words like "the".
pub fn tokenize(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut terms = Vec::new();
    for field in lower.split(|c: char| !c.is_alphanumeric()) {
        if field.is_empty() || stop_words().contains(field) {
            continue;
        }
        terms.push(field.to_owned());
    }
    terms
}

/// Go `dedupe`: returns the unique terms in a stable order (sorted) so a
/// repeated query term contributes to the score only once.
pub fn dedupe(terms: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(terms.len());
    let mut unique: Vec<String> = terms
        .iter()
        .filter(|t| seen.insert((*t).clone()))
        .cloned()
        .collect();
    unique.sort();
    unique
}

/// Go `stopWords`: a small list of common English words that carry no routing
/// signal. It mirrors the kind of filtering Bleve's "en" analyzer performed.
fn stop_words() -> &'static HashSet<&'static str> {
    static WORDS: OnceLock<HashSet<&'static str>> = OnceLock::new();
    WORDS.get_or_init(|| {
        [
            "a", "about", "an", "and", "are", "as", "at", "be", "by", "can", "could", "do", "does",
            "for", "from", "had", "has", "have", "he", "her", "here", "him", "his", "how", "i",
            "if", "in", "into", "is", "it", "its", "me", "my", "of", "on", "or", "please", "she",
            "should", "so", "that", "the", "their", "them", "then", "there", "these", "they",
            "this", "to", "us", "was", "we", "were", "what", "when", "which", "who", "will",
            "with", "would", "you", "your",
        ]
        .into_iter()
        .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Go TestTokenize.
    #[test]
    fn tokenize_lowercases() {
        assert_eq!(tokenize("Hello WORLD"), ["hello", "world"]);
    }

    #[test]
    fn tokenize_splits_on_punctuation() {
        assert_eq!(tokenize("debug this, please!"), ["debug"]);
    }

    #[test]
    fn tokenize_drops_stop_words() {
        assert_eq!(tokenize("what is the weather"), ["weather"]);
    }

    #[test]
    fn tokenize_keeps_numbers() {
        assert_eq!(tokenize("gpt 4o model"), ["gpt", "4o", "model"]);
    }

    #[test]
    fn tokenize_empty() {
        assert!(tokenize("").is_empty());
    }

    #[test]
    fn tokenize_only_stop_words() {
        assert!(tokenize("the and is").is_empty());
    }

    // Go TestDedupe.
    #[test]
    fn dedupe_sorts_and_uniques() {
        let terms: Vec<String> = ["b", "a", "b", "c", "a"].map(str::to_owned).to_vec();
        assert_eq!(dedupe(&terms), ["a", "b", "c"]);
        assert!(dedupe(&[]).is_empty());
    }

    // Go TestMatcher_BestRoute.
    #[test]
    fn matcher_best_route() {
        let mut m = Matcher::new();
        m.add(0, "hello how are you");
        m.add(0, "hi there friend");
        m.add(0, "good morning");
        m.add(1, "explain the algorithm in detail");
        m.add(1, "debug this code");

        for (query, want_route, want_ok) in [
            ("hello there", 0, true),
            ("can you explain this algorithm to me", 1, true),
            ("debug this code please", 1, true),
            ("what is the weather forecast for tomorrow", 0, false),
            ("", 0, false),
        ] {
            let (route, ok) = m.best_route(query);
            assert_eq!(want_ok, ok, "{query}");
            if want_ok {
                assert_eq!(want_route, route, "{query}");
            }
        }
    }

    // Go TestMatcher_Empty.
    #[test]
    fn matcher_empty() {
        let m = Matcher::new();
        let (_, ok) = m.best_route("anything");
        assert!(!ok);
    }

    // Go TestMatcher_RareTermWins.
    #[test]
    fn matcher_rare_term_wins() {
        // "kubernetes" appears in a single document, so it should outweigh a
        // common term shared across many documents.
        let mut m = Matcher::new();
        m.add(0, "deploy code");
        m.add(0, "deploy service");
        m.add(0, "deploy application");
        m.add(1, "kubernetes cluster");

        let (route, ok) = m.best_route("deploy kubernetes");
        assert!(ok);
        assert_eq!(1, route);
    }

    // Go TestMatcher_SkipsEmptyExamples.
    #[test]
    fn matcher_skips_empty_examples() {
        // Examples that are empty or made entirely of stop words carry no
        // routing signal. They must not be indexed, otherwise they skew
        // avg_len and, if every example were empty, produce NaN scores that
        // silently break routing.
        let mut m = Matcher::new();
        m.add(0, "");
        m.add(0, "the and is");
        assert_eq!(0, m.len());
        assert_eq!(0.0, m.avg_len());

        // A real example after the empty ones must still match and keep
        // avg_len sane.
        m.add(1, "deploy kubernetes cluster");
        assert_eq!(1, m.len());
        assert!((m.avg_len() - 3.0).abs() < 1e-9);

        let (route, ok) = m.best_route("deploy kubernetes");
        assert!(ok);
        assert_eq!(1, route);
    }

    // Go TestMatcher_AllEmptyExamples.
    #[test]
    fn matcher_all_empty_examples() {
        // When every example is empty, the matcher stays empty and any query
        // falls through to the fallback rather than returning a NaN-driven
        // false match.
        let mut m = Matcher::new();
        m.add(0, "");
        m.add(1, "the of and");

        let (_, ok) = m.best_route("deploy kubernetes");
        assert!(!ok);
    }
}
