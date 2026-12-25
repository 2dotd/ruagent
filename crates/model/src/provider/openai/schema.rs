//! Port of `provider/openai/schema.go`: tool parameter schemas → OpenAI
//! function parameters, plus the strict-mode compatibility check.

use ruagent_core::schema::{default_type, schema_property_names, schema_to_map};
use serde_json::{json, Map, Value};

pub type FunctionParameters = Map<String, Value>;

/// Go `ConvertParametersToSchema`: returns the normalized schema and whether
/// it is compatible with strict mode (only the Responses API reads the flag).
pub fn convert_parameters_to_schema(
    params: &Value,
) -> serde_json::Result<(FunctionParameters, bool)> {
    let p = schema_to_map(params)?;
    let strict = is_strict_compatible(&p);
    let mut s = make_all_required(Some(p));
    ensure_type_fields(&mut s);
    remove_format_fields(&mut s);
    fix_schema_array_items(&mut s);
    Ok((s, strict))
}

const MAP_CHILDREN: [&str; 4] = ["properties", "patternProperties", "$defs", "definitions"];
const ARRAY_CHILDREN: [&str; 4] = ["anyOf", "oneOf", "allOf", "prefixItems"];
const SINGLE_CHILDREN: [&str; 8] = [
    "items",
    "additionalProperties",
    "not",
    "if",
    "then",
    "else",
    "contains",
    "propertyNames",
];

/// Go `childSchemas`. `$ref` is never followed, so recursive schemas end.
fn child_schemas(node: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    let mut out = Vec::new();
    for k in MAP_CHILDREN {
        if let Some(Value::Object(m)) = node.get(k) {
            out.extend(m.values().filter_map(Value::as_object));
        }
    }
    for k in ARRAY_CHILDREN {
        if let Some(Value::Array(a)) = node.get(k) {
            out.extend(a.iter().filter_map(Value::as_object));
        }
    }
    for k in SINGLE_CHILDREN {
        if let Some(Value::Object(m)) = node.get(k) {
            out.push(m);
        }
    }
    out
}

/// Go `walkSchema` (mutable): `f` runs before children are enumerated, so it
/// may replace sub-schemas and the walk sees the replacements.
fn walk_mut(node: &mut Map<String, Value>, f: &mut dyn FnMut(&mut Map<String, Value>)) {
    f(node);
    for (k, v) in node.iter_mut() {
        let k = k.as_str();
        if MAP_CHILDREN.contains(&k) {
            if let Value::Object(m) = v {
                for sub in m.values_mut() {
                    if let Value::Object(s) = sub {
                        walk_mut(s, f);
                    }
                }
            }
        } else if ARRAY_CHILDREN.contains(&k) {
            if let Value::Array(a) = v {
                for sub in a.iter_mut() {
                    if let Value::Object(s) = sub {
                        walk_mut(s, f);
                    }
                }
            }
        } else if SINGLE_CHILDREN.contains(&k) {
            if let Value::Object(s) = v {
                walk_mut(s, f);
            }
        }
    }
}

/// Keywords strict mode rejects whatever their content (oneOf: #4106).
const STRICT_UNSUPPORTED: [&str; 8] = [
    "oneOf",
    "allOf",
    "not",
    "if",
    "then",
    "else",
    "dependentRequired",
    "dependentSchemas",
];

/// Go `isStrictCompatible`: all-or-nothing per tool.
pub fn is_strict_compatible(schema: &Map<String, Value>) -> bool {
    !has_incompatible_node(schema, schema)
}

fn has_incompatible_node(root: &Map<String, Value>, node: &Map<String, Value>) -> bool {
    if unconstrained_schema(node) {
        return true;
    }
    if STRICT_UNSUPPORTED.iter().any(|k| node.contains_key(*k)) {
        return true;
    }
    match node.get("additionalProperties") {
        Some(Value::Object(_)) | Some(Value::Bool(true)) => return true,
        _ => {}
    }
    if let Some(r) = node.get("$ref") {
        if !is_strict_compatible_ref(root, node, r) {
            return true;
        }
    }
    child_schemas(node)
        .into_iter()
        .any(|sub| has_incompatible_node(root, sub))
}

/// Go `isStrictCompatibleRef`: local, resolvable and without siblings
/// (openai-python#1631).
fn is_strict_compatible_ref(
    root: &Map<String, Value>,
    node: &Map<String, Value>,
    r: &Value,
) -> bool {
    let Some(s) = r.as_str() else { return false };
    if s != "#" && !s.starts_with("#/") {
        return false;
    }
    resolve_json_pointer(root, s).is_some() && node.len() == 1
}

/// Go `resolveJSONPointer` (RFC 6901, local pointers only).
pub fn resolve_json_pointer<'a>(
    root: &'a Map<String, Value>,
    pointer: &str,
) -> Option<&'a Map<String, Value>> {
    let p = pointer.strip_prefix('#').unwrap_or(pointer);
    if p.is_empty() {
        return Some(root);
    }
    let rest = p.strip_prefix('/')?;
    let mut cur: &Value = root.get(&unescape(rest.split('/').next()?))?;
    for tok in rest.split('/').skip(1) {
        let tok = unescape(tok);
        cur = match cur {
            Value::Object(m) => m.get(&tok)?,
            Value::Array(a) => {
                let i: usize = tok.parse().ok()?;
                a.get(i)?
            }
            _ => return None,
        };
    }
    cur.as_object()
}

fn unescape(tok: &str) -> String {
    tok.replace("~1", "/").replace("~0", "~")
}

