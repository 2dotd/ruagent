//! Port of `pkg/fake.DefaultMatcher`: request bodies are compared after the
//! same regex normalisations Go applies to both sides.

use regex::Regex;
use serde_json::{Map, Value};

use super::cassette::Request;

/// `httpclient.EncryptedConfigBodyField`.
const ENCRYPTED_CONFIG_BODY_FIELD: &str = "encrypted_agent_config";

pub struct DefaultMatcher {
    rules: Vec<(Regex, &'static str)>,
}

impl Default for DefaultMatcher {
    fn default() -> Self {
        let rule = |re: &str, rep| (Regex::new(re).expect("static regex"), rep);
        Self {
            // Same order as Go: call IDs, max tokens, thinkingConfig, reasoning,
            // tool_choice, prompt-file paths.
            rules: vec![
                rule(r"call_[a-z0-9\-]+", "call_ID"),
                rule(r#""(?:max_(?:output_)?tokens|maxOutputTokens)":\d+,?"#, ""),
                rule(r#""thinkingConfig":\{[^}]*\},?"#, ""),
                rule(r#""reasoning":\{[^}]*\},?"#, ""),
                rule(r#""tool_choice":"[^"]*",?"#, ""),
                rule(
                    r#"Instructions from: (?:[^\\"\r\n]|\\\\)+"#,
                    "Instructions from: FILE",
                ),
            ],
        }
    }
}

impl DefaultMatcher {
    pub fn normalize(&self, body: &str) -> String {
        self.rules.iter().fold(body.to_owned(), |acc, (re, rep)| {
            re.replace_all(&acc, *rep).into_owned()
        })
    }

    /// `method`/`url` are the rewritten provider request (what Go hands to the
    /// VCR transport); `evaluator` mirrors `isEvaluatorRequest`.
    pub fn matches(
        &self,
        method: &str,
        url: &str,
        body: &[u8],
        evaluator: bool,
        rec: &Request,
    ) -> bool {
        if method != rec.method || url != rec.url {
            return false;
        }
        if body.is_empty() {
            // go-vcr cassette.DefaultMatcher also compares headers etc.; recorded
            // headers are always stripped (RemoveHeadersHook), so method + URL
            // is what effectively decides for body-less requests.
            return rec.body.is_empty();
        }
        let body = String::from_utf8_lossy(body);
        if evaluator {
            return match (
                canonical_evaluator_body(&body),
                canonical_evaluator_body(&rec.body),
            ) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
        }
        // DEVIATION from Go: Go compares the normalised strings, which works
        // because both sides come from the same SDK serializer (identical key
        // order). The Rust client does not replicate the Go SDK's struct field
        // order, and the regex normalisations below can leave a dangling comma
        // that makes the normalised text unparseable, so when both bodies are
        // JSON they are normalised structurally (same keys dropped, same string
        // rewrites) and compared as JSON values; the regex-normalised string
        // comparison stays as the fallback for non-JSON bodies.
        let (a, b) = (self.normalize(&body), self.normalize(&rec.body));
        match (serde_json::from_str::<Value>(&body), serde_json::from_str::<Value>(&rec.body)) {
            (Ok(mut av), Ok(mut bv)) => {
                normalize_value(&mut av);
                normalize_value(&mut bv);
                av == bv
            }
            _ => a == b,
        }
    }
}

/// Keys Go's normalisation rules strip (`max_tokens` variants, `thinkingConfig`,
/// `reasoning`, `tool_choice`). Go's regexes also require a numeric value for
/// the token-count keys; dropping the key regardless of value type is the
/// documented approximation.
const STRIPPED_KEYS: &[&str] = &[
    "max_tokens",
    "max_output_tokens",
    "maxOutputTokens",
    "thinkingConfig",
    "reasoning",
    "tool_choice",
];

/// Call IDs, rewritten on decoded string values (IDs never contain escapes, so
/// Go's text-level regex behaves identically here).
const CALL_ID: &str = r"call_[a-z0-9\-]+";

/// Prompt-file paths on *decoded* strings: a literal backslash is one character
/// (Go's text-level regex handles the JSON-escaped `\\` pairs instead), and the
/// path still stops at a newline.
const INSTRUCTIONS_DECODED: &str = r"Instructions from: (?:[^\r\n\\]|\\)+";

fn normalize_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !STRIPPED_KEYS.contains(&k.as_str()));
            for v in map.values_mut() {
                normalize_value(v);
            }
        }
        Value::Array(items) => {
            for v in items {
                normalize_value(v);
            }
        }
        Value::String(s) => {
            *s = Regex::new(CALL_ID).expect("static regex").replace_all(&*s, "call_ID").into_owned();
            *s = Regex::new(INSTRUCTIONS_DECODED)
                .expect("static regex")
                .replace_all(&*s, "Instructions from: FILE")
                .into_owned();
        }
        _ => {}
    }
}

/// `canonicalEvaluatorBody`: JSON object minus the encrypted config field,
/// re-encoded with sorted keys (Go's `json.Marshal` of a map sorts keys).
pub fn canonical_evaluator_body(body: &str) -> Option<String> {
    let mut fields: Map<String, Value> = serde_json::from_str(body).ok()?;
    fields.remove(ENCRYPTED_CONFIG_BODY_FIELD);
    let sorted: std::collections::BTreeMap<_, _> = fields.into_iter().collect();
    serde_json::to_string(&sorted).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(body: &str) -> Request {
        Request {
            method: "POST".into(),
            url: "https://example.test/v1".into(),
            body: body.into(),
        }
    }

    fn m(body: &str, recorded: &str) -> bool {
        DefaultMatcher::default().matches(
            "POST",
            "https://example.test/v1",
            body.as_bytes(),
            false,
            &rec(recorded),
        )
    }

    // Go: TestDefaultMatcherNormalizesPromptFilePaths
    #[test]
    fn normalizes_prompt_file_paths() {
        let cassette = r#"{"system":[{"text":"Instructions from: FILE\nbody"}]}"#;
        for body in [
            r#"{"system":[{"text":"Instructions from: /tmp/repo/AGENTS.md\nbody"}]}"#,
            r#"{"system":[{"text":"Instructions from: C:\\Users\\runner\\repo\\AGENTS.md\nbody"}]}"#,
        ] {
            assert!(m(body, cassette), "prompt path was not normalized: {body}");
        }
    }

    #[test]
    fn normalizes_call_ids() {
        assert!(m(r#"{"id":"call_abc-123"}"#, r#"{"id":"call_zz9"}"#));
    }

    #[test]
    fn strips_max_tokens_variants() {
        assert!(m(r#"{"a":1,"max_tokens":32000,"b":2}"#, r#"{"a":1,"b":2}"#));
        assert!(m(r#"{"max_output_tokens":5,"b":2}"#, r#"{"b":2}"#));
        assert!(m(r#"{"maxOutputTokens":5,"b":2}"#, r#"{"b":2}"#));
    }

    #[test]
    fn strips_thinking_reasoning_and_tool_choice() {
        assert!(m(
            r#"{"thinkingConfig":{"thinkingBudget":-1},"x":1}"#,
            r#"{"x":1}"#
        ));
        assert!(m(r#"{"reasoning":{"effort":"low"},"x":1}"#, r#"{"x":1}"#));
        assert!(m(r#"{"tool_choice":"auto","x":1}"#, r#"{"x":1}"#));
    }

    #[test]
    fn body_difference_does_not_match() {
        assert!(!m(
            r#"{"content":"What's 2+2?"}"#,
            r#"{"content":"What's 3+3?"}"#
        ));
    }

    #[test]
    fn key_order_does_not_matter() {
        // DEVIATION from Go (string compare): the Rust client serialises keys
        // in a different order than the Go SDK that recorded the cassettes, so
        // normalised JSON values are compared instead of normalised strings.
        assert!(m(r#"{"a":1,"b":2}"#, r#"{"b":2,"a":1}"#));
    }

    #[test]
    fn method_and_url_must_match() {
        let mm = DefaultMatcher::default();
        assert!(!mm.matches("GET", "https://example.test/v1", b"{}", false, &rec("{}")));
        assert!(!mm.matches("POST", "https://example.test/v2", b"{}", false, &rec("{}")));
    }

    #[test]
    fn bodyless_request_matches_on_method_and_url() {
        let mm = DefaultMatcher::default();
        assert!(mm.matches("POST", "https://example.test/v1", b"", false, &rec("")));
        assert!(!mm.matches("POST", "https://example.test/v1", b"", false, &rec("{}")));
    }

    #[test]
    fn unicode_bodies() {
        assert!(m(r#"{"content":"héllo 🌍"}"#, r#"{"content":"héllo 🌍"}"#));
    }

    // Go: TestEvaluatorMatcherPreservesEvidence (canonical body drops only the encrypted field)
    #[test]
    fn evaluator_bodies_are_canonicalised() {
        let mm = DefaultMatcher::default();
        let recorded = rec(r#"{"b":2,"a":"call_x"}"#);
        assert!(mm.matches(
            "POST",
            "https://example.test/v1",
            br#"{"a":"call_x","encrypted_agent_config":"secret","b":2}"#,
            true,
            &recorded
        ));
        // Evaluator evidence is not normalised: call IDs must match exactly.
        assert!(!mm.matches(
            "POST",
            "https://example.test/v1",
            br#"{"a":"call_y","b":2}"#,
            true,
            &recorded
        ));
        assert!(!mm.matches(
            "POST",
            "https://example.test/v1",
            b"not json",
            true,
            &recorded
        ));
        assert_eq!(canonical_evaluator_body("[]"), None);
    }
}
