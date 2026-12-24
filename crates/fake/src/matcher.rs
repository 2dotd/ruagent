//! `fake.DefaultMatcher` and `canonicalEvaluatorBody` (pkg/fake/proxy.go).

use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::environment::{json_object, ENCRYPTED_CONFIG_BODY_FIELD};
use crate::proxy::is_evaluator_request;
use crate::transport::ProxyRequest;
use crate::vcr::cassette::{MatcherFn, Request};
use crate::vcr::recorder::default_vcr_matcher;

/// Normalisations applied to both bodies, in Go's order.
static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    let r = |re: &str, rep| (Regex::new(re).expect("static regex"), rep);
    vec![
        // Tool call IDs change between requests.
        r(r"call_[a-z0-9\-]+", "call_ID"),
        // max_tokens varies with models.dev cache state / provider cloning.
        r(r#""(?:max_(?:output_)?tokens|maxOutputTokens)":\d+,?"#, ""),
        // Gemini thinking budget defaults.
        r(r#""thinkingConfig":\{[^}]*\},?"#, ""),
        // OpenAI reasoning config (NoThinking / budget).
        r(r#""reasoning":\{[^}]*\},?"#, ""),
        // tool_choice is sent explicitly now; older cassettes lack it.
        r(r#""tool_choice":"[^"]*",?"#, ""),
        // Machine-specific prompt-file paths.
        r(
            r#"Instructions from: (?:[^\\"\r\n]|\\\\)+"#,
            "Instructions from: FILE",
        ),
    ]
});

/// Applies the DefaultMatcher normalisations to a body.
pub fn normalize(body: &str) -> String {
    RULES.iter().fold(body.to_owned(), |acc, (re, rep)| {
        re.replace_all(&acc, *rep).into_owned()
    })
}

/// `canonicalEvaluatorBody`: JSON object minus the encrypted config, keys sorted,
/// values byte-exact (evaluator evidence is never normalised).
pub fn canonical_evaluator_body(body: &[u8]) -> Option<Vec<u8>> {
    let mut fields = json_object(body)?;
    fields.remove(ENCRYPTED_CONFIG_BODY_FIELD);
    serde_json::to_vec(&fields).ok()
}

/// `DefaultMatcher(onError)`. Bodies are already buffered here, so the read
/// error Go reports through `on_error` cannot happen; the hook is kept for API
/// parity and never called.
pub fn default_matcher(_on_error: Option<Arc<dyn Fn(String) + Send + Sync>>) -> MatcherFn {
    let fallback = default_vcr_matcher();
    Arc::new(move |r: &ProxyRequest, i: &Request| {
        if r.body.is_empty() {
            return fallback(r, i);
        }
        if r.method.as_str() != i.method || r.url != i.url {
            return false;
        }
        if is_evaluator_request(r) {
            return match (
                canonical_evaluator_body(&r.body),
                canonical_evaluator_body(i.body.as_bytes()),
            ) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
        }
        normalize(&String::from_utf8_lossy(&r.body)) == normalize(&i.body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Method;

    fn rec(url: &str, body: &str) -> Request {
        Request {
            method: "POST".into(),
            url: url.into(),
            body: body.into(),
            ..Default::default()
        }
    }

    fn req(url: &str, body: &str) -> ProxyRequest {
        ProxyRequest::new(Method::POST, url).with_body(body.to_owned())
    }

    fn m(body: &str, recorded: &str) -> bool {
        default_matcher(None)(
            &req("https://example.test/v1", body),
            &rec("https://example.test/v1", recorded),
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

    // Go: TestEvaluatorMatcherPreservesEvidence
    #[test]
    fn evaluator_matcher_preserves_evidence() {
        const RECORDED: &str = r#"{"model":"model","questions":{"evaluation":{"instructions":"Assess."}},"state":{"integer":9007199254740993,"id":"call_123"}}"#;
        for path in [
            "/v1/systemone",
            "/v1/decisions",
            "/v1beta/decisions",
            "/development/predict",
        ] {
            let url = format!("https://private.example{path}");
            for (body, want) in [
                (
                    r#"{"state":{"integer":9007199254740993,"id":"call_123"},"questions":{"evaluation":{"instructions":"Assess."}},"model":"model"}"#,
                    true,
                ),
                (
                    r#"{"state":{"integer":9007199254740992,"id":"call_123"},"questions":{"evaluation":{"instructions":"Assess."}},"model":"model"}"#,
                    false,
                ),
                (
                    r#"{"state":{"integer":9007199254740993,"id":"call_456"},"questions":{"evaluation":{"instructions":"Assess."}},"model":"model"}"#,
                    false,
                ),
            ] {
                let r = req(&url, body).with_header("x-cagent-evaluator", "1");
                assert_eq!(
                    default_matcher(None)(&r, &rec(&url, RECORDED)),
                    want,
                    "{path} {body}"
                );
            }
        }
    }

    #[test]
    fn normalizes_dynamic_fields() {
        assert!(m(r#"{"id":"call_abc-123"}"#, r#"{"id":"call_zz9"}"#));
        assert!(m(r#"{"a":1,"max_tokens":32000,"b":2}"#, r#"{"a":1,"b":2}"#));
        assert!(m(r#"{"max_output_tokens":5,"b":2}"#, r#"{"b":2}"#));
        assert!(m(r#"{"maxOutputTokens":5,"b":2}"#, r#"{"b":2}"#));
        assert!(m(
            r#"{"thinkingConfig":{"thinkingBudget":-1},"x":1}"#,
            r#"{"x":1}"#
        ));
        assert!(m(r#"{"reasoning":{"effort":"low"},"x":1}"#, r#"{"x":1}"#));
        assert!(m(r#"{"tool_choice":"auto","x":1}"#, r#"{"x":1}"#));
    }

    #[test]
    fn real_differences_do_not_match() {
        assert!(!m(
            r#"{"content":"What's 2+2?"}"#,
            r#"{"content":"What's 3+3?"}"#
        ));
        // String comparison, like Go: key order matters for non-evaluator bodies.
        assert!(!m(r#"{"a":1,"b":2}"#, r#"{"b":2,"a":1}"#));
        assert!(m(r#"{"c":"héllo 🌍"}"#, r#"{"c":"héllo 🌍"}"#));
    }

    #[test]
    fn method_url_and_empty_body() {
        let mm = default_matcher(None);
        assert!(!mm(
            &ProxyRequest::new(Method::GET, "https://e/v1").with_body("{}"),
            &rec("https://e/v1", "{}")
        ));
        assert!(!mm(&req("https://e/v2", "{}"), &rec("https://e/v1", "{}")));
        assert!(mm(
            &ProxyRequest::new(Method::POST, "https://e/v1"),
            &rec("https://e/v1", "")
        ));
    }

    #[test]
    fn canonical_evaluator_rejects_non_objects() {
        assert_eq!(canonical_evaluator_body(b"[]"), None);
        assert_eq!(canonical_evaluator_body(b"null"), None);
        assert_eq!(canonical_evaluator_body(b"nope"), None);
        assert_eq!(
            canonical_evaluator_body(br#"{"b":1,"encrypted_agent_config":"x","a":2}"#).unwrap(),
            br#"{"a":2,"b":1}"#
        );
    }
}
