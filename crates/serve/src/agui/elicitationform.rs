//! Port of docker-agent `pkg/elicitationform`: the checks a protocol server
//! runs over the elicitation requests it forwards to its client, and over
//! the answers the client sends back — a flat MCP form schema without
//! credential fields, and http(s) URLs.
//!
//! Deviations from the Go source:
//! - Go validates answers with `jsonschema-go`'s resolver. The workspace has
//!   no JSON Schema crate (and the sandbox is offline), so the checks that
//!   resolver performs on exactly the schema subset [`parse`] accepts are
//!   hand-rolled here: type, required, minLength/maxLength (code points, as
//!   `utf8.RuneCountInString` counts), pattern, enum/const (via `oneOf`),
//!   minimum/maximum, minItems/maxItems, items. `format` is annotation-only
//!   in jsonschema-go v0.4.3 (`validate.go` never reads it), so this port
//!   does not assert it either.
//! - `pattern` compiles with the `regex` crate rather than Go's RE2; the
//!   patterns of real forms behave the same.
//! - [`safe_numbers`] assumes well-formed JSON text (always true at the call
//!   sites, which pass `serde_json::to_string` output); Go's decoder would
//!   additionally refuse malformed input.
//! - Error message wording differs from jsonschema-go's; callers only test
//!   for presence.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{Map, Value};

/// Go `MaxBytes`: bounds an elicitation request or answer.
pub const MAX_BYTES: usize = 256 << 10;

/// Go `elicitationform.Form`: a validated form schema.
#[derive(Debug, Clone)]
pub struct Form {
    /// The schema as JSON text (Go `Raw`).
    pub raw: String,
    /// The schema as a decoded object (Go `Schema`).
    pub schema: Map<String, Value>,
    /// The compiled `pattern` regexes of the string fields. jsonschema-go
    /// resolves them at Parse time, so an invalid pattern fails there, not
    /// at Validate.
    patterns: HashMap<String, Regex>,
}

/// Go `Parse`: validates input as an MCP form schema — a flat object of
/// primitive fields, none of which asks for a credential.
pub fn parse(input: &Value) -> Result<Form> {
    let raw = serde_json::to_string(input)?;
    if raw.len() > MAX_BYTES || !safe_numbers(&raw) {
        bail!("unsupported elicitation schema");
    }
    let schema = input
        .as_object()
        .ok_or_else(|| anyhow!("schema is not a JSON object"))?
        .clone();
    if sensitive_labels(&schema)
        || schema.get("type") != Some(&Value::String("object".into()))
        || !only_schema_keys(
            &schema,
            &["type", "properties", "required", "title", "description"],
        )
    {
        bail!("unsupported form schema");
    }
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("missing form properties"))?;
    let mut patterns = HashMap::new();
    for (name, value) in properties {
        let field = match value.as_object() {
            Some(field) if !credential_field(name) && supported_field(field) => field,
            _ => bail!("unsupported form field"),
        };
        if let Some(pattern) = field.get("pattern").and_then(Value::as_str) {
            let compiled =
                Regex::new(pattern).map_err(|e| anyhow!("pattern {pattern:?} is invalid: {e}"))?;
            patterns.insert(name.clone(), compiled);
        }
    }
    Ok(Form {
        raw,
        schema,
        patterns,
    })
}

impl Form {
    /// Go `Form.Validate`: checks an answer against the form. Only declared
    /// fields pass: no extra client data reaches the tool.
    pub fn validate(&self, content: &Map<String, Value>) -> Result<()> {
        self.validate_declared(content)?;
        let encoded = serde_json::to_string(content)?;
        if encoded.len() > MAX_BYTES || !safe_numbers(&encoded) {
            bail!("unsupported content");
        }
        let properties = self.schema.get("properties").and_then(Value::as_object);
        for key in content.keys() {
            let declared = properties.is_some_and(|properties| properties.contains_key(key));
            if !declared {
                bail!("unknown field {key:?}");
            }
        }
        Ok(())
    }

