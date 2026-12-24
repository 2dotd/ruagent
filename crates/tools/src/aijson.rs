//! Port of `github.com/docker/aijson` v0.1.0: strict JSON decode with a narrow
//! set of LLM shape repairs applied only when the strict parse fails.
//!
//! Deviation: Go drives repairs by reflecting on the destination struct. Rust
//! has no reflection, so the destination's JSON schema (the tool's
//! `parameters`) is the prior instead: same four repairs, same order, and the
//! original strict error is returned when repairing does not help.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Which shape repair fired for a single field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    DropNull,
    UnwrapStringArray,
    WrapObjectInArray,
    WrapInArray,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::DropNull => "drop_null",
            Kind::UnwrapStringArray => "unwrap_string_array",
            Kind::WrapObjectInArray => "wrap_object_in_array",
            Kind::WrapInArray => "wrap_in_array",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Go `aijson.OnRepair` callback: receives the repair kinds that fired.
pub type OnRepair<'a> = &'a mut dyn FnMut(&[Kind]);

/// Decodes `data` into `T`, repairing top-level fields of an object payload
/// against `schema` when the strict parse fails. `on_repair` is called only
/// when repairs fired and produced a parseable payload.
pub fn unmarshal<T: DeserializeOwned>(
    data: &[u8],
    schema: &Value,
    on_repair: Option<OnRepair<'_>>,
) -> serde_json::Result<T> {
    let strict_err = match serde_json::from_slice::<T>(data) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    let Some((repaired, kinds)) = repair(data, schema) else {
        return Err(strict_err);
    };
    match serde_json::from_value::<T>(Value::Object(repaired)) {
        Ok(v) => {
            if let Some(cb) = on_repair {
                cb(&kinds);
            }
            Ok(v)
        }
        Err(_) => Err(strict_err),
    }
}

type Repaired = (Map<String, Value>, Vec<Kind>);

fn repair(data: &[u8], schema: &Value) -> Option<Repaired> {
    let props = schema.get("properties")?.as_object()?;
    let Ok(Value::Object(mut raw)) = serde_json::from_slice::<Value>(data) else {
        return None;
    };
    let mut kinds = Vec::new();
    for (name, field_schema) in props {
        let Some(val) = raw.get(name) else { continue };
        let Some((new_val, kind)) = repair_field(val, field_schema) else {
            continue;
        };
        match new_val {
            None => {
                raw.remove(name);
            }
            Some(v) => {
                raw.insert(name.clone(), v);
            }
        }
        kinds.push(kind);
    }
    (!kinds.is_empty()).then_some((raw, kinds))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    String,
    Bool,
    Int,
    Number,
    Array,
    Other,
}

/// Non-null JSON schema type of a node; `["null","array"]` reads as array.
fn shape(schema: &Value) -> Shape {
    let ty = match schema.get("type") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(a)) => {
            let non_null: Vec<&str> = a
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| *t != "null")
                .collect();
            (non_null.len() == 1).then(|| non_null[0])
        }
        _ => None,
    };
    match ty {
        Some("string") => Shape::String,
        Some("boolean") => Shape::Bool,
        Some("integer") => Shape::Int,
        Some("number") => Shape::Number,
        Some("array") => Shape::Array,
        _ => Shape::Other,
    }
}

fn is_scalar(s: Shape) -> bool {
    matches!(s, Shape::String | Shape::Bool | Shape::Int | Shape::Number)
}

fn matches_scalar(v: &Value, s: Shape) -> bool {
    match v {
        Value::String(_) => s == Shape::String,
        Value::Bool(_) => s == Shape::Bool,
        Value::Number(_) => matches!(s, Shape::Int | Shape::Number),
        _ => false,
    }
}

/// `Some((None, DropNull))` deletes the field.
type FieldRepair = (Option<Value>, Kind);

