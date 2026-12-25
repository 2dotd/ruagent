//! Port of `provider/openai/schema_test.go` and `schema_anyof_test.go`.
//! `schema_order_test.go` is not ported (needs the filesystem tool types).

use super::*;

fn m(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(o) => o,
        other => panic!("expected object, got {other}"),
    }
}

fn has(arr: &Value, s: &str) -> bool {
    arr.as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(s)))
}

fn len(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn convert(v: Value) -> (Value, bool) {
    let (out, strict) = convert_parameters_to_schema(&v).expect("convert");
    (Value::Object(out), strict)
}

/// Minimal JSON Schema validator covering the keywords the converter emits
/// (stand-in for google/jsonschema-go in the Go tests).
fn validate(root: &Map<String, Value>, schema: &Value, inst: &Value) -> bool {
    let Value::Object(s) = schema else {
        return schema != &Value::Bool(false);
    };
    if let Some(Value::String(r)) = s.get("$ref") {
        let Some(target) = resolve_json_pointer(root, r) else {
            return false;
        };
        if !validate(root, &Value::Object(target.clone()), inst) {
            return false;
        }
    }
    if let Some(t) = s.get("type") {
        let ok = match t {
            Value::String(t) => type_matches(t, inst),
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .any(|t| type_matches(t, inst)),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    if let Some(Value::Array(e)) = s.get("enum") {
        if !e.iter().any(|v| v == inst) {
            return false;
        }
    }
    if let Some(c) = s.get("const") {
        if c != inst {
            return false;
        }
    }
    if let Some(Value::Array(variants)) = s.get("anyOf") {
        if !variants.iter().any(|v| validate(root, v, inst)) {
            return false;
        }
    }
    if let Value::Object(o) = inst {
        let props = s.get("properties").and_then(Value::as_object);
        if let Some(Value::Array(req)) = s.get("required") {
            if req
                .iter()
                .filter_map(Value::as_str)
                .any(|r| !o.contains_key(r))
            {
                return false;
            }
        }
        for (k, v) in o {
            match props.and_then(|p| p.get(k)) {
                Some(ps) => {
                    if !validate(root, ps, v) {
                        return false;
                    }
                }
                None => {
                    if let Some(ap) = s.get("additionalProperties") {
                        if !validate(root, ap, v) {
                            return false;
                        }
                    }
                }
            }
        }
    }
    if let (Value::Array(a), Some(items)) = (inst, s.get("items")) {
        if !a.iter().all(|v| validate(root, items, v)) {
            return false;
        }
    }
    true
}

fn type_matches(t: &str, inst: &Value) -> bool {
    match (t, inst) {
        ("null", Value::Null)
        | ("boolean", Value::Bool(_))
        | ("string", Value::String(_))
        | ("number", Value::Number(_))
        | ("array", Value::Array(_))
        | ("object", Value::Object(_)) => true,
        ("integer", Value::Number(n)) => {
            n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
        }
        _ => false,
    }
}

#[test]
fn make_all_required() {
    // Adapted: Go derives this from a DirectoryTreeArgs struct via MustSchemaFor.
    let schema = json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "The directory path to traverse"},
            "max_depth": {"type": "integer", "description": "Maximum depth to traverse (optional)"}
        },
        "required": ["path"],
        "additionalProperties": false
    });
    let schema_map = schema_to_map(&schema).unwrap();
    let required = &schema_map["required"];
    assert_eq!(len(required), 1);
    assert!(has(required, "path"));

    let updated = Value::Object(super::make_all_required(Some(schema_map)));
    let required = &updated["required"];
    assert_eq!(len(required), 2);
    assert!(has(required, "max_depth"));
    assert!(has(required, "path"));
}

#[test]
fn make_all_required_no_parameter() {
    // Adapted: Go derives this from an empty struct via MustSchemaFor.
    let schema = json!({"type": "object", "properties": {}, "additionalProperties": false});
    let schema_map = schema_to_map(&schema).unwrap();
    assert_eq!(
        Value::Object(schema_map.clone()),
        json!({"additionalProperties": false, "properties": {}, "type": "object"})
    );

    let updated = super::make_all_required(Some(schema_map));
    assert_eq!(
        Value::Object(updated),
        json!({"additionalProperties": false, "properties": {}, "type": "object", "required": []})
    );
}