    /// What jsonschema-go's `Resolve`+`Validate` would check of the schema
    /// subset [`parse`] accepts: required fields, then every declared field
    /// the answer carries.
    fn validate_declared(&self, content: &Map<String, Value>) -> Result<()> {
        if let Some(required) = self.schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !content.contains_key(name) {
                    bail!("required field {name:?} is missing");
                }
            }
        }
        let Some(properties) = self.schema.get("properties").and_then(Value::as_object) else {
            return Ok(());
        };
        for (name, field) in properties {
            let Some(value) = content.get(name) else {
                continue;
            };
            // [`parse`] refused every property schema that is not an object.
            let field = field.as_object().expect("parse checked the field shape");
            self.validate_field(name, field, value)?;
        }
        Ok(())
    }

    /// One declared field against the answer, with the `pattern` regex
    /// [`parse`] compiled for it.
    fn validate_field(&self, name: &str, field: &Map<String, Value>, value: &Value) -> Result<()> {
        match field
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "string" => {
                let text = value.as_str().ok_or_else(|| type_error(value, "string"))?;
                if let Some(min) = field.get("minLength").and_then(Value::as_u64) {
                    if (text.chars().count() as u64) < min {
                        bail!("string is shorter than minLength {min}");
                    }
                }
                if let Some(max) = field.get("maxLength").and_then(Value::as_u64) {
                    if (text.chars().count() as u64) > max {
                        bail!("string is longer than maxLength {max}");
                    }
                }
                if let Some(pattern) = field.get("pattern").and_then(Value::as_str) {
                    // parse() compiled every pattern of the form; the
                    // fallback only guards a hand-built Form.
                    let compiled = match self.patterns.get(name) {
                        Some(compiled) => compiled.clone(),
                        None => Regex::new(pattern)?,
                    };
                    if !compiled.is_match(text) {
                        bail!("pattern {pattern:?} does not match");
                    }
                }
                // `format` is annotation-only in jsonschema-go; not asserted.
                if let Some(values) = field.get("enum").and_then(Value::as_array) {
                    if !values.contains(value) {
                        bail!("value is not one of the enum");
                    }
                }
                if let Some(choices) = field.get("oneOf").and_then(Value::as_array) {
                    let matches = choices
                        .iter()
                        .filter(|choice| choice.get("const") == Some(value))
                        .count();
                    if matches != 1 {
                        bail!("value does not match exactly one of the oneOf choices");
                    }
                }
            }
            "number" | "integer" => {
                let number = value.as_f64().ok_or_else(|| type_error(value, "number"))?;
                if field.get("type").and_then(Value::as_str) == Some("integer") {
                    // jsonType: an integer, or a float without a fraction.
                    let whole = value.is_i64() || value.is_u64() || number.fract() == 0.0;
                    if !whole {
                        bail!("type: {value} has type number, want integer");
                    }
                }
                if let Some(min) = field.get("minimum").and_then(Value::as_f64) {
                    if number < min {
                        bail!("number is less than the minimum {min}");
                    }
                }
                if let Some(max) = field.get("maximum").and_then(Value::as_f64) {
                    if number > max {
                        bail!("number is greater than the maximum {max}");
                    }
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    bail!("{}", type_error(value, "boolean"));
                }
            }
            "array" => {
                let elements = value.as_array().ok_or_else(|| type_error(value, "array"))?;
                if let Some(min) = field.get("minItems").and_then(Value::as_u64) {
                    if (elements.len() as u64) < min {
                        bail!("array has fewer items than minItems {min}");
                    }
                }
                if let Some(max) = field.get("maxItems").and_then(Value::as_u64) {
                    if (elements.len() as u64) > max {
                        bail!("array has more items than maxItems {max}");
                    }
                }
                if let Some(items) = field.get("items").and_then(Value::as_object) {
                    if items.get("type").and_then(Value::as_str) == Some("string") {
                        let values = items.get("enum").and_then(Value::as_array);
                        for element in elements {
                            let text = element
                                .as_str()
                                .ok_or_else(|| type_error(element, "string"))?;
                            let allowed = values
                                .map(|values| values.contains(&Value::String(text.into())))
                                .unwrap_or(false);
                            if !allowed {
                                bail!("item {text:?} is not one of the items enum");
                            }
                        }
                    } else if let Some(choices) = items.get("anyOf").and_then(Value::as_array) {
                        for element in elements {
                            let matches = choices
                                .iter()
                                .filter(|choice| choice.get("const") == Some(element))
                                .count();
                            if matches != 1 {
                                bail!("item does not match exactly one of the items anyOf choices");
                            }
                        }
                    }
                }
            }
            other => bail!("unsupported field type {other:?}"),
        }
        Ok(())
    }
}

