//! Port of `pkg/model/provider/providerutil` (provider_opts accessors).
//! `provider_opts` is a JSON map: YAML/JSON numbers arrive as `serde_json::Number`.

use serde_json::{Map, Number, Value};

use crate::config::ProviderOpts;

fn get<'a>(opts: &'a ProviderOpts, key: &str) -> Option<&'a Value> {
    opts.get(key)
}

fn mismatch(key: &str, expected: &str, v: &Value) {
    tracing::debug!(key, expected_type = expected, value = %v, "provider_opts type mismatch, ignoring");
}

pub fn get_provider_opt_float64(opts: &ProviderOpts, key: &str) -> Option<f64> {
    let v = get(opts, key)?;
    let r = v.as_f64();
    if r.is_none() {
        mismatch(key, "numeric", v);
    }
    r
}

/// Accepts integers and integral floats (JSON decodes integers as float64 in Go).
pub fn get_provider_opt_int64(opts: &ProviderOpts, key: &str) -> Option<i64> {
    let v = get(opts, key)?;
    let r = match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64)
                .map(|f| f as i64)
        }),
        _ => None,
    };
    if r.is_none() {
        mismatch(key, "integer", v);
    }
    r
}

/// The original JSON number, so wire output matches Go (`40`, not `40.0`).
pub fn get_provider_opt_number(opts: &ProviderOpts, key: &str) -> Option<Number> {
    match get(opts, key)? {
        Value::Number(n) => Some(n.clone()),
        v => {
            mismatch(key, "numeric", v);
            None
        }
    }
}

pub fn get_provider_opt_bool(opts: &ProviderOpts, key: &str) -> Option<bool> {
    let v = get(opts, key)?;
    let r = v.as_bool();
    if r.is_none() {
        mismatch(key, "bool", v);
    }
    r
}

pub fn get_provider_opt_string_slice(opts: &ProviderOpts, key: &str) -> Option<Vec<String>> {
    let v = get(opts, key)?;
    let r = v.as_array().and_then(|a| {
        a.iter()
            .map(|e| e.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
    });
    if r.is_none() {
        mismatch(key, "list of strings", v);
    }
    r
}

pub const SAMPLING_PROVIDER_OPTS_KEYS: [&str; 5] =
    ["top_k", "repetition_penalty", "seed", "min_p", "typical_p"];

pub fn sampling_provider_opts_keys() -> Vec<&'static str> {
    SAMPLING_PROVIDER_OPTS_KEYS.to_vec()
}

/// Absent, null, "" and an empty list all count as unset.
pub fn has_provider_opt(opts: &ProviderOpts, key: &str) -> bool {
    match get(opts, key) {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    }
}

/// Copies `provider_opts.extra_body` into `extras` (top-level replace, no deep merge).
pub fn merge_extra_body(
    extras: &mut Map<String, Value>,
    opts: &ProviderOpts,
) -> Result<(), String> {
    let Some(raw) = get(opts, "extra_body") else {
        return Ok(());
    };
    let body = raw
        .as_object()
        .ok_or_else(|| "provider_opts.extra_body must be an object".to_string())?;
    for (k, v) in body {
        extras.insert(k.clone(), v.clone());
    }
    Ok(())
}

/// Go `FinalAssistantPrefill` (`prefill.go`): the conversation ends with an
/// assistant message that is not a tool call. Trailing system messages are ignored.
pub fn final_assistant_prefill(messages: &[ruagent_core::chat::Message]) -> bool {
    use ruagent_core::chat::MessageRole;
    messages
        .iter()
        .rev()
        .find(|m| m.role != MessageRole::System)
        .is_some_and(|m| m.role == MessageRole::Assistant && m.tool_calls.is_empty())
}

/// Go `ParseRerankScores` (`rerank.go`): parses `{"scores":[...]}` and checks
/// one score per document. A JSON object embedded in prose is accepted.
pub fn parse_rerank_scores(raw: &str, expected: usize) -> Result<Vec<f64>, String> {
    #[derive(serde::Deserialize)]
    struct RerankResponse {
        #[serde(default)]
        scores: Vec<f64>,
    }
    let raw = raw.trim();
    let try_parse = |s: &str| {
        serde_json::from_str::<RerankResponse>(s)
            .ok()
            .map(|r| r.scores)
    };
    let validate = |scores: Vec<f64>| {
        if scores.len() != expected {
            return Err(format!("expected {expected} scores, got {}", scores.len()));
        }
        Ok(scores)
    };
    if let Some(scores) = try_parse(raw) {
        return validate(scores);
    }
    // The model may wrap the JSON in prose: try the outermost {...} block.
    if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) {
        if end > start {
            if let Some(scores) = try_parse(&raw[start..=end]) {
                return validate(scores);
            }
        }
    }
    Err(format!("invalid rerank JSON: {raw}"))
}

