//! Port of `pkg/tools/result_meta.go`.

use serde::de::DeserializeOwned;
use serde_json::Value;

/// Go `DecodeResultMeta`: decodes tool result metadata; null/invalid → None.
pub fn decode_result_meta<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    match value {
        None | Some(Value::Null) => None,
        Some(v) => serde_json::from_value(v.clone())
            .ok()
            .or_else(|| serde_json::from_value(integral_floats(v)).ok()),
    }
}

// Go marshals float64(3) as `3`, so in-process float metadata decodes into ints.
fn integral_floats(v: &Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Value::from(f as i64),
            _ => v.clone(),
        },
        Value::Array(a) => Value::Array(a.iter().map(integral_floats).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), integral_floats(v)))
                .collect(),
        ),
        _ => v.clone(),
    }
}

/// Raw-JSON variant (hook / API payloads).
pub fn decode_result_meta_raw<T: DeserializeOwned>(raw: &str) -> Option<T> {
    let v: Value = serde_json::from_str(raw.trim()).ok()?;
    decode_result_meta(Some(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Meta {
        count: i64,
    }

    #[test]
    fn decode_result_meta_cases() {
        assert_eq!(
            decode_result_meta::<Meta>(Some(&json!({"count": 3}))),
            Some(Meta { count: 3 })
        );
        assert_eq!(
            decode_result_meta::<Meta>(Some(&json!({"count": 3.0}))),
            Some(Meta { count: 3 })
        );
        assert_eq!(
            decode_result_meta_raw::<Meta>(r#"{"count":3}"#),
            Some(Meta { count: 3 })
        );
        assert_eq!(decode_result_meta::<Meta>(None), None);
        assert_eq!(decode_result_meta_raw::<Meta>("null"), None);
        assert_eq!(decode_result_meta_raw::<Meta>(" null "), None);
        assert_eq!(decode_result_meta_raw::<Meta>("invalid"), None);
        assert_eq!(decode_result_meta::<Meta>(Some(&json!("foreign"))), None);
        let items: Vec<String> = decode_result_meta_raw("[]").unwrap();
        assert!(items.is_empty());
    }
}
