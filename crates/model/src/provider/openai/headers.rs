//! Port of `provider/openai/headers.go`: catalog default headers plus
//! `provider_opts.http_headers`, deduplicated case-insensitively.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::config::ModelConfig;
use crate::provider::catalog;

/// Go `http.CanonicalHeaderKey` for valid tokens: first letter and every
/// letter after `-` upper-cased, the rest lower-cased. Keys with a space or
/// other invalid byte are returned unchanged, as in Go.
pub fn canonical_header_key(name: &str) -> String {
    let valid = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !valid {
        return name.to_owned();
    }
    let mut upper = true;
    name.chars()
        .map(|c| {
            let out = if upper {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            };
            upper = c == '-';
            out
        })
        .collect()
}

/// Go `sanitizeHeaderValue`: strips CR/LF (header injection) and trims.
pub fn sanitize_header_value(value: &str) -> String {
    value.replace(['\r', '\n'], "").trim().to_owned()
}

/// Go `userHeaders`: malformed entries are logged and skipped.
fn user_headers(cfg: &ModelConfig) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(raw) = cfg.provider_opts.get("http_headers") else {
        return out;
    };
    if raw.is_null() {
        return out;
    }
    let Some(map) = raw.as_object() else {
        tracing::warn!(value = %raw, "provider_opts.http_headers must be a map of string to string, ignoring");
        return out;
    };
    for (k, v) in map {
        match v {
            Value::String(s) => {
                out.insert(k.clone(), s.clone());
            }
            other => {
                tracing::warn!(header = %k, value = %other, "provider_opts.http_headers value must be a string, ignoring");
            }
        }
    }
    out
}

/// Go `buildHeaderMap`: catalog defaults first, user config wins.
pub fn build_header_map(cfg: &ModelConfig) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    for (name, value) in &catalog::lookup(&cfg.provider).headers {
        headers.insert(canonical_header_key(name), sanitize_header_value(value));
    }
    for (name, value) in user_headers(cfg) {
        headers.insert(canonical_header_key(&name), sanitize_header_value(&value));
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ModelConfigExt;
    use serde_json::json;

    fn cfg(provider: &str, headers: Option<Value>) -> ModelConfig {
        let mut c = ModelConfig::new(provider, "gpt-4o");
        if let Some(h) = headers {
            c.provider_opts.insert("http_headers".into(), h);
        }
        c
    }

    #[test]
    fn test_canonical_header_key() {
        for (i, w) in [
            ("copilot-integration-id", "Copilot-Integration-Id"),
            ("X-API-KEY", "X-Api-Key"),
            ("authorization", "Authorization"),
            ("has space", "has space"),
        ] {
            assert_eq!(canonical_header_key(i), w);
        }
    }

    #[test]
    fn test_sanitize_header_value() {
        assert_eq!(sanitize_header_value("  a\r\nb\n "), "ab");
        assert_eq!(
            sanitize_header_value("value\r\nInjected: evil"),
            "valueInjected: evil"
        );
    }

    #[test]
    fn copilot_default_header_and_user_override() {
        let h = build_header_map(&cfg("github-copilot", None));
        assert_eq!(
            h.get("Copilot-Integration-Id").map(String::as_str),
            Some("copilot-developer-cli")
        );
        let h = build_header_map(&cfg(
            "github-copilot",
            Some(json!({"copilot-integration-id": "custom"})),
        ));
        assert_eq!(h.len(), 1);
        assert_eq!(h["Copilot-Integration-Id"], "custom");
    }

    #[test]
    fn user_headers_on_other_providers() {
        let h = build_header_map(&cfg("openai", Some(json!({"x-custom": "1", "bad": 2}))));
        assert_eq!(h.len(), 1);
        assert_eq!(h["X-Custom"], "1");
        assert!(build_header_map(&cfg("openai", None)).is_empty());
        assert!(build_header_map(&cfg("openai", Some(json!("nope")))).is_empty());
        assert!(build_header_map(&cfg("openai", Some(Value::Null))).is_empty());
    }
}