#[cfg(test)]
mod tests {
    // Go TestParseRerankScores (rerank_test.go), 6 subtests.
    #[test]
    fn parse_rerank_scores_cases() {
        assert_eq!(
            parse_rerank_scores(r#"{"scores":[0.9,0.1,0.5]}"#, 3).unwrap(),
            vec![0.9, 0.1, 0.5],
            "valid JSON"
        );
        assert_eq!(
            parse_rerank_scores("  \n{\"scores\":[1]}\n ", 1).unwrap(),
            vec![1.0],
            "surrounding whitespace"
        );
        assert_eq!(
            parse_rerank_scores(
                r#"Here are the scores: {"scores":[0.3,0.7]} hope that helps"#,
                2
            )
            .unwrap(),
            vec![0.3, 0.7],
            "JSON embedded in prose"
        );
        assert_eq!(
            parse_rerank_scores(r#"{"scores":[0.9]}"#, 2).unwrap_err(),
            "expected 2 scores, got 1",
            "wrong score count"
        );
        assert_eq!(
            parse_rerank_scores(r#"scores below: {"scores":[0.9]}"#, 2).unwrap_err(),
            "expected 2 scores, got 1",
            "wrong score count in prose-embedded JSON"
        );
        assert!(
            parse_rerank_scores("not json at all", 1)
                .unwrap_err()
                .contains("invalid rerank JSON"),
            "invalid payload"
        );
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn test_final_assistant_prefill() {
        use ruagent_core::chat::Message;
        use ruagent_core::tools::ToolCall;
        assert!(!final_assistant_prefill(&[]));
        assert!(!final_assistant_prefill(&[Message::user("u")]));
        assert!(final_assistant_prefill(&[
            Message::user("u"),
            Message::assistant("a")
        ]));
        assert!(final_assistant_prefill(&[
            Message::assistant("a"),
            Message::system("s")
        ]));
        let mut call = Message::assistant("");
        call.tool_calls = vec![ToolCall::function("c", "t", "{}")];
        assert!(!final_assistant_prefill(&[Message::user("u"), call]));
        assert!(!final_assistant_prefill(&[Message::system("s")]));
    }

    fn o(v: Value) -> ProviderOpts {
        v.as_object().unwrap().clone().into_iter().collect()
    }

    #[test]
    fn float64_accepts_numbers_only() {
        let opts = o(json!({"f": 0.5, "i": 3, "neg": -2, "s": "1.0", "b": true}));
        assert_eq!(get_provider_opt_float64(&opts, "f"), Some(0.5));
        assert_eq!(get_provider_opt_float64(&opts, "i"), Some(3.0));
        assert_eq!(get_provider_opt_float64(&opts, "neg"), Some(-2.0));
        assert_eq!(get_provider_opt_float64(&opts, "s"), None);
        assert_eq!(get_provider_opt_float64(&opts, "b"), None);
        assert_eq!(get_provider_opt_float64(&opts, "missing"), None);
        assert_eq!(get_provider_opt_float64(&ProviderOpts::new(), "f"), None);
    }

    #[test]
    fn int64_cases() {
        let opts = o(json!({"i": 42, "f": 42.0, "frac": 42.5, "big": u64::MAX, "s": "42"}));
        assert_eq!(get_provider_opt_int64(&opts, "i"), Some(42));
        assert_eq!(get_provider_opt_int64(&opts, "f"), Some(42));
        assert_eq!(get_provider_opt_int64(&opts, "frac"), None);
        assert_eq!(
            get_provider_opt_int64(&opts, "big"),
            None,
            "uint64 overflow rejected"
        );
        assert_eq!(get_provider_opt_int64(&opts, "s"), None);
    }

    #[test]
    fn bool_and_string_slice() {
        let opts =
            o(json!({"b": true, "nb": "true", "l": ["a", "b"], "mixed": ["a", 1], "str": "a"}));
        assert_eq!(get_provider_opt_bool(&opts, "b"), Some(true));
        assert_eq!(get_provider_opt_bool(&opts, "nb"), None);
        assert_eq!(
            get_provider_opt_string_slice(&opts, "l"),
            Some(vec!["a".into(), "b".into()])
        );
        assert_eq!(get_provider_opt_string_slice(&opts, "mixed"), None);
        assert_eq!(get_provider_opt_string_slice(&opts, "str"), None);
    }

    #[test]
    fn sampling_keys_are_a_copy() {
        let mut k = sampling_provider_opts_keys();
        k[0] = "mutated";
        assert_eq!(sampling_provider_opts_keys()[0], "top_k");
    }

    #[test]
    fn has_provider_opt_cases() {
        let opts =
            o(json!({"null": null, "empty": "", "list": [], "s": "x", "zero": 0, "f": false}));
        for (k, want) in [
            ("null", false),
            ("empty", false),
            ("list", false),
            ("missing", false),
            ("s", true),
            ("zero", true),
            ("f", true),
        ] {
            assert_eq!(has_provider_opt(&opts, k), want, "{k}");
        }
    }

    #[test]
    fn merge_extra_body_cases() {
        let mut extras: Map<String, Value> =
            json!({"a": 1, "keep": true}).as_object().unwrap().clone();
        let opts = o(json!({"extra_body": {"a": 2, "nested": {"x": 1}}}));
        merge_extra_body(&mut extras, &opts).unwrap();
        assert_eq!(
            Value::Object(extras),
            json!({"a": 2, "keep": true, "nested": {"x": 1}})
        );
        let mut e = Map::new();
        assert_eq!(
            merge_extra_body(&mut e, &o(json!({"extra_body": "x"}))).unwrap_err(),
            "provider_opts.extra_body must be an object"
        );
        assert!(merge_extra_body(&mut e, &ProviderOpts::new()).is_ok());
    }
}
