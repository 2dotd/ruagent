//! Port of `main.go` `parseSessionOptions` / `jsDocuments` and `bridge.go`
//! `jsObjectToStringMap` / `boolField`: the options object shared by
//! `chat()` and `createSession()`, read from its JSON form.

use std::collections::BTreeMap;

use serde_json::Value;

/// Go caps: the index lives in memory and embedding strategies send every
/// chunk to a model.
pub const MAX_DOCUMENTS: usize = 1000;
pub const MAX_DOCUMENT_BYTES: usize = 16 << 20;

/// Go `sessionOptions` (minus `History`, which only `chat()` sets).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionOptions {
    pub yaml: String,
    pub agent_name: String,
    /// The only environment the session sees; nothing reaches the process env.
    pub env: BTreeMap<String, String>,
    /// Trusted HTTPS egress proxy for SSRF-guarded requests; without it they fail closed.
    pub tool_proxy: String,
    pub oauth_redirect_uri: String,
    pub auto_approve: bool,
    /// Logical path → content: the only thing `type: rag` toolsets can index.
    pub documents: BTreeMap<String, Vec<u8>>,
}

fn string_field(v: &Value, name: &str) -> String {
    v.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// JS truthiness of a JSON value (Go `boolField` uses `Truthy()`).
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Go `jsObjectToStringMap`: non-strings are stringified, null skipped.
fn string_map(v: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(m)) = v else {
        return BTreeMap::new();
    };
    m.iter()
        .filter_map(|(k, v)| match v {
            Value::Null => None,
            Value::String(s) => Some((k.clone(), s.clone())),
            // JS `toString`: arrays join with commas, objects are opaque.
            Value::Array(a) => Some((
                k.clone(),
                a.iter()
                    .map(|x| {
                        x.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| x.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            )),
            Value::Object(_) => Some((k.clone(), "[object Object]".into())),
            other => Some((k.clone(), other.to_string())),
        })
        .collect()
}

/// Go `jsDocuments`: values must be strings, paths non-empty, within the caps.
pub fn documents(v: Option<&Value>) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let m = match v {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Object(m)) => m,
        Some(_) => return Err("must be an object of path to content".into()),
    };
    if m.len() > MAX_DOCUMENTS {
        return Err(format!(
            "{} documents exceed the limit of {MAX_DOCUMENTS}",
            m.len()
        ));
    }
    let mut out = BTreeMap::new();
    let mut total = 0;
    for (path, content) in m {
        if path.trim().is_empty() {
            return Err("document paths must not be empty".into());
        }
        let Some(text) = content.as_str() else {
            return Err(format!("document {path:?} must be a string"));
        };
        total += text.len();
        if total > MAX_DOCUMENT_BYTES {
            return Err(format!(
                "documents exceed the limit of {MAX_DOCUMENT_BYTES} bytes in total"
            ));
        }
        out.insert(path.clone(), text.as_bytes().to_vec());
    }
    Ok(out)
}

/// Go `parseSessionOptions`.
pub fn parse_session_options(opts: &Value) -> Result<SessionOptions, String> {
    if !opts.is_object() {
        return Err("expected an options object".into());
    }
    let Some(yaml) = opts.get("yaml").and_then(Value::as_str) else {
        return Err("options.yaml must be a string".into());
    };
    let documents =
        documents(opts.get("documents")).map_err(|e| format!("options.documents: {e}"))?;
    Ok(SessionOptions {
        yaml: yaml.into(),
        agent_name: string_field(opts, "agentName"),
        env: string_map(opts.get("env")),
        tool_proxy: string_field(opts, "toolProxy"),
        oauth_redirect_uri: string_field(opts, "oauthRedirectURI"),
        auto_approve: truthy(opts.get("autoApprove")),
        documents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn parses_options() {
        let o = parse_session_options(&json!({
            "yaml": "agents: {}", "agentName": "root", "toolProxy": "https://p", "autoApprove": 1,
            "env": {"A": "1", "N": 2, "Z": null}, "documents": {"a.md": "x"}
        }))
        .unwrap();
        assert_eq!(o.agent_name, "root");
        assert!(o.auto_approve);
        assert_eq!(
            o.env,
            BTreeMap::from([("A".into(), "1".into()), ("N".into(), "2".into())])
        );
        assert_eq!(o.documents["a.md"], b"x");
        assert_eq!(
            parse_session_options(&json!("x")).unwrap_err(),
            "expected an options object"
        );
        assert_eq!(
            parse_session_options(&json!({})).unwrap_err(),
            "options.yaml must be a string"
        );
    }

    // Go TestJSDocuments: the security-relevant caps and type checks.
    #[test]
    fn documents_enforce_types_and_limits() {
        assert!(documents(None).unwrap().is_empty());
        assert_eq!(
            documents(Some(&json!([]))).unwrap_err(),
            "must be an object of path to content"
        );
        assert_eq!(
            documents(Some(&json!({" ": "x"}))).unwrap_err(),
            "document paths must not be empty"
        );
        assert_eq!(
            documents(Some(&json!({"a": {"x": 1}}))).unwrap_err(),
            "document \"a\" must be a string"
        );
        let many: serde_json::Map<String, Value> = (0..=MAX_DOCUMENTS)
            .map(|i| (format!("d{i}"), json!("")))
            .collect();
        assert!(documents(Some(&Value::Object(many)))
            .unwrap_err()
            .contains("exceed the limit of 1000"));
        let big = "x".repeat(MAX_DOCUMENT_BYTES / 2 + 1);
        let err = documents(Some(&json!({"a": big, "b": big}))).unwrap_err();
        assert!(err.contains("bytes in total"), "{err}");
    }
}