#[test]
fn make_all_required_nil_schema() {
    let updated = super::make_all_required(None);
    assert_eq!(
        Value::Object(updated),
        json!({"additionalProperties": false, "properties": {}, "type": "object", "required": []})
    );
}

#[test]
fn make_all_required_any_of() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "viewport": {
                "anyOf": [
                    {
                        "type": "object",
                        "properties": {
                            "width": {"type": "number"},
                            "height": {"type": "number"},
                            "deviceScaleFactor": {"type": "number"}
                        },
                        "required": ["width", "height"]
                    },
                    {"type": "null"}
                ]
            }
        },
        "required": ["viewport"]
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    assert!(has(&updated["required"], "viewport"));

    let variant = &updated["properties"]["viewport"]["anyOf"][0];
    let variant_required = &variant["required"];
    assert_eq!(len(variant_required), 3);
    assert!(has(variant_required, "width"));
    assert!(has(variant_required, "height"));
    assert!(has(variant_required, "deviceScaleFactor"));

    assert_eq!(
        variant["properties"]["deviceScaleFactor"]["type"],
        json!(["number", "null"])
    );
    assert_eq!(variant["properties"]["width"]["type"], json!("number"));
}

#[test]
fn make_all_required_nested_properties() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "config": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "value": {"type": "string"}
                },
                "required": ["name"]
            }
        },
        "required": ["config"]
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    let config = &updated["properties"]["config"];
    let config_required = &config["required"];
    assert_eq!(len(config_required), 2);
    assert!(has(config_required, "name"));
    assert!(has(config_required, "value"));

    assert_eq!(
        config["properties"]["value"]["type"],
        json!(["string", "null"])
    );
}

#[test]
fn make_all_required_array_items() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "name": {"type": "string"}
                    },
                    "required": ["id"]
                }
            }
        },
        "required": ["items"]
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    let item_required = &updated["properties"]["items"]["items"]["required"];
    assert_eq!(len(item_required), 2);
    assert!(has(item_required, "id"));
    assert!(has(item_required, "name"));
}

#[test]
fn make_all_required_additional_properties() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "children": {
                "type": "object",
                "additionalProperties": {
                    "type": "object",
                    "properties": {
                        "bulleted_list_item": {"type": "string"},
                        "numbered_list_item": {"type": "string"}
                    },
                    "required": ["bulleted_list_item"]
                }
            }
        },
        "required": ["children"]
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    assert_eq!(updated["additionalProperties"], json!(false));

    let additional_props = &updated["properties"]["children"]["additionalProperties"];
    assert!(
        additional_props.is_object(),
        "schema-form additionalProperties must be preserved"
    );

    let additional_required = &additional_props["required"];
    assert_eq!(len(additional_required), 2);
    assert!(has(additional_required, "bulleted_list_item"));
    assert!(has(additional_required, "numbered_list_item"));

    assert_eq!(
        additional_props["properties"]["numbered_list_item"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        additional_props["properties"]["bulleted_list_item"]["type"],
        json!("string")
    );
}

#[test]
fn convert_parameters_to_schema_jira_edit_issue_fields() {
    let (result, strict) = convert(json!({
        "type": "object",
        "properties": {
            "issueIdOrKey": {"type": "string"},
            "fields": {
                "type": "object",
                "description": "Jira issue fields to update",
                "additionalProperties": {}
            }
        },
        "required": ["issueIdOrKey", "fields"]
    }));

    assert!(!strict);
    assert_eq!(
        result["properties"]["fields"]["additionalProperties"],
        json!({})
    );
}

#[test]
fn remove_format_fields() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {
            "url": {"type": "string", "format": "uri", "description": "The URL"},
            "email": {"type": "string", "format": "email"},
            "name": {"type": "string", "description": "The name"}
        }
    }));

    super::remove_format_fields(&mut schema);
    let updated = Value::Object(schema);

    let url = &updated["properties"]["url"];
    assert_eq!(url["type"], json!("string"));
    assert_eq!(url["description"], json!("The URL"));
    assert!(url.get("format").is_none());

    let email = &updated["properties"]["email"];
    assert_eq!(email["type"], json!("string"));
    assert!(email.get("format").is_none());

    let name = &updated["properties"]["name"];
    assert_eq!(name["type"], json!("string"));
    assert_eq!(name["description"], json!("The name"));
}