/// Go `ValidURL`: reports whether a URL elicitation may be shown to the
/// user — an absolute http(s) URL without userinfo.
pub fn valid_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if url.host_str().is_none_or(str::is_empty) {
        return false;
    }
    if !matches!(url.scheme(), "https" | "http") {
        return false;
    }
    // Go checks `u.User == nil`. The url crate only exposes username and
    // password, so an empty userinfo (`https://@host`) would slip through;
    // scan the authority for the '@' separator instead.
    let Some((_scheme, rest)) = raw.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.contains('@')
}

/// Go `OAuthFlow`: reports whether meta marks an elicitation of the MCP
/// OAuth flow, which carries credentials. The metadata key is the Go wire
/// contract with the MCP server, kept verbatim.
pub fn oauth_flow(meta: Option<&Map<String, Value>>) -> bool {
    matches!(
        meta.and_then(|meta| meta.get("docker-agent/type"))
            .and_then(Value::as_str),
        Some("oauth_flow") | Some("oauth_client_credentials")
    )
}

/// Go `SafeNumbers`: reports whether every number in the JSON text survives
/// a float64 round trip.
pub fn safe_numbers(data: &str) -> bool {
    let bytes = data.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if bytes[i] == b'-' {
                    i += 1;
                }
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if !number_round_trips(&data[start..i]) {
                    return false;
                }
            }
            _ => i += 1,
        }
    }
    true
}

/// Go `CredentialField`: reports whether a field name or label asks for a
/// credential.
pub fn credential_field(name: &str) -> bool {
    const TERMS: [&str; 12] = [
        "password",
        "passwd",
        "secret",
        "apikey",
        "accesstoken",
        "refreshtoken",
        "privatekey",
        "recoverycode",
        "creditcard",
        "payment",
        "credential",
        "bearertoken",
    ];
    let normalized: String = name
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect();
    TERMS.iter().any(|term| normalized.contains(*term)) || normalized == "token"
}

/// Go `SensitiveLabels`: reports whether the labels of a schema node ask for
/// a credential.
pub fn sensitive_labels(schema: &Map<String, Value>) -> bool {
    ["title", "description", "cagent/title"].iter().any(|key| {
        schema
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(credential_field)
    })
}

/// Go `onlySchemaKeys`: the object holds none of the keywords outside keys.
fn only_schema_keys(schema: &Map<String, Value>, keys: &[&str]) -> bool {
    schema.keys().all(|key| keys.contains(&key.as_str()))
}

/// Go `supportedField`: one property schema of a form, restricted to the
/// flat primitive subset a form may use.
fn supported_field(field: &Map<String, Value>) -> bool {
    if sensitive_labels(field) {
        return false;
    }
    match field.get("type").and_then(Value::as_str) {
        Some("string") => {
            if !only_schema_keys(
                field,
                &[
                    "type",
                    "title",
                    "description",
                    "default",
                    "minLength",
                    "maxLength",
                    "pattern",
                    "format",
                    "enum",
                    "oneOf",
                ],
            ) {
                return false;
            }
            if let Some(format) = field.get("format") {
                if !matches!(
                    format.as_str(),
                    Some("email") | Some("uri") | Some("date") | Some("date-time")
                ) {
                    return false;
                }
            }
            if field.contains_key("enum") {
                if field.contains_key("oneOf") {
                    return false;
                }
                return string_enum(field.get("enum"));
            }
            if let Some(choices) = field.get("oneOf") {
                return titled_enum(Some(choices));
            }
            true
        }
        Some("number") | Some("integer") => only_schema_keys(
            field,
            &[
                "type",
                "title",
                "description",
                "default",
                "minimum",
                "maximum",
            ],
        ),
        Some("boolean") => only_schema_keys(field, &["type", "title", "description", "default"]),
        Some("array") => {
            if !only_schema_keys(
                field,
                &[
                    "type",
                    "title",
                    "description",
                    "default",
                    "items",
                    "minItems",
                    "maxItems",
                ],
            ) {
                return false;
            }
            let Some(items) = field.get("items").and_then(Value::as_object) else {
                return false;
            };
            if only_schema_keys(items, &["type", "enum"])
                && items.get("type").and_then(Value::as_str) == Some("string")
            {
                return string_enum(items.get("enum"));
            }
            only_schema_keys(items, &["anyOf"]) && titled_enum(items.get("anyOf"))
        }
        _ => false,
    }
}

