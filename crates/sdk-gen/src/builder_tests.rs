//! The builder halves checked against the published SDK schema: rebuilding
//! each piece from its inputs reproduces the published defs.

use std::collections::BTreeMap;

use pretty_assertions::assert_eq;
use serde_json::{json, Map, Value};

use super::*;
use crate::schema::canonical;

fn published() -> BTreeMap<String, Value> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/published/schemas/docker-agent.schema.json");
    let doc: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
    doc["$defs"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn without_comment(v: &Value) -> Value {
    let mut v = v.clone();
    if let Value::Object(m) = &mut v {
        m.remove("$comment");
    }
    canonical(&v)
}

// Go TestSchemasMatchEncodedValues (override half).
#[test]
fn overrides_match_published_defs() {
    let defs = published();
    for (name, schema) in overrides() {
        assert_eq!(canonical(&schema), without_comment(&defs[name]), "{name}");
    }
}

#[test]
fn apply_overrides_keeps_comment() {
    let mut defs = vec![Def {
        name: "Duration".into(),
        module: "config".into(),
        schema: json!({"type": "integer", "$comment": "c"}),
    }];
    apply_overrides(&mut defs);
    assert_eq!(defs[0].schema["type"], "string");
    assert_eq!(defs[0].schema["$comment"], "c");
}

#[test]
fn enum_schema_dedupes_and_appends_extras() {
    assert_eq!(
        enum_schema(&["a", "b", "a"], &["", "b"]).unwrap(),
        json!({"type": "string", "enum": ["a", "b", ""]})
    );
    assert!(enum_schema(&[], &[""])
        .unwrap_err()
        .message
        .contains("no string constants"));
}

// Go TestBuildFailsLoudly: name collision and shadowed global.
#[test]
fn def_names_reject_globals_and_collisions() {
    let d = |n: &str| Def {
        name: n.into(),
        module: "m".into(),
        schema: json!({}),
    };
    assert!(check_def_names(&[d("Error")])
        .unwrap_err()
        .message
        .contains("shadows a TypeScript global"));
    assert!(check_def_names(&[d("A"), d("A")])
        .unwrap_err()
        .message
        .contains("already the name"));
    check_def_names(&[d("A"), d("B")]).unwrap();
}

// Go TestEveryEventIsInTheUnion + eventUnion: un-narrow the published
// events, rebuild the union, get the published defs back.
#[test]
fn event_union_rebuilds_published_union() {
    let defs = published();
    let union = &defs[crate::UNION_NAME];
    let mut events = BTreeMap::new();
    let mut event_defs = Vec::new();
    for r in union["oneOf"].as_array().unwrap() {
        let name = r["$ref"]
            .as_str()
            .unwrap()
            .trim_start_matches("#/$defs/")
            .to_string();
        let mut schema = defs[&name].clone();
        let key = schema["properties"]["type"]["const"]
            .as_str()
            .unwrap()
            .to_string();
        let mut plain = Map::new();
        plain.insert("type".into(), "string".into());
        if let Some(d) = schema["properties"]["type"].get("description") {
            plain.insert("description".into(), d.clone());
        }
        schema["properties"]["type"] = Value::Object(plain);
        events.insert(key, name.clone());
        event_defs.push(Def {
            name,
            module: "runtime".into(),
            schema,
        });
    }
    let got = event_union(&mut event_defs, &events).unwrap();
    assert_eq!(canonical(&got.schema), canonical(union));
    assert_eq!(got.module, "runtime");
    for d in &event_defs {
        assert_eq!(
            canonical(&d.schema),
            canonical(&defs[&d.name]),
            "{}",
            d.name
        );
    }
    let mut taken = vec![Def {
        name: crate::UNION_NAME.into(),
        module: "m".into(),
        schema: json!({}),
    }];
    assert!(event_union(&mut taken, &BTreeMap::new()).is_err());
}

// Go TestToolsetRestrictionsMatchValidate / TestValidateCasesAreToolsetTypes,
// read from the Rust validation source.
#[test]
fn restrictions_follow_rust_validate() {
    let r = toolset_restrictions(VALIDATE_RS, METHODS_RS, TYPES_RS).unwrap();
    assert_eq!(r["path"], ["memory", "tasks"]);
    assert_eq!(r["shell"], ["script"]);
    // Through `self.allow_private_ips_enabled()` and a local const message.
    assert_eq!(
        r["allow_private_ips"],
        ["fetch", "mcp", "api", "openapi", "a2a"]
    );
    assert_eq!(r["api_config"], ["api"]);
    assert!(!r.contains_key("type"));
}

fn published_variants(defs: &BTreeMap<String, Value>) -> Vec<(String, String, Value)> {
    defs["Toolset"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let name = r["$ref"]
                .as_str()
                .unwrap()
                .trim_start_matches("#/$defs/")
                .to_string();
            let v = defs[&name].clone();
            let typ = v["properties"]["type"]["const"]
                .as_str()
                .unwrap()
                .to_string();
            (typ, name, v)
        })
        .collect()
}

// Go TestToolsetUnionHasAVariantPerType: rebuilding the union with the
// Rust validate restrictions reproduces every published variant.
#[test]
fn toolset_union_reproduces_published_variants() {
    let defs = published();
    let variants = published_variants(&defs);
    let types: Vec<String> = variants.iter().map(|(t, _, _)| t.clone()).collect();
    let restricted = toolset_restrictions(VALIDATE_RS, METHODS_RS, TYPES_RS).unwrap();
    let comment = defs["Toolset"]["$comment"].as_str().unwrap();
    let (union, built) = toolset_union(
        &flat_toolset(
            &variants
                .iter()
                .map(|(_, _, v)| v.clone())
                .collect::<Vec<_>>(),
        ),
        &restricted,
        &types,
        comment,
        "config",
    )
    .unwrap();
    assert_eq!(without_comment(&union), without_comment(&defs["Toolset"]));
    for d in &built {
        assert_eq!(
            canonical(&d.schema),
            canonical(&defs[&d.name]),
            "{}",
            d.name
        );
    }
}

#[test]
fn toolset_union_rejects_unknown_restricted_field() {
    let flat = json!({"type": "object", "properties": {"type": {"type": "string"}}});
    let r = BTreeMap::from([("nope".to_string(), vec!["x".to_string()])]);
    assert!(toolset_union(&flat, &r, &["x".into()], "", "config")
        .unwrap_err()
        .message
        .contains("not encoded"));
}

#[test]
fn rebuild_with_rust_rules_is_a_no_op_on_the_published_defs() {
    let doc: Value = serde_json::from_slice(
        &std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("testdata/published/schemas/docker-agent.schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let before = crate::defs_from_document(&doc).unwrap();
    let mut after = before.clone();
    rebuild_with_rust_rules(&mut after).unwrap();
    let bad: Vec<String> = after
        .iter()
        .filter(|d| {
            !before.iter().any(|b| {
                b.name == d.name
                    && b.module == d.module
                    && canonical(&b.schema) == canonical(&d.schema)
            })
        })
        .map(|d| format!("{}: {}", d.name, d.schema))
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert_eq!(
        crate::emit_json_schema(&after),
        crate::emit_json_schema(&before)
    );
}
