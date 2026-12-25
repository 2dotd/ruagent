//! Strict YAML decoding (Go `yaml.Strict()` / `DisallowUnknownField`).
//!
//! serde's `deny_unknown_fields` is compile-time and breaks `flatten`, while
//! Go toggles strictness per decode (latest parse is strict, the legacy
//! JSON-clone upgrade is lenient). We therefore decode through
//! `serde_ignored` and turn the first ignored key into an
//! `unknown field "<key>"` error, matching goccy/go-yaml's message.
//!
//! Custom deserializers that buffer into a [`serde_yaml::Value`] call
//! [`from_value`] for their struct branches so nested strictness survives.

use std::cell::Cell;

use serde::de::DeserializeOwned;

thread_local! {
    static LENIENT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` with unknown keys silently ignored (Go `json.Unmarshal` semantics).
pub fn lenient<R>(f: impl FnOnce() -> R) -> R {
    let prev = LENIENT.with(|l| l.replace(true));
    let out = f();
    LENIENT.with(|l| l.set(prev));
    out
}

pub fn is_lenient() -> bool {
    LENIENT.with(|l| l.get())
}

/// Error text for an unknown key, e.g. `unknown field "typo" at agents.root.typo`.
pub fn unknown_field_message(path: &str) -> String {
    let leaf = path.rsplit('.').next().unwrap_or(path);
    let leaf = leaf.trim_start_matches('?');
    if path == leaf || path.is_empty() {
        format!("unknown field \"{leaf}\"")
    } else {
        format!("unknown field \"{leaf}\" at {path}")
    }
}

/// Decodes `value` into `T`, failing on the first unknown key unless lenient.
/// Merge keys are resolved here too, so custom deserializers reached through a
/// plain `serde_yaml::from_str` (no [`parse_document`]) still accept `<<`.
pub fn from_value<T: DeserializeOwned>(
    mut value: serde_yaml::Value,
) -> Result<T, serde_yaml::Error> {
    value.apply_merge()?;
    let mut unknown: Option<String> = None;
    let out: T = serde_ignored::deserialize(value, |path| {
        if unknown.is_none() {
            unknown = Some(path.to_string());
        }
    })?;
    match unknown {
        Some(path) if !is_lenient() => Err(serde::de::Error::custom(unknown_field_message(&path))),
        _ => Ok(out),
    }
}

/// Like [`from_value`] but for use inside a `Deserialize` impl.
pub fn from_value_de<T: DeserializeOwned, E: serde::de::Error>(
    value: serde_yaml::Value,
) -> Result<T, E> {
    from_value(value).map_err(E::custom)
}

/// Strictly decodes a YAML/JSON document (JSON is valid YAML).
/// YAML merge keys (`<<: *anchor`) are resolved first, as goccy does.
pub fn from_slice<T: DeserializeOwned>(data: &[u8]) -> Result<T, serde_yaml::Error> {
    from_value(parse_document(data)?)
}

/// Parses a YAML document into a value with merge keys applied.
pub fn parse_document(data: &[u8]) -> Result<serde_yaml::Value, serde_yaml::Error> {
    let mut value: serde_yaml::Value = serde_yaml::from_slice(data)?;
    value.apply_merge()?;
    Ok(value)
}

/// Unknown keys are tolerated by [`from_value`] only for the top-level
/// `Option`-less null document: Go decodes an empty file to a zero struct.
pub fn is_null_document(data: &[u8]) -> bool {
    matches!(
        serde_yaml::from_slice::<serde_yaml::Value>(data),
        Ok(serde_yaml::Value::Null)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq, Default)]
    #[serde(default)]
    struct Inner {
        a: String,
    }
    #[derive(Debug, Deserialize, PartialEq, Default)]
    #[serde(default)]
    struct Outer {
        inner: Inner,
        list: Vec<Inner>,
    }

    #[test]
    fn rejects_unknown_nested_key() {
        let err = from_slice::<Outer>(b"inner:\n  a: x\n  typo: 1\n").unwrap_err();
        assert!(err.to_string().contains("unknown field \"typo\""), "{err}");
        let err = from_slice::<Outer>(b"list:\n  - a: x\n  - b: 1\n").unwrap_err();
        assert!(err.to_string().contains("unknown field \"b\""), "{err}");
    }

    #[test]
    fn lenient_ignores_unknown_keys() {
        let v: serde_yaml::Value = serde_yaml::from_str("inner: {a: x, typo: 1}").unwrap();
        let out: Outer = lenient(|| from_value(v)).unwrap();
        assert_eq!(out.inner.a, "x");
        assert!(!is_lenient());
    }

    #[test]
    fn message_format() {
        assert_eq!(unknown_field_message("typo"), "unknown field \"typo\"");
        assert_eq!(
            unknown_field_message("agents.root.typo"),
            "unknown field \"typo\" at agents.root.typo"
        );
    }
}