#[test]
fn remove_format_fields_nested_objects() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {
            "user": {
                "type": "object",
                "properties": {
                    "email": {"type": "string", "format": "email"},
                    "website": {"type": "string", "format": "uri"}
                }
            },
            "name": {"type": "string", "format": "hostname"}
        }
    }));

    super::remove_format_fields(&mut schema);
    let updated = Value::Object(schema);

    let user = &updated["properties"]["user"];
    let email = &user["properties"]["email"];
    assert!(email.get("format").is_none());
    assert_eq!(email["type"], json!("string"));
    assert!(user["properties"]["website"].get("format").is_none());
    assert!(updated["properties"]["name"].get("format").is_none());
}

#[test]
fn remove_format_fields_array_items() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {
            "urls": {
                "type": "array",
                "items": {"type": "string", "format": "uri"}
            },
            "contacts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "email": {"type": "string", "format": "email"}
                    }
                }
            }
        }
    }));

    super::remove_format_fields(&mut schema);
    let updated = Value::Object(schema);

    let url_items = &updated["properties"]["urls"]["items"];
    assert!(url_items.get("format").is_none());
    assert_eq!(url_items["type"], json!("string"));

    let email = &updated["properties"]["contacts"]["items"]["properties"]["email"];
    assert!(email.get("format").is_none());
    assert_eq!(email["type"], json!("string"));
}

#[test]
fn remove_format_fields_nil_schema() {
    // Adapted: the Rust API takes `&mut Map`, so there is no nil schema; an
    // empty map must stay empty.
    let mut schema = Map::new();
    super::remove_format_fields(&mut schema);
    assert!(schema.is_empty());
}

#[test]
fn remove_format_fields_no_properties() {
    let original = m(json!({"type": "object"}));
    let mut schema = original.clone();
    super::remove_format_fields(&mut schema);
    assert_eq!(schema, original);
}

#[test]
fn make_all_required_type_array_with_object() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "schema": {
                "type": ["object", "null"],
                "properties": {
                    "name": {"type": "string"},
                    "age": {"type": "number"}
                },
                "required": ["name"]
            }
        },
        "required": ["schema"]
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    assert_eq!(updated["additionalProperties"], json!(false));

    let variants = &updated["properties"]["schema"]["anyOf"];
    assert_eq!(len(variants), 2);
    assert_eq!(variants[1], json!({"type": "null"}));

    let schema_props = &variants[0];
    assert_eq!(schema_props["type"], json!("object"));
    assert_eq!(schema_props["additionalProperties"], json!(false));

    let schema_required = &schema_props["required"];
    assert_eq!(len(schema_required), 2);
    assert!(has(schema_required, "name"));
    assert!(has(schema_required, "age"));

    assert_eq!(
        schema_props["properties"]["age"]["type"],
        json!(["number", "null"])
    );
}

#[test]
fn ensure_type_fields_additional_properties_missing_type() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {
            "filters": {
                "type": "object",
                "additionalProperties": {
                    "properties": {
                        "property": {"type": "string"}
                    }
                }
            }
        },
        "required": ["filters"]
    }));

    ensure_type_fields(&mut schema);
    let updated = Value::Object(schema);

    assert_eq!(
        updated["properties"]["filters"]["additionalProperties"]["type"],
        json!("object"),
        "additionalProperties should have type added"
    );
}