/// Go `stringEnum`: a non-empty array of strings.
fn string_enum(value: Option<&Value>) -> bool {
    let Some(values) = value.and_then(Value::as_array) else {
        return false;
    };
    !values.is_empty() && values.iter().all(Value::is_string)
}

/// Go `titledEnum`: a non-empty array of `{const, title, description?}`
/// objects with string const and title, none of them credential-labelled.
fn titled_enum(value: Option<&Value>) -> bool {
    let Some(choices) = value.and_then(Value::as_array) else {
        return false;
    };
    if choices.is_empty() {
        return false;
    }
    choices.iter().all(|choice| {
        choice.as_object().is_some_and(|item| {
            !sensitive_labels(item)
                && only_schema_keys(item, &["const", "title", "description"])
                && item.get("const").is_some_and(Value::is_string)
                && item.get("title").is_some_and(Value::is_string)
        })
    })
}

fn type_error(value: &Value, want: &str) -> anyhow::Error {
    anyhow!("type: {value} has type {}, want {want}", json_type(value))
}

/// Go `jsonType` of util.go, for the error message.
fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0) {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// A number's exact value as a normalized decimal: `digits * 10^exp`, sign
/// folded in only for non-zero digits. Go compares with `big.Rat`.
#[derive(Debug, PartialEq)]
struct Rational {
    negative: bool,
    digits: String,
    exp: i64,
}

/// Go `boundedJSONNumber`: the rational of a JSON number text, refused when
/// it is longer than 256 chars or its exponent is outside [-512, 512].
fn bounded_json_number(value: &str) -> Option<Rational> {
    if value.len() > 256 {
        return None;
    }
    if let Some(i) = value.find(['e', 'E']) {
        let exponent: i32 = value[i + 1..].parse().ok()?;
        if !(-512..=512).contains(&exponent) {
            return None;
        }
    }
    Some(rational(value))
}

/// Parses a JSON number text exactly into its normalized rational form.
fn rational(text: &str) -> Rational {
    let (mantissa, exp) = match text.split_once(['e', 'E']) {
        Some((mantissa, exp)) => (mantissa, exp.parse::<i64>().unwrap_or_default()),
        None => (text, 0),
    };
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part, frac_part),
        None => (mantissa, ""),
    };
    let mut digits = format!("{int_part}{frac_part}");
    let mut exp = exp - frac_part.len() as i64;
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        // Zero: one canonical form, signless.
        return Rational {
            negative: false,
            digits: "0".into(),
            exp: 0,
        };
    }
    digits = trimmed.to_string();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
        exp += 1;
    }
    Rational {
        negative,
        digits,
        exp,
    }
}

