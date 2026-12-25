//! Port of `pkg/config/flavors.go`: named YAML patches from the document's
//! top-level `flavors` section, applied to the raw document before parsing.
//!
//! Merge semantics follow JSON Merge Patch (RFC 7386): mappings merge
//! recursively, scalars and sequences replace, explicit null deletes. A key
//! ending in `+` appends to a sequence (promoting a scalar base), a key ending
//! in `-` removes entries (by key from a mapping; by equality or mapping
//! subset-match from a sequence). serde_yaml's `Mapping` keeps document order
//! like goccy's `MapSlice`, so agent order survives.

use serde_yaml::{Mapping, Value};
use tracing::debug;

use crate::error::{Error, Result};

/// Go `applyFlavors`. Returns `data` unchanged when no flavor applied.
pub(crate) fn apply_flavors(data: &[u8], enabled: &[String]) -> Result<Vec<u8>> {
    if enabled.is_empty() {
        return Ok(data.to_vec());
    }
    let mut doc: Value = serde_yaml::from_slice(data)
        .and_then(|mut v: Value| v.apply_merge().map(|_| v))
        .map_err(|e| Error::msg(format!("parsing config file for flavors\n{e}")))?;
    let mut doc_map = match std::mem::take(&mut doc) {
        Value::Mapping(m) => m,
        Value::Null => Mapping::new(),
        _ => {
            return Err(Error::msg(
                "parsing config file for flavors\ndocument must be a mapping",
            ))
        }
    };

    // Snapshot so later patches cannot redefine flavors applied after them.
    let flavors = match doc_map.get("flavors") {
        Some(Value::Mapping(m)) => m.clone(),
        _ => Mapping::new(),
    };

    let mut patched = false;
    for name in enabled {
        let Some(patch) = flavors.get(name.as_str()) else {
            debug!(flavor = %name, "Flavor not defined in config; ignoring");
            continue;
        };
        let patch_map = match patch {
            Value::Null => continue, // declared but empty: no-op
            Value::Mapping(m) => m,
            _ => {
                return Err(Error::msg(format!(
                    "flavor {name:?} must be a mapping to merge into the config"
                )))
            }
        };
        let merged = merge_patch(Value::Mapping(doc_map), patch_map)
            .map_err(|e| Error::msg(format!("applying flavor {name:?}: {e}")))?;
        doc_map = match merged {
            Value::Mapping(m) => m,
            _ => {
                return Err(Error::msg(format!(
                    "applying flavor {name:?} did not produce a mapping"
                )))
            }
        };
        patched = true;
    }
    if !patched {
        return Ok(data.to_vec());
    }
    serde_yaml::to_string(&Value::Mapping(doc_map))
        .map(String::into_bytes)
        .map_err(|e| Error::msg(format!("marshalling config after applying flavors: {e}")))
}

/// Go `mergePatch` for a mapping patch (non-mapping patches replace).
pub(crate) fn merge_patch(base: Value, patch: &Mapping) -> std::result::Result<Value, String> {
    let mut out = match base {
        Value::Mapping(m) => m,
        _ => Mapping::new(),
    };
    for (key, value) in patch {
        if let Some(k) = key.as_str() {
            if let Some(stripped) = k.strip_suffix('+') {
                append_patch(&mut out, stripped, value)?;
                continue;
            }
            if let Some(stripped) = k.strip_suffix('-') {
                remove_patch(&mut out, stripped, value)?;
                continue;
            }
        }
        if value.is_null() {
            out.shift_remove(key);
            continue;
        }
        let merged = match value {
            // New keys still get the full patch treatment (RFC 7386 merges
            // against an empty object) so nested nulls and +/- normalize.
            Value::Mapping(pm) => merge_patch(out.get(key).cloned().unwrap_or(Value::Null), pm)?,
            other => other.clone(),
        };
        match out.get_mut(key) {
            Some(slot) => *slot = merged,
            None => {
                out.insert(key.clone(), merged);
            }
        }
    }
    Ok(Value::Mapping(out))
}

/// Go `appendPatch`: `key+` appends a sequence, creating it when absent or
/// null; a scalar base becomes a one-element sequence first.
fn append_patch(out: &mut Mapping, key: &str, value: &Value) -> std::result::Result<(), String> {
    let Value::Sequence(items) = value else {
        return Err(format!("append key {:?}: value must be a sequence", format!("{key}+")));
    };
    let Some(slot) = out.get_mut(key) else {
        out.insert(Value::String(key.into()), Value::Sequence(items.clone()));
        return Ok(());
    };
    let mut existing = match std::mem::take(slot) {
        Value::Null => Vec::new(),
        Value::Sequence(s) => s,
        Value::Mapping(m) => {
            *slot = Value::Mapping(m);
            return Err(format!(
                "append key {:?}: existing value for {key:?} is a mapping, not a sequence",
                format!("{key}+")
            ));
        }
        scalar => vec![scalar],
    };
    existing.extend(items.iter().cloned());
    *slot = Value::Sequence(existing);
    Ok(())
}

/// Go `removePatch`. A missing or null base is a no-op.
fn remove_patch(out: &mut Mapping, key: &str, value: &Value) -> std::result::Result<(), String> {
    let Value::Sequence(items) = value else {
        return Err(format!("remove key {:?}: value must be a sequence", format!("{key}-")));
    };
    let Some(slot) = out.get_mut(key) else {
        return Ok(());
    };
    match slot {
        Value::Null => {}
        Value::Sequence(base) => {
            base.retain(|elem| !items.iter().any(|m| matches_element(elem, m)));
        }
        Value::Mapping(base) => {
            if items.iter().any(|m| m.is_mapping() || m.is_sequence()) {
                return Err(format!(
                    "remove key {:?}: entries must be key names when removing from a mapping",
                    format!("{key}-")
                ));
            }
            base.retain(|k, _| !items.contains(k));
        }
        _ => {
            return Err(format!(
                "remove key {:?}: existing value for {key:?} is not a sequence or mapping",
                format!("{key}-")
            ))
        }
    }
    Ok(())
}

/// Go `matchesElement`: mappings subset-match recursively, everything else
/// compares by deep equality.
fn matches_element(elem: &Value, matcher: &Value) -> bool {
    let Value::Mapping(want) = matcher else {
        return elem == matcher;
    };
    let Value::Mapping(have) = elem else {
        return false;
    };
    want.iter()
        .all(|(k, v)| have.get(k).is_some_and(|h| matches_element(h, v)))
}

#[cfg(test)]
#[path = "flavors_tests.rs"]
mod tests;