#[test]
fn is_strict_compatible_cases() {
    let cases: Vec<(&str, Value, bool)> = vec![
        ("empty schema", json!({"type": "object"}), true),
        (
            "explicit additionalProperties: false",
            json!({"type": "object", "additionalProperties": false}),
            true,
        ),
        (
            "additionalProperties: true is incompatible",
            json!({"type": "object", "additionalProperties": true}),
            false,
        ),
        (
            "schema-form additionalProperties is incompatible",
            json!({
                "type": "object",
                "properties": {
                    "children": {"type": "object", "additionalProperties": {"type": "string"}}
                }
            }),
            false,
        ),
        (
            "schema-form additionalProperties nested in prefixItems is incompatible",
            json!({
                "type": "object",
                "properties": {
                    "tuple": {
                        "type": "array",
                        "prefixItems": [
                            {"type": "object", "additionalProperties": {"type": "string"}}
                        ]
                    }
                }
            }),
            false,
        ),
        (
            "issue 4106 - oneOf property",
            json!({
                "type": "object",
                "properties": {
                    "value": {"oneOf": [{"type": "integer"}, {"type": "string"}]}
                }
            }),
            false,
        ),
        (
            "allOf at property level",
            json!({
                "type": "object",
                "properties": {"value": {"allOf": [{"type": "string"}]}}
            }),
            false,
        ),
        (
            "root not",
            json!({"type": "object", "not": {"type": "string"}}),
            false,
        ),
        (
            "nested if/then/else",
            json!({
                "type": "object",
                "properties": {
                    "value": {
                        "if": {"type": "string"},
                        "then": {"type": "string"},
                        "else": {"type": "number"}
                    }
                }
            }),
            false,
        ),
        (
            "root dependentRequired",
            json!({"type": "object", "dependentRequired": {"a": ["b"]}}),
            false,
        ),
        (
            "root dependentSchemas",
            json!({"type": "object", "dependentSchemas": {"a": {"type": "object"}}}),
            false,
        ),
        (
            "oneOf nested inside anyOf variant",
            json!({
                "type": "object",
                "properties": {
                    "value": {
                        "anyOf": [
                            {"type": "string"},
                            {"oneOf": [{"type": "integer"}]}
                        ]
                    }
                }
            }),
            false,
        ),
        (
            "oneOf nested inside items",
            json!({
                "type": "object",
                "properties": {
                    "list": {"type": "array", "items": {"oneOf": [{"type": "integer"}]}}
                }
            }),
            false,
        ),
        (
            "oneOf nested inside $defs",
            json!({
                "type": "object",
                "$defs": {"thing": {"oneOf": [{"type": "integer"}]}}
            }),
            false,
        ),
        (
            "anyOf with clean variants stays compatible",
            json!({
                "type": "object",
                "properties": {
                    "viewport": {
                        "anyOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "width": {"type": "number"},
                                    "height": {"type": "number"}
                                },
                                "required": ["width", "height"],
                                "additionalProperties": false
                            },
                            {"type": "null"}
                        ]
                    }
                },
                "required": ["viewport"],
                "additionalProperties": false
            }),
            true,
        ),
        (
            "$defs additionalProperties true is incompatible",
            json!({
                "type": "object",
                "$defs": {"thing": {"type": "object", "additionalProperties": true}}
            }),
            false,
        ),
        (
            "definitions additionalProperties schema-form is incompatible",
            json!({
                "type": "object",
                "definitions": {
                    "thing": {"type": "object", "additionalProperties": {"type": "string"}}
                }
            }),
            false,
        ),
        (
            "$ref to missing $defs entry is incompatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "#/$defs/missing"}},
                "$defs": {"thing": {"type": "string"}}
            }),
            false,
        ),
        (
            "$ref to external file is incompatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "other.json#/x"}}
            }),
            false,
        ),
        (
            "$ref to absolute URL is incompatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "https://example.com/schema.json"}}
            }),
            false,
        ),
        (
            "non-string $ref is incompatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": 42}}
            }),
            false,
        ),
        (
            "escaped pointer that resolves is compatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "#/$defs/a~1b~0c"}},
                "$defs": {"a/b~c": {"type": "string"}},
                "required": ["p"]
            }),
            true,
        ),
        (
            "$ref with sibling description is incompatible",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "#/$defs/thing", "description": "a thing"}},
                "$defs": {"thing": {"type": "string"}},
                "required": ["p"]
            }),
            false,
        ),
        (
            "root self-reference via items",
            json!({
                "type": "object",
                "properties": {
                    "children": {"type": "array", "items": {"$ref": "#"}}
                },
                "required": ["children"]
            }),
            true,
        ),
        (
            "linked-list self-reference via $defs",
            json!({
                "type": "object",
                "properties": {"head": {"$ref": "#/$defs/node"}},
                "required": ["head"],
                "$defs": {
                    "node": {
                        "type": "object",
                        "properties": {
                            "value": {"type": "number"},
                            "next": {
                                "anyOf": [
                                    {"$ref": "#/$defs/node"},
                                    {"type": "null"}
                                ]
                            }
                        },
                        "required": ["value", "next"]
                    }
                }
            }),
            true,
        ),
        (
            "patternProperties is not gated",
            json!({
                "type": "object",
                "patternProperties": {"^S_": {"type": "string"}}
            }),
            true,
        ),
        (
            "oneOf nested inside patternProperties is still gated",
            json!({
                "type": "object",
                "patternProperties": {"^S_": {"oneOf": [{"type": "string"}]}}
            }),
            false,
        ),
    ];

    for (name, schema, want) in cases {
        assert_eq!(is_strict_compatible(&m(schema)), want, "case: {name}");
    }
}

