//! Port of `pkg/model/provider/anthropic/strict_tools_test.go`.

use std::collections::BTreeMap;

use pretty_assertions::assert_eq;
use ruagent_core::tools::Tool;
use serde_json::{json, Map, Value};

use super::*;
use crate::provider::anthropic::convert::convert_tools;

/// Go `strictObject`.
pub(crate) fn strict_object(props: Value, required: &[&str]) -> Value {
    let mut m = json!({"type": "object", "properties": props, "additionalProperties": false});
    if !required.is_empty() {
        m["required"] = json!(required);
    }
    m
}

/// Go `strictTool`.
pub(crate) fn strict_tool(name: &str, schema: Value) -> Tool {
    Tool {
        name: name.into(),
        description: name.into(),
        parameters: schema,
        ..Default::default()
    }
}

/// Go `makeTools` / `makeBetaTools`: the converter keeps every root keyword,
/// so no ExtraFields restoration is needed.
fn make_tools(tools: &[Tool]) -> Vec<Value> {
    convert_tools(tools).unwrap()
}

/// Go `toolStrictFlags` / `betaStrictFlags`.
fn flags(params: &[Value]) -> BTreeMap<String, bool> {
    params
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap().to_owned(),
                p.get("strict") == Some(&Value::Bool(true)),
            )
        })
        .collect()
}

fn all() -> StrictToolsSelection {
    StrictToolsSelection {
        all: true,
        names: Vec::new(),
    }
}

fn named(names: &[&str]) -> StrictToolsSelection {
    StrictToolsSelection {
        all: false,
        names: names.iter().map(|n| (*n).to_owned()).collect(),
    }
}