/// One scanned number: the text must parse, stay under 2^53, and survive a
/// float64 round trip unchanged (Go compares the bounded rationals).
fn number_round_trips(text: &str) -> bool {
    let Some(original) = bounded_json_number(text) else {
        return false;
    };
    let Ok(value) = text.parse::<f64>() else {
        return false;
    };
    if value.is_nan() || value.is_infinite() || value.abs() >= (1u64 << 53) as f64 {
        return false;
    }
    // Rust's LowerExp is the shortest round-trip form, like Go's
    // strconv.FormatFloat(value, 'g', -1, 64).
    let round_trip = format!("{:e}", value);
    let Some(round_trip) = bounded_json_number(&round_trip) else {
        return false;
    };
    original == round_trip
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Go `profile`: the fixture schema of form_test.go.
    fn profile() -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "age": {"type": "integer", "minimum": 0},
            },
            "required": ["name"],
        })
    }

    fn answer(content: Value) -> Map<String, Value> {
        content.as_object().cloned().expect("answer is an object")
    }

    #[test]
    fn parse_accepts_the_profile() {
        // Go TestParse: the profile parses.
        assert!(parse(&profile()).is_ok());
    }

    #[test]
    fn parse_not_an_object() {
        assert!(parse(&json!({"type": "string"})).is_err());
    }

    #[test]
    fn parse_no_properties() {
        assert!(parse(&json!({"type": "object"})).is_err());
    }

    #[test]
    fn parse_nested_object() {
        assert!(parse(&json!({
            "type": "object",
            "properties": {"a": {"type": "object"}},
        }))
        .is_err());
    }

    #[test]
    fn parse_credential_field() {
        assert!(parse(&json!({
            "type": "object",
            "properties": {"password": {"type": "string"}},
        }))
        .is_err());
    }

    #[test]
    fn parse_credential_title() {
        assert!(parse(&json!({
            "type": "object",
            "title": "API key",
            "properties": {"a": {"type": "string"}},
        }))
        .is_err());
    }

    #[test]
    fn parse_unknown_keyword() {
        assert!(parse(&json!({
            "type": "object",
            "properties": {},
            "$ref": "#/x",
        }))
        .is_err());
    }

    #[test]
    fn parse_oversized() {
        assert!(parse(&json!({
            "type": "object",
            "properties": {},
            "description": "x".repeat(MAX_BYTES),
        }))
        .is_err());
    }

    #[test]
    fn validate_accepts_full_and_minimal_answers() {
        // Go TestValidate: both NoError answers.
        let form = parse(&profile()).unwrap();
        assert!(form
            .validate(&answer(json!({"name": "Ada", "age": 36})))
            .is_ok());
        assert!(form.validate(&answer(json!({"name": "Ada"}))).is_ok());
    }

    #[test]
    fn validate_missing_required() {
        let form = parse(&profile()).unwrap();
        assert!(form.validate(&answer(json!({"age": 36}))).is_err());
    }

    #[test]
    fn validate_wrong_type() {
        let form = parse(&profile()).unwrap();
        assert!(form.validate(&answer(json!({"name": 1}))).is_err());
    }

    #[test]
    fn validate_below_minimum() {
        let form = parse(&profile()).unwrap();
        assert!(form
            .validate(&answer(json!({"name": "Ada", "age": -1})))
            .is_err());
    }

    #[test]
    fn validate_undeclared_field() {
        let form = parse(&profile()).unwrap();
        assert!(form
            .validate(&answer(json!({"name": "Ada", "token": "x"})))
            .is_err());
    }

    #[test]
    fn validate_oversized() {
        let form = parse(&profile()).unwrap();
        assert!(form
            .validate(&answer(json!({"name": "x".repeat(MAX_BYTES)})))
            .is_err());
    }

    #[test]
    fn valid_url_accepts_http_and_https() {
        // Go TestValidURL.
        assert!(valid_url("https://example.com/consent"));
        assert!(valid_url("http://localhost:8080/cb"));
    }

    #[test]
    fn valid_url_rejects() {
        for raw in [
            "",
            "/relative",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://user:pw@example.com",
            "https://",
        ] {
            assert!(!valid_url(raw), "{raw}");
        }
    }

    #[test]
    fn oauth_flow_detects_oauth_metadata() {
        // Go TestOAuthFlow.
        assert!(oauth_flow(Some(&answer(
            json!({"docker-agent/type": "oauth_flow"})
        ))));
        assert!(oauth_flow(Some(&answer(
            json!({"docker-agent/type": "oauth_client_credentials"})
        ))));
        assert!(!oauth_flow(Some(&answer(
            json!({"docker-agent/type": "form"})
        ))));
        assert!(!oauth_flow(None));
    }

    #[test]
    fn credential_field_matches_credential_names() {
        // Go TestCredentialField.
        for name in [
            "password",
            "API_KEY",
            "access-token",
            "token",
            "Credit Card",
        ] {
            assert!(credential_field(name), "{name}");
        }
        for name in ["name", "email", "tokens_used"] {
            assert!(!credential_field(name), "{name}");
        }
    }

    #[test]
    fn safe_numbers_round_trips() {
        // Go TestSafeNumbers.
        assert!(safe_numbers(r#"{"a":1,"b":2.5}"#));
        assert!(!safe_numbers(r#"{"a":12345678901234567890123}"#));
    }
}