#[test]
fn is_strict_compatible_invariant() {
    let fixtures: Vec<(&str, Value)> = vec![
        ("empty schema", json!({"type": "object", "properties": {}})),
        (
            "anyOf with clean variants (chrome-devtools)",
            json!({
                "type": "object",
                "properties": {
                    "viewport": {
                        "anyOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "width": {"type": "number"},
                                    "height": {"type": "number"}
                                },
                                "required": ["width", "height"]
                            },
                            {"type": "null"}
                        ]
                    }
                }
            }),
        ),
        (
            "required $ref property",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "#/$defs/thing"}},
                "required": ["p"],
                "$defs": {"thing": {"type": "string"}}
            }),
        ),
        (
            "optional $ref property",
            json!({
                "type": "object",
                "properties": {"p": {"$ref": "#/$defs/thing"}},
                "$defs": {"thing": {"type": "string"}}
            }),
        ),
        (
            "clean $defs referenced by required property",
            json!({
                "type": "object",
                "properties": {"thing": {"$ref": "#/$defs/thing"}},
                "required": ["thing"],
                "$defs": {
                    "thing": {
                        "type": "object",
                        "properties": {"name": {"type": "string"}},
                        "required": ["name"]
                    }
                }
            }),
        ),
    ];

    for (name, schema) in fixtures {
        assert!(
            is_strict_compatible(&m(schema.clone())),
            "{name}: fixture must be strict-compatible before normalization"
        );
        let (output, strict) = convert_parameters_to_schema(&schema).expect(name);
        assert!(strict, "{name}: strict");
        assert!(
            is_strict_compatible(&output),
            "{name}: normalization must not introduce a strict incompatibility"
        );
    }
}

#[test]
fn convert_parameters_to_schema_issue4106() {
    let (_, strict) = convert(json!({
        "type": "object",
        "properties": {
            "value": {"oneOf": [{"type": "integer"}, {"type": "string"}]}
        }
    }));
    assert!(!strict);
}

#[test]
fn make_all_required_defs_normalization() {
    let schema = m(json!({
        "type": "object",
        "properties": {"thing": {"$ref": "#/$defs/thing"}},
        "required": ["thing"],
        "$defs": {
            "thing": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "url": {"type": "string", "format": "uri"}
                },
                "required": ["name"]
            }
        }
    }));

    let mut updated = super::make_all_required(Some(schema));
    super::remove_format_fields(&mut updated);
    let updated = Value::Object(updated);

    let thing = &updated["$defs"]["thing"];
    assert_eq!(thing["additionalProperties"], json!(false));

    let required = &thing["required"];
    assert_eq!(len(required), 2);
    assert!(has(required, "name"));
    assert!(has(required, "url"));

    let url = &thing["properties"]["url"];
    assert_eq!(url["type"], json!(["string", "null"]));
    assert!(url.get("format").is_none());

    assert_eq!(thing["properties"]["name"]["type"], json!("string"));
}

#[test]
fn make_all_required_ref_leaf() {
    let schema = m(json!({
        "type": "object",
        "properties": {
            "required_ref": {"$ref": "#/$defs/thing"},
            "optional_ref": {"$ref": "#/$defs/thing"}
        },
        "required": ["required_ref"],
        "$defs": {"thing": {"type": "string"}}
    }));

    let updated = Value::Object(super::make_all_required(Some(schema)));

    let required = &updated["required"];
    assert_eq!(len(required), 2);
    assert!(has(required, "required_ref"));
    assert!(has(required, "optional_ref"));

    let properties = &updated["properties"];
    assert_eq!(properties["required_ref"], json!({"$ref": "#/$defs/thing"}));

    let any_of = &properties["optional_ref"]["anyOf"];
    assert!(
        any_of.is_array(),
        "optional $ref property must be wrapped in anyOf"
    );
    assert_eq!(len(any_of), 2);
    assert_eq!(any_of[0], json!({"$ref": "#/$defs/thing"}));
    assert_eq!(any_of[1], json!({"type": "null"}));
}