fn opts(v: Value) -> ProviderOpts {
    v.as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn want(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
}

#[test]
fn test_strict_tools_opt() {
    // absent
    assert!(strict_tools_opt(&ProviderOpts::new()).is_none());
    assert!(strict_tools_opt(&opts(json!({"top_k": 40}))).is_none());
    // bool
    assert!(
        strict_tools_opt(&opts(json!({"strict_tools": true})))
            .unwrap()
            .all
    );
    assert!(strict_tools_opt(&opts(json!({"strict_tools": false}))).is_none());
    // names
    let sel = strict_tools_opt(&opts(json!({"strict_tools": ["search", "book"]}))).unwrap();
    assert!(!sel.all);
    assert_eq!(sel.names, ["search", "book"]);
    // invalid
    for v in [json!([]), json!("search"), json!(["search", 1])] {
        assert!(
            strict_tools_opt(&opts(json!({"strict_tools": v}))).is_none(),
            "{v}"
        );
    }
}

#[test]
fn test_strict_tools_optional_properties_stay_optional() {
    let schema = strict_object(
        json!({"city": {"type": "string"}, "units": {"type": "string", "enum": ["c", "f"]}}),
        &["city"],
    );
    let mut params = make_tools(&[strict_tool("weather", schema)]);
    let before = params[0]["input_schema"].clone();
    all().apply(&mut params, None).unwrap();
    assert_eq!(flags(&params), want(&[("weather", true)]));
    assert_eq!(
        params[0]["input_schema"], before,
        "input_schema must be untouched"
    );
    assert_eq!(params[0]["input_schema"]["required"], json!(["city"]));
}

#[test]
fn test_strict_tools_does_not_mutate_caller_schema() {
    let schema = strict_object(
        json!({"filter": strict_object(json!({"q": {"type": "string"}}), &[])}),
        &[],
    );
    let snapshot = schema.clone();
    let tools = [strict_tool("search", schema)];
    let mut params = make_tools(&tools);
    named(&["search"]).apply(&mut params, None).unwrap();
    assert_eq!(tools[0].parameters, snapshot);
    assert_eq!(params[0]["strict"], json!(true));
}

#[test]
fn test_strict_tools_eligibility() {
    let with_defs = |mut m: Value, defs: Value| {
        m["$defs"] = defs;
        m
    };
    let rows: Vec<(&str, Value, &str)> = vec![
        (
            "flat object",
            strict_object(json!({"q": {"type": "string"}}), &["q"]),
            "",
        ),
        (
            "nullable and anyOf",
            strict_object(
                json!({
                    "limit": {"type": ["integer", "null"]},
                    "id": {"anyOf": [{"type": "string"}, {"type": "integer"}]},
                }),
                &[],
            ),
            "",
        ),
        (
            "local ref",
            with_defs(
                strict_object(json!({"a": {"$ref": "#/$defs/addr"}}), &["a"]),
                json!({"addr": strict_object(json!({"zip": {"type": "string"}}), &["zip"])}),
            ),
            "",
        ),
        (
            "supported format and minItems",
            strict_object(
                json!({
                    "when": {"type": "string", "format": "date-time"},
                    "tags": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                }),
                &[],
            ),
            "",
        ),
        (
            "root without additionalProperties false",
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            "#: object must set additionalProperties to false",
        ),
        (
            "nested open object",
            strict_object(
                json!({"opts": {"type": "object", "properties": {"x": {"type": "string"}}}}),
                &[],
            ),
            "#/properties/opts: object must set additionalProperties to false",
        ),
        (
            "additionalProperties true",
            json!({"type": "object", "properties": {}, "additionalProperties": true}),
            "additionalProperties to false",
        ),
        (
            "additionalProperties schema",
            json!({"type": "object", "properties": {}, "additionalProperties": {"type": "string"}}),
            "additionalProperties to false",
        ),
        (
            "nested unsupported keyword in array items",
            strict_object(
                json!({"ids": {"type": "array", "items": {"type": "integer", "minimum": 0}}}),
                &[],
            ),
            r#"#/properties/ids/items: keyword "minimum" is not supported"#,
        ),
        (
            "oneOf",
            strict_object(json!({"v": {"oneOf": [{"type": "string"}]}}), &[]),
            r#"keyword "oneOf""#,
        ),
        (
            "unsupported format",
            strict_object(json!({"v": {"type": "string", "format": "binary"}}), &[]),
            "format binary is not supported",
        ),
        (
            "minItems above one",
            strict_object(
                json!({"v": {"type": "array", "minItems": 2, "items": {"type": "string"}}}),
                &[],
            ),
            "minItems must be 0 or 1",
        ),
        (
            "complex enum",
            strict_object(json!({"v": {"enum": [{"a": 1}]}}), &[]),
            "enum values must be",
        ),
        (
            "external ref",
            strict_object(json!({"v": {"$ref": "http://example.com/s.json"}}), &[]),
            "only local $ref",
        ),
        (
            "dangling ref",
            strict_object(json!({"v": {"$ref": "#/$defs/missing"}}), &[]),
            "does not resolve",
        ),
        (
            "recursive ref",
            with_defs(
                strict_object(json!({"n": {"$ref": "#/$defs/node"}}), &[]),
                json!({"node": strict_object(json!({"next": {"$ref": "#/$defs/node"}}), &[])}),
            ),
            "recursive $ref",
        ),
        (
            "allOf with ref",
            with_defs(
                strict_object(json!({"v": {"allOf": [{"$ref": "#/$defs/base"}]}}), &[]),
                json!({"base": strict_object(json!({}), &[])}),
            ),
            "allOf with $ref",
        ),
    ];
    for (name, schema, want_err) in rows {
        let mut params = make_tools(&[strict_tool("t", schema)]);
        let result = named(&["t"]).apply(&mut params, None);
        if want_err.is_empty() {
            result.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(params[0]["strict"], json!(true), "{name}");
            continue;
        }
        let err = result.expect_err(name);
        assert!(err.contains(r#"strict_tools: tool "t": "#), "{name}: {err}");
        assert!(err.contains(want_err), "{name}: {err}");
        assert!(
            params[0].get("strict").is_none(),
            "{name}: ineligible tool must be left untouched"
        );
    }
}

#[test]
fn test_strict_tools_blanket_skips_ineligible() {
    let mut params = make_tools(&[
        strict_tool(
            "good",
            strict_object(json!({"q": {"type": "string"}}), &["q"]),
        ),
        strict_tool("open", json!({"type": "object", "properties": {}})),
        strict_tool("also_good", strict_object(json!({}), &[])),
    ]);
    all().apply(&mut params, None).unwrap();
    assert_eq!(
        flags(&params),
        want(&[("good", true), ("open", false), ("also_good", true)])
    );
}

#[test]
fn test_strict_tools_explicit_names() {
    let good = strict_object(json!({"q": {"type": "string"}}), &["q"]);
    let open = json!({"type": "object", "properties": {}});

    // only named tools are marked
    let mut params = make_tools(&[
        strict_tool("a", good.clone()),
        strict_tool("b", good.clone()),
    ]);
    named(&["b"]).apply(&mut params, None).unwrap();
    assert_eq!(flags(&params), want(&[("a", false), ("b", true)]));

    // ineligible named tool fails fast
    let mut params = make_tools(&[strict_tool("a", good.clone()), strict_tool("b", open)]);
    let err = named(&["a", "b"]).apply(&mut params, None).unwrap_err();
    assert!(err.contains(r#"strict_tools: tool "b""#), "{err}");
    assert_eq!(params[0]["strict"], json!(true));

    // missing named tool is tolerated
    let mut params = make_tools(&[strict_tool("a", good)]);
    named(&["a", "not_here"]).apply(&mut params, None).unwrap();
    assert_eq!(params[0]["strict"], json!(true));
}

#[test]
fn test_strict_tools_request_limits() {
    // strict tool count
    let tools: Vec<Tool> = (0..=MAX_STRICT_TOOLS)
        .map(|i| strict_tool(&format!("t{i:02}"), strict_object(json!({}), &[])))
        .collect();
    let mut params = make_tools(&tools);
    all().apply(&mut params, None).unwrap();
    let mut got = flags(&params);
    let last = format!("t{MAX_STRICT_TOOLS:02}");
    assert_eq!(got.remove(&last), Some(false));
    assert!(got.values().all(|s| *s), "{got:?}");

    // optional parameters
    let props: Map<String, Value> = (0..MAX_STRICT_OPTIONAL)
        .map(|i| (format!("p{i:02}"), json!({"type": "string"})))
        .collect();
    let mut params = make_tools(&[
        strict_tool("big", strict_object(Value::Object(props), &[])),
        strict_tool(
            "one_more",
            strict_object(json!({"x": {"type": "string"}}), &[]),
        ),
        strict_tool(
            "required_only",
            strict_object(json!({"x": {"type": "string"}}), &["x"]),
        ),
    ]);
    all().apply(&mut params, None).unwrap();
    assert_eq!(
        flags(&params),
        want(&[("big", true), ("one_more", false), ("required_only", true)])
    );
    let err = named(&["big", "one_more"])
        .apply(&mut params, None)
        .unwrap_err();
    assert!(err.contains(r#"tool "one_more""#), "{err}");
    assert!(err.contains("optional parameters"), "{err}");

    // union parameters counted at any depth
    let props: Map<String, Value> = (0..MAX_STRICT_UNIONS)
        .map(|i| (format!("p{i:02}"), json!({"type": ["string", "null"]})))
        .collect();
    let nested = strict_object(
        json!({"inner": strict_object(json!({"v": {"anyOf": [{"type": "string"}]}}), &["v"])}),
        &["inner"],
    );
    let mut params = make_tools(&[
        strict_tool("unions", strict_object(Value::Object(props), &[])),
        strict_tool("nested", nested),
    ]);
    let err = named(&["unions", "nested"])
        .apply(&mut params, None)
        .unwrap_err();
    assert!(err.contains(r#"tool "nested""#), "{err}");
    assert!(err.contains("union-typed parameters"), "{err}");
}

/// Go applies the same selection to the standard and Beta tool unions; the
/// Rust converter emits one JSON shape for both, so both paths share
/// `apply` and must agree.
#[test]
fn test_strict_tools_standard_beta_parity() {
    let tools = [
        strict_tool(
            "good",
            strict_object(json!({"q": {"type": "string"}}), &["q"]),
        ),
        strict_tool("open", json!({"type": "object", "properties": {}})),
        strict_tool(
            "bad_kw",
            strict_object(json!({"n": {"type": "integer", "maximum": 10}}), &[]),
        ),
    ];
    let mut std = make_tools(&tools);
    let mut beta = make_tools(&tools);
    all().apply(&mut std, None).unwrap();
    all().apply(&mut beta, None).unwrap();
    assert_eq!(flags(&std), flags(&beta));
    assert_eq!(
        flags(&beta),
        want(&[("good", true), ("open", false), ("bad_kw", false)])
    );
    let std_err = named(&["bad_kw"]).apply(&mut std, None).unwrap_err();
    let beta_err = named(&["bad_kw"]).apply(&mut beta, None).unwrap_err();
    assert_eq!(std_err, beta_err);
}

#[test]
fn test_strict_tools_ignores_non_custom_tools() {
    let mut params = vec![json!({"type": "web_search_20250305", "name": "web_search"})];
    all().apply(&mut params, None).unwrap();
    named(&["web_search"]).apply(&mut params, None).unwrap();
    assert!(params[0].get("strict").is_none());
}
