//! Port of `pkg/config/removed_field_hint.go`: when a strict parse fails on a
//! key that an older registered version's schema had, explain that the field
//! was removed instead of suggesting a `version` change.
//!
//! Deviation: Go discovers each version's YAML keys by reflecting over the
//! parser's zero value. Rust has no runtime reflection, so the key sets come
//! from [`super::field_names`], generated from the Go struct tags.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use ruagent_config::versions::Parsers;

use super::field_names;
use super::load::is_unknown_field_error;

fn unknown_field_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"unknown field "([^"]*)""#).unwrap())
}

/// Go `removedFieldHint`.
pub(crate) fn removed_field_hint(version: &str, parse_err: &str, parsers: &Parsers) -> Option<String> {
    if !is_unknown_field_error(parse_err) {
        return None;
    }
    let field = unknown_field_name().captures(parse_err)?[1].to_string();
    let current: i64 = version.parse().ok()?;
    if schema_field_names(parsers, version).contains(field.as_str()) {
        // Still part of the declared version: nested wrong, not removed.
        return None;
    }
    let mut older: Vec<i64> = parsers
        .keys()
        .filter_map(|v| v.parse::<i64>().ok())
        .filter(|n| *n < current)
        .collect();
    older.sort_unstable_by(|a, b| b.cmp(a));
    older.into_iter().find_map(|n| {
        let v = n.to_string();
        schema_field_names(parsers, &v).contains(field.as_str()).then(|| {
            format!(
                "hint: '{field}' was part of config version {v} but has since been removed; delete it from your config instead of lowering the top-level 'version' field"
            )
        })
    })
}

/// Go `schemaFieldNames`: every YAML key reachable from a registered
/// version's root type (empty for unregistered versions).
pub(crate) fn schema_field_names(parsers: &Parsers, version: &str) -> HashSet<&'static str> {
    if !parsers.contains_key(version) {
        return HashSet::new();
    }
    field_names::for_version(version)
        .map(|names| names.iter().copied().collect())
        .unwrap_or_default()
}