#[test]
fn ensure_type_fields_ref_leaf() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {"p": {"$ref": "#/$defs/thing"}},
        "$defs": {"thing": {"type": "string"}}
    }));

    ensure_type_fields(&mut schema);
    let updated = Value::Object(schema);

    let p = &updated["properties"]["p"];
    assert!(p.get("type").is_none());
    assert_eq!(p["$ref"], json!("#/$defs/thing"));
}

#[test]
fn ensure_type_fields_enum_const_take_value_type() {
    // Go builds these from float64 values (JSON-decoded numbers).
    let tests: Vec<(&str, Value, Value)> = vec![
        ("string enum", json!({"enum": ["a", "b"]}), json!("string")),
        (
            "integer enum",
            json!({"enum": [1.0, 2.0]}),
            json!("integer"),
        ),
        ("number enum", json!({"enum": [1.0, 1.5]}), json!("number")),
        ("boolean enum", json!({"enum": [true]}), json!("boolean")),
        (
            "mixed enum",
            json!({"enum": ["auto", 0.0, null]}),
            json!(["string", "integer", "null"]),
        ),
        ("string const", json!({"const": "x"}), json!("string")),
        ("no values", json!({"description": "d"}), Value::Null),
    ];

    for (name, node, want) in tests {
        let mut schema = m(json!({"type": "object", "properties": {"p": node}}));
        ensure_type_fields(&mut schema);
        let updated = Value::Object(schema);
        assert_eq!(updated["properties"]["p"]["type"], want, "case: {name}");
    }
}

#[test]
fn ensure_type_fields_composition_nodes_left_as_leaves() {
    let mut schema = m(json!({
        "type": "object",
        "properties": {
            "withAnyOf": {
                "anyOf": [
                    {"$ref": "#/$defs/thing"},
                    {"type": "null"}
                ]
            }
        },
        "$defs": {"thing": {"type": "string"}}
    }));

    ensure_type_fields(&mut schema);
    let updated = Value::Object(schema);

    assert!(updated["properties"]["withAnyOf"].get("type").is_none());
}

#[test]
fn convert_parameters_to_schema_optional_ref_is_actually_nullable() {
    let (result, strict) = convert(json!({
        "type": "object",
        "properties": {"p": {"$ref": "#/$defs/thing"}},
        "$defs": {"thing": {"type": "string"}}
    }));
    assert!(strict);

    let p = &result["properties"]["p"];
    assert!(
        p.get("type").is_none(),
        "the anyOf wrapper must not gain a conflicting type sibling"
    );

    let any_of = &p["anyOf"];
    assert_eq!(len(any_of), 2);
    assert_eq!(any_of[0], json!({"$ref": "#/$defs/thing"}));
    assert_eq!(any_of[1], json!({"type": "null"}));
}

#[test]
fn convert_parameters_to_schema_notion_style_preserves_shape() {
    let (result, strict) = convert(json!({
        "type": "object",
        "properties": {
            "children": {
                "type": "object",
                "additionalProperties": {
                    "type": "object",
                    "properties": {
                        "bulleted_list_item": {"type": "string"},
                        "numbered_list_item": {"type": "string"}
                    },
                    "required": ["bulleted_list_item"]
                }
            }
        },
        "required": ["children"]
    }));
    assert!(!strict);

    let inner = &result["properties"]["children"]["additionalProperties"];
    assert!(
        inner.is_object(),
        "non-strict path must preserve schema-form additionalProperties"
    );
    let props = &inner["properties"];
    assert!(props.get("bulleted_list_item").is_some());
    assert!(props.get("numbered_list_item").is_some());

    let inner_required = &inner["required"];
    assert_eq!(len(inner_required), 2);
    assert!(has(inner_required, "bulleted_list_item"));
    assert!(has(inner_required, "numbered_list_item"));
}

#[test]
fn convert_parameters_to_schema_additional_properties_missing_type() {
    let (result, strict) = convert(json!({
        "type": "object",
        "properties": {
            "filters": {
                "type": "object",
                "additionalProperties": {
                    "properties": {
                        "property": {"type": "string"}
                    }
                }
            }
        },
        "required": ["filters"]
    }));

    assert!(!strict);
    let additional_props = &result["properties"]["filters"]["additionalProperties"];
    assert!(additional_props.is_object());
    assert_eq!(additional_props["type"], json!("object"));
}