fn type_contains(t: Option<&Value>, want: &str) -> bool {
    match t {
        Some(Value::String(s)) => s == want,
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(want)),
        _ => false,
    }
}

/// Go `makeAllRequired`: every property becomes required (newly required
/// ones nullable), every object node gets `additionalProperties: false`
/// unless it already carries a schema.
pub fn make_all_required(schema: Option<FunctionParameters>) -> FunctionParameters {
    let mut schema = schema.unwrap_or_else(|| {
        json!({"type": "object", "properties": {}})
            .as_object()
            .cloned()
            .unwrap_or_default()
    });
    walk_mut(&mut schema, &mut |node| {
        if node.contains_key("$ref") {
            return;
        }
        if type_contains(node.get("type"), "object") {
            match node.get("additionalProperties") {
                None | Some(Value::Null) | Some(Value::Bool(true)) => {
                    node.insert("additionalProperties".into(), Value::Bool(false));
                }
                _ => {}
            }
        }
        if !matches!(node.get("properties"), Some(Value::Object(_))) {
            return;
        }
        let originally_required: Vec<String> = match node.get("required") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => vec![],
        };
        let order = schema_property_names(node);
        let Some(Value::Object(properties)) = node.get_mut("properties") else {
            return;
        };
        let mut new_required = Vec::with_capacity(order.len());
        for name in order {
            new_required.push(Value::String(name.clone()));
            let Some(Value::Object(prop)) = properties.get_mut(&name) else {
                continue;
            };
            if let Some(container) = nullable_container_type(prop) {
                prop.insert("type".into(), Value::String(container));
                let wrapped = nullable_any_of(prop.clone());
                properties.insert(name, wrapped);
                continue;
            }
            if originally_required.contains(&name) {
                continue;
            }
            let is_ref = prop.contains_key("$ref");
            let has_enum_or_const = prop.contains_key("enum") || prop.contains_key("const");
            let scalar = prop.get("type").and_then(Value::as_str).map(str::to_owned);
            match scalar.as_deref() {
                _ if is_ref => {
                    let w = nullable_any_of(prop.clone());
                    properties.insert(name, w);
                }
                Some("array" | "object") => {
                    let w = nullable_any_of(prop.clone());
                    properties.insert(name, w);
                }
                // A null type next to enum/const still rejects null; wrap instead.
                _ if has_enum_or_const => {
                    let w = nullable_any_of(prop.clone());
                    properties.insert(name, w);
                }
                Some(t) => {
                    prop.insert("type".into(), json!([t, "null"]));
                }
                None => {}
            }
        }
        node.insert("required".into(), Value::Array(new_required));
    });
    schema
}

/// Go `nullableContainerType`: exactly `[container, "null"]` in any order.
fn nullable_container_type(schema: &Map<String, Value>) -> Option<String> {
    let Some(Value::Array(a)) = schema.get("type") else {
        return None;
    };
    let types: Vec<&str> = a.iter().map(Value::as_str).collect::<Option<_>>()?;
    if types.len() != 2 {
        return None;
    }
    for (i, t) in types.iter().enumerate() {
        let other = types[1 - i];
        if *t == "null" && (other == "array" || other == "object") {
            return Some(other.to_owned());
        }
    }
    None
}

fn nullable_any_of(schema: Map<String, Value>) -> Value {
    json!({"anyOf": [Value::Object(schema), {"type": "null"}]})
}

/// Go `isCompositionNode`.
fn is_composition_node(node: &Map<String, Value>) -> bool {
    ["$ref", "anyOf", "oneOf", "allOf"]
        .iter()
        .any(|k| node.contains_key(*k))
}

/// Go `unconstrainedSchema`: a wildcard; never narrow it to an object.
fn unconstrained_schema(node: &Map<String, Value>) -> bool {
    if is_composition_node(node) {
        return false;
    }
    ![
        "type",
        "enum",
        "const",
        "properties",
        "additionalProperties",
        "required",
    ]
    .iter()
    .any(|k| node.contains_key(*k))
}

/// Go `ensureTypeFields`.
pub fn ensure_type_fields(schema: &mut FunctionParameters) {
    walk_mut(schema, &mut |node| {
        if unconstrained_schema(node) || is_composition_node(node) {
            return;
        }
        if !node.contains_key("type") {
            let t = default_type(node);
            node.insert("type".into(), t);
        }
    });
}

/// Go `removeFormatFields`: OpenAI rejects `format`.
pub fn remove_format_fields(schema: &mut FunctionParameters) {
    walk_mut(schema, &mut |node| {
        node.remove("format");
    });
}

/// Go `fixSchemaArrayItems` (Docker Desktop 4.52 MCP Gateway emits arrays
/// without `items`).
pub fn fix_schema_array_items(schema: &mut FunctionParameters) {
    let Some(Value::Object(props)) = schema.get_mut("properties") else {
        return;
    };
    for v in props.values_mut() {
        let Value::Object(prop) = v else { continue };
        add_missing_array_items(prop);
        if let Some(Value::Array(variants)) = prop.get_mut("anyOf") {
            for variant in variants.iter_mut() {
                if let Value::Object(m) = variant {
                    add_missing_array_items(m);
                }
            }
        }
    }
}

// Only a plain "array" type counts: Go's JSON-decoded multi-type arrays
// ([]any) never match there, so e.g. ["string", "array", ...] stays as-is.
fn add_missing_array_items(schema: &mut Map<String, Value>) {
    if schema.get("type").and_then(Value::as_str) == Some("array") && !schema.contains_key("items")
    {
        schema.insert("items".into(), json!({"type": "object"}));
    }
}

#[cfg(test)]
mod tests;