fn repair_field(val: &Value, field_schema: &Value) -> Option<FieldRepair> {
    let field = shape(field_schema);
    if val.is_null() {
        return is_scalar(field).then_some((None, Kind::DropNull));
    }
    if field != Shape::Array || val.is_array() {
        return None;
    }
    let elem = field_schema.get("items").map(shape).unwrap_or(Shape::Other);

    if let Value::String(s) = val {
        let trimmed = s.trim();
        // Unwrap must run before wrap, or a stringified array becomes one element.
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if let Ok(arr @ Value::Array(_)) = serde_json::from_str::<Value>(trimmed) {
                return Some((Some(arr), Kind::UnwrapStringArray));
            }
        }
        return is_scalar(elem).then(|| (Some(Value::Array(vec![val.clone()])), Kind::WrapInArray));
    }
    if let Value::Object(obj) = val {
        if obj.len() != 1 {
            return None;
        }
        let v = obj.values().next()?;
        return (is_scalar(elem) && matches_scalar(v, elem))
            .then(|| (Some(Value::Array(vec![v.clone()])), Kind::WrapObjectInArray));
    }
    matches_scalar(val, elem).then(|| (Some(Value::Array(vec![val.clone()])), Kind::WrapInArray))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize, Default)]
    struct ArgsWithStrings {
        paths: Vec<String>,
        #[serde(default)]
        #[allow(dead_code)]
        json: bool,
    }

    fn strings_schema() -> Value {
        json!({"type":"object","properties":{
            "paths":{"type":["null","array"],"items":{"type":"string"}},
            "json":{"type":"boolean"}}})
    }

    fn run<T: DeserializeOwned>(
        data: &str,
        schema: &Value,
    ) -> (serde_json::Result<T>, Option<Vec<Kind>>) {
        let mut kinds = None;
        let mut cb = |k: &[Kind]| kinds = Some(k.to_vec());
        let r = unmarshal::<T>(data.as_bytes(), schema, Some(&mut cb));
        (r, kinds)
    }

    #[test]
    fn valid_input_unchanged() {
        let (r, k) = run::<ArgsWithStrings>(r#"{"paths":["a.txt"]}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["a.txt"]);
        assert!(
            k.is_none(),
            "OnRepair must not fire when the strict parse already succeeded"
        );
    }

    #[test]
    fn unwraps_stringified_array() {
        let (r, k) =
            run::<ArgsWithStrings>(r#"{"paths": "[\"a.txt\",\"b.txt\"]"}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["a.txt", "b.txt"]);
        assert_eq!(k.unwrap(), vec![Kind::UnwrapStringArray]);
    }

    #[test]
    fn wraps_bare_string() {
        let (r, k) = run::<ArgsWithStrings>(r#"{"paths": "only.txt"}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["only.txt"]);
        assert_eq!(k.unwrap(), vec![Kind::WrapInArray]);
    }

    #[test]
    fn wraps_single_object_placeholder() {
        let (r, k) =
            run::<ArgsWithStrings>(r#"{"paths": {"path": "only.txt"}}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["only.txt"]);
        assert_eq!(k.unwrap(), vec![Kind::WrapObjectInArray]);
    }

    #[test]
    fn ordering_prevents_double_wrap() {
        let (r, _) = run::<ArgsWithStrings>(r#"{"paths": "[\"a\",\"b\"]"}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["a", "b"]);
    }

    // Go's strictInt case: serde's plain i64 rejects null like a strict UnmarshalJSON.
    #[test]
    fn drops_null_for_primitive() {
        #[derive(Deserialize)]
        struct Strict {
            #[serde(default)]
            n: i64,
        }
        let schema = json!({"type":"object","properties":{"n":{"type":"integer"}}});
        let (r, k) = run::<Strict>(r#"{"n": null}"#, &schema);
        assert_eq!(r.unwrap().n, 0);
        assert_eq!(k.unwrap(), vec![Kind::DropNull]);
    }

    // Go: stdlib accepts null into int; Rust equivalent is Option<i64>.
    #[test]
    fn null_accepted_by_destination_is_not_repaired() {
        #[derive(Deserialize)]
        struct A {
            n: Option<i64>,
        }
        let schema = json!({"type":"object","properties":{"n":{"type":"integer"}}});
        let (r, k) = run::<A>(r#"{"n": null}"#, &schema);
        assert_eq!(r.unwrap().n, None);
        assert!(k.is_none(), "valid input must not invoke OnRepair");
    }

    #[test]
    fn unrepairable_input_returns_original_error() {
        let (r, _) = run::<ArgsWithStrings>("{not even json", &strings_schema());
        let e = r.unwrap_err();
        assert!(e.is_syntax(), "expected a syntax error, got {e}");
    }

    #[test]
    fn schema_is_the_prior() {
        #[derive(Deserialize)]
        struct W {
            #[allow(dead_code)]
            path: String,
            content: String,
        }
        let schema = json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}}});
        let (r, _) = run::<W>(r#"{"path":"f.txt","content":"[1,2,3]"}"#, &schema);
        assert_eq!(r.unwrap().content, "[1,2,3]");
    }

    #[test]
    fn repairs_multiple_fields_in_one_call() {
        #[derive(Deserialize)]
        struct Combo {
            paths: Vec<String>,
            tags: Vec<String>,
        }
        let schema = json!({"type":"object","properties":{
            "paths":{"type":"array","items":{"type":"string"}},
            "tags":{"type":"array","items":{"type":"string"}}}});
        let (r, k) = run::<Combo>(r#"{"paths":"only.txt","tags":"[\"go\",\"ai\"]"}"#, &schema);
        let c = r.unwrap();
        assert_eq!(c.paths, vec!["only.txt"]);
        assert_eq!(c.tags, vec!["go", "ai"]);
        assert_eq!(k.unwrap().len(), 2);
    }

    // Go embedded-struct case: flattened fields share the top-level object.
    #[test]
    fn visits_flattened_fields() {
        #[derive(Deserialize)]
        struct Base {
            files: Vec<String>,
        }
        #[derive(Deserialize)]
        struct With {
            #[serde(flatten)]
            base: Base,
            #[serde(default)]
            #[allow(dead_code)]
            extra: String,
        }
        let schema = json!({"type":"object","properties":{
            "files":{"type":"array","items":{"type":"string"}},"extra":{"type":"string"}}});
        let (r, _) = run::<With>(r#"{"files":"only.txt"}"#, &schema);
        assert_eq!(r.unwrap().base.files, vec!["only.txt"]);
    }

    #[test]
    fn leaves_valid_array_untouched() {
        let (r, k) = run::<ArgsWithStrings>(r#"{"paths": ["a","b"]}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["a", "b"]);
        assert!(k.is_none());
    }

    #[test]
    fn no_options() {
        let r = unmarshal::<ArgsWithStrings>(br#"{"paths":"only.txt"}"#, &strings_schema(), None);
        assert_eq!(r.unwrap().paths, vec!["only.txt"]);
    }

    #[test]
    fn refuses_multi_key_object_as_array() {
        let (r, _) = run::<ArgsWithStrings>(
            r#"{"paths": {"path": "a.txt", "extra": "ignore"}}"#,
            &strings_schema(),
        );
        assert!(r.is_err());
    }

    // Edge cases beyond Go.
    #[test]
    fn wraps_bare_number_into_integer_array() {
        #[derive(Deserialize)]
        struct A {
            ids: Vec<i64>,
        }
        let schema = json!({"properties":{"ids":{"type":"array","items":{"type":"integer"}}}});
        let (r, k) = run::<A>(r#"{"ids": 7}"#, &schema);
        assert_eq!(r.unwrap().ids, vec![7]);
        assert_eq!(k.unwrap(), vec![Kind::WrapInArray]);
    }

    #[test]
    fn does_not_wrap_string_into_object_array() {
        #[derive(Deserialize)]
        struct A {
            #[allow(dead_code)]
            items: Vec<std::collections::HashMap<String, String>>,
        }
        let schema = json!({"properties":{"items":{"type":"array","items":{"type":"object"}}}});
        let (r, _) = run::<A>(r#"{"items": "x"}"#, &schema);
        assert!(r.is_err());
    }

    #[test]
    fn non_object_payload_returns_original_error() {
        let (r, _) = run::<ArgsWithStrings>(r#"["a"]"#, &strings_schema());
        assert!(r.is_err());
    }

    #[test]
    fn unicode_values_survive_repair() {
        let (r, _) =
            run::<ArgsWithStrings>(r#"{"paths": "日本語/ファイル.txt"}"#, &strings_schema());
        assert_eq!(r.unwrap().paths, vec!["日本語/ファイル.txt"]);
    }

    #[test]
    fn kind_names_match_go() {
        assert_eq!(Kind::DropNull.as_str(), "drop_null");
        assert_eq!(Kind::UnwrapStringArray.as_str(), "unwrap_string_array");
        assert_eq!(Kind::WrapObjectInArray.as_str(), "wrap_object_in_array");
        assert_eq!(Kind::WrapInArray.as_str(), "wrap_in_array");
    }
}