#[test]
fn fix_schema_array_items() {
    let schema = json!({
        "properties": {
            "arguments": {
                "description": "Arguments to pass to the tool (can be any valid JSON value)",
                "type": ["string", "number", "boolean", "object", "array", "null"]
            },
            "name": {
                "description": "Name of the tool to execute",
                "type": "string"
            }
        },
        "required": ["name"],
        "type": "object"
    });

    let mut schema_map = m(schema.clone());
    super::fix_schema_array_items(&mut schema_map);

    // Go only recognises `type` as a string or []string; a JSON-decoded
    // multi-type array ([]any) is left untouched.
    assert_eq!(Value::Object(schema_map), schema);
}

fn assert_no_nullable_container_type_pairs(schema: &Map<String, Value>) {
    let mut copy = schema.clone();
    walk_mut(&mut copy, &mut |node| {
        let pair = nullable_container_type(node);
        assert!(
            pair.is_none(),
            "found nullable {pair:?} type pair: {}",
            Value::Object(node.clone())
        );
    });
}

#[test]
fn convert_parameters_to_schema_nullable_containers() {
    let string_array = || json!({"type": "array", "items": {"type": "string"}});
    let null_variant = json!({"type": "null"});
    let root_with = |prop: Value, required: Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": required,
            "properties": {"p": prop}
        })
    };
    let nested_behind_defs = |prop: Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["f"],
            "properties": {"f": {"$ref": "#/$defs/N"}},
            "$defs": {
                "N": {"$ref": "#/$defs/S"},
                "S": root_with(prop, json!(["p"]))
            }
        })
    };
    let top = |out: &Value| out["properties"]["p"].clone();
    let behind_defs = |out: &Value| out["$defs"]["S"]["properties"]["p"].clone();

    type Pick = dyn Fn(&Value) -> Value;
    let tests: Vec<(&str, Value, &Pick, Value, bool)> = vec![
        (
            "required nullable array behind $defs and $ref",
            nested_behind_defs(json!({"type": ["array", "null"], "items": {"type": "string"}})),
            &behind_defs,
            json!({"anyOf": [string_array(), null_variant]}),
            true,
        ),
        (
            "required nullable array with null first, as emitted by schema generators",
            nested_behind_defs(json!({"type": ["null", "array"], "items": {"type": "string"}})),
            &behind_defs,
            json!({"anyOf": [string_array(), null_variant]}),
            true,
        ),
        (
            "optional top-level array",
            root_with(string_array(), json!([])),
            &top,
            json!({"anyOf": [string_array(), null_variant]}),
            true,
        ),
        (
            "optional Jira fields preserve unconstrained items",
            root_with(json!({"type": "array", "items": {}}), json!([])),
            &top,
            json!({"anyOf": [{"type": "array", "items": {}}, null_variant]}),
            false,
        ),
        (
            "optional top-level array without items gets default items",
            root_with(json!({"type": "array"}), json!([])),
            &top,
            json!({"anyOf": [{"type": "array", "items": {"type": "object"}}, null_variant]}),
            true,
        ),
        (
            "optional top-level object",
            root_with(
                json!({"type": "object", "properties": {"a": {"type": "string"}}}),
                json!([]),
            ),
            &top,
            json!({"anyOf": [
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["a"],
                    "properties": {"a": {"type": ["string", "null"]}}
                },
                null_variant
            ]}),
            true,
        ),
        (
            "optional scalar keeps the type pair",
            root_with(json!({"type": "string"}), json!([])),
            &top,
            json!({"type": ["string", "null"]}),
            true,
        ),
        (
            "optional $ref keeps the anyOf wrapper",
            root_with(json!({"$ref": "#/$defs/thing"}), json!([])),
            &top,
            json!({"anyOf": [{"$ref": "#/$defs/thing"}, null_variant]}),
            false,
        ),
    ];

    for (name, schema, property, want, want_strict) in tests {
        let (out, strict) = convert_parameters_to_schema(&schema).expect(name);
        let out_value = Value::Object(out.clone());
        assert_eq!(property(&out_value), want, "case: {name}");
        assert_eq!(strict, want_strict, "case: {name}: strict");
        if want_strict {
            assert!(
                is_strict_compatible(&out),
                "case: {name}: output strict-compatible"
            );
        }
        assert_no_nullable_container_type_pairs(&out);
    }
}

#[test]
fn convert_parameters_to_schema_mcp_events_subscribe_arguments() {
    let (out, strict) = convert_parameters_to_schema(&json!({
        "type": "object",
        "$defs": {
            "json_value": {
                "anyOf": [
                    {"type": "string"},
                    {"type": "number"},
                    {"type": "integer"},
                    {"type": "boolean"},
                    {"type": "null"},
                    {"type": "object", "additionalProperties": {"$ref": "#/$defs/json_value"}},
                    {"type": "array", "items": {"$ref": "#/$defs/json_value"}}
                ]
            }
        },
        "properties": {
            "name": {"type": "string"},
            "arguments": {
                "type": "object",
                "additionalProperties": {"$ref": "#/$defs/json_value"}
            }
        },
        "required": ["name"]
    }))
    .unwrap();
    assert!(
        !strict,
        "schema-form additionalProperties must disable strict mode"
    );

    let out_value = Value::Object(out.clone());
    let obj_variant = &out_value["properties"]["arguments"]["anyOf"][0];
    assert_eq!(
        obj_variant["additionalProperties"],
        json!({"$ref": "#/$defs/json_value"})
    );

    assert!(
        out_value["$defs"]["json_value"].get("type").is_none(),
        "anyOf json_value must not gain a conflicting type"
    );

    let valid_payloads = [
        json!({
            "name": "github.pr.state",
            "arguments": {
                "owner": "docker",
                "repo": "sandboxes",
                "pr_number": 10436,
                "filter": {"owner": "docker", "nested": {"ok": true}},
                "ids": [1, 2, 3],
                "items": [{"k": "v"}]
            }
        }),
        json!({"name": "ticker", "arguments": null}),
    ];
    for payload in &valid_payloads {
        assert!(
            validate(&out, &out_value, payload),
            "payload must validate: {payload}"
        );
    }
}

#[test]
fn convert_parameters_to_schema_enum_const_nullability() {
    let (out, strict) = convert_parameters_to_schema(&json!({
        "type": "object",
        "properties": {
            "mode": {"enum": ["auto", 0, 1]},
            "only": {"const": "x"},
            "level": {"type": "string", "enum": ["low", "high"]},
            "pick": {"enum": ["auto", 0, null]}
        },
        "required": ["pick"]
    }))
    .unwrap();
    assert!(strict);

    let out_value = Value::Object(out.clone());
    let valid = m(json!({"mode": "auto", "only": "x", "level": "low", "pick": "auto"}));
    let tests: Vec<(&str, &str, Value, bool)> = vec![
        ("mixed enum string", "mode", json!("auto"), true),
        ("mixed enum integer", "mode", json!(0), true),
        ("mixed enum omitted as null", "mode", Value::Null, true),
        ("mixed enum other", "mode", json!("bad"), false),
        ("const value", "only", json!("x"), true),
        ("const omitted as null", "only", Value::Null, true),
        ("const other", "only", json!("y"), false),
        ("typed enum omitted as null", "level", Value::Null, true),
        ("typed enum other", "level", json!("mid"), false),
        ("required enum allows null", "pick", Value::Null, true),
        ("required enum integer", "pick", json!(0), true),
        ("required enum other", "pick", json!("bad"), false),
    ];
    for (name, field, value, ok) in tests {
        let mut instance = valid.clone();
        instance.insert(field.into(), value);
        assert_eq!(
            validate(&out, &out_value, &Value::Object(instance)),
            ok,
            "case: {name}"
        );
    }
}

// schema_anyof_test.go

#[test]
fn convert_parameters_to_schema_any_of_property_keeps_no_sibling_type() {
    let src = r#"{
      "type": "object",
      "properties": {
        "cloudId": {"type": "string"},
        "expand": {
          "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}],
          "description": "Properties to expand"
        }
      },
      "required": ["cloudId"]
    }"#;
    let params: Value = serde_json::from_str(src).unwrap();

    let (out, _) = convert(params);

    let expand = &out["properties"]["expand"];
    assert!(
        expand.get("type").is_none(),
        "anyOf node must not get a sibling type: {expand}"
    );
    assert!(
        expand.get("additionalProperties").is_none(),
        "anyOf node must not get additionalProperties: {expand}"
    );
    assert_eq!(len(&expand["anyOf"]), 2);

    let mut required: Vec<&str> = out["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    required.sort_unstable();
    assert_eq!(required, ["cloudId", "expand"]);
}
