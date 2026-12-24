//! Port of `pkg/tools/schema.go`, `schema_order.go`, `tool_json.go`, plus
//! `ToolType` (tools.go) and `WithoutSearchOnly` (catalog.go). Owner: ru-tools.
//!
//! Deviation: property declaration order is kept by serde_json's
//! `preserve_order` map instead of a side key; [`SCHEMA_PROPERTY_ORDER`] is
//! honoured on input (from Go peers) and stripped on output.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

pub const SCHEMA_PROPERTY_ORDER: &str = "x-docker-agent-property-order";

const COMPOSITION_KEYWORDS: [&str; 3] = ["anyOf", "oneOf", "allOf"];

/// Go `SchemaToMap`: normalizes a tool parameter schema for providers.
pub fn schema_to_map(params: &Value) -> serde_json::Result<Map<String, Value>> {
    let mut m = match params {
        Value::Null => Map::new(),
        Value::Object(o) => o.clone(),
        _ => {
            return Err(serde::de::Error::custom(
                "tool schema must be a JSON object",
            ))
        }
    };
    if m.get("type").is_none_or(Value::is_null) {
        m.insert("type".into(), "object".into());
    }
    if m.get("properties").is_none_or(Value::is_null) {
        m.insert("properties".into(), Value::Object(Map::new()));
    }
    if m.get("required").is_some_and(Value::is_null) {
        m.remove("required");
    }
    ensure_property_types(&mut m);
    strip_null_from_required_types(&mut m);
    Ok(m)
}

fn required_set(schema: &Map<String, Value>) -> Vec<String> {
    match schema.get("required") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        _ => Vec::new(),
    }
}

fn strip_null_from_required_types(schema: &mut Map<String, Value>) {
    let required = required_set(schema);
    let Some(Value::Object(props)) = schema.get_mut("properties") else {
        return;
    };
    for (name, v) in props.iter_mut() {
        let Value::Object(prop) = v else { continue };
        if required.iter().any(|r| r == name) {
            remove_null_from_type(prop);
        }
        strip_null_from_required_types(prop);
        if let Some(Value::Object(items)) = prop.get_mut("items") {
            strip_null_from_required_types(items);
        }
    }
}

fn remove_null_from_type(prop: &mut Map<String, Value>) {
    if allows_null_value(prop) {
        return;
    }
    let Some(Value::Array(arr)) = prop.get("type") else {
        return;
    };
    let filtered: Vec<Value> = arr
        .iter()
        .filter(|t| t.as_str() != Some("null"))
        .cloned()
        .collect();
    match filtered.len() {
        0 => {}
        1 => {
            prop.insert("type".into(), filtered.into_iter().next().unwrap());
        }
        _ => {
            prop.insert("type".into(), Value::Array(filtered));
        }
    }
}

fn is_composition(node: &Map<String, Value>) -> bool {
    COMPOSITION_KEYWORDS.iter().any(|k| node.contains_key(*k))
}

// $ref and anyOf/oneOf/allOf nodes never get an injected sibling "type":
// it would break OpenAI strict mode / make the union unsatisfiable.
fn ensure_property_types(schema: &mut Map<String, Value>) {
    let Some(Value::Object(props)) = schema.get_mut("properties") else {
        return;
    };
    for (_, v) in props.iter_mut() {
        let Value::Object(prop) = v else { continue };
        if prop.contains_key("$ref") {
            continue;
        }
        if is_composition(prop) {
            for kw in COMPOSITION_KEYWORDS {
                let Some(Value::Array(variants)) = prop.get_mut(kw) else {
                    continue;
                };
                for variant in variants.iter_mut() {
                    if let Value::Object(vm) = variant {
                        ensure_property_types(vm);
                        if let Some(Value::Object(items)) = vm.get_mut("items") {
                            ensure_property_types(items);
                        }
                    }
                }
            }
            continue;
        }
        if prop.get("type").is_none_or(Value::is_null) {
            let t = default_type(prop);
            prop.insert("type".into(), t);
        }
        ensure_property_types(prop);
        if let Some(Value::Object(items)) = prop.get_mut("items") {
            ensure_property_types(items);
        }
    }
}

/// Go `DefaultType`: JSON type(s) of enum/const values, else "object".
pub fn default_type(node: &Map<String, Value>) -> Value {
    let mut values: Vec<&Value> = match node.get("enum") {
        Some(Value::Array(a)) => a.iter().collect(),
        _ => Vec::new(),
    };
    if let Some(c) = node.get("const") {
        values.push(c);
    }
    let mut types: Vec<&'static str> = Vec::new();
    for v in values {
        let t = match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::String(_) => "string",
            Value::Number(n) => {
                if n.is_i64()
                    || n.is_u64()
                    || n.as_f64()
                        .is_some_and(|f| f.fract() == 0.0 && f.is_finite())
                {
                    "integer"
                } else {
                    "number"
                }
            }
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        if !types.contains(&t) {
            types.push(t);
        }
    }
    if types.contains(&"number") {
        types.retain(|t| *t != "integer");
    }
    match types.len() {
        0 => "object".into(),
        1 => types[0].into(),
        _ => Value::Array(types.into_iter().map(Value::from).collect()),
    }
}

/// Go `AllowsNullValue`.
pub fn allows_null_value(node: &Map<String, Value>) -> bool {
    if let Some(Value::Array(e)) = node.get("enum") {
        if e.iter().any(Value::is_null) {
            return true;
        }
    }
    matches!(node.get("const"), Some(Value::Null))
}

/// Go `ConvertSchema`: normalize then decode into `T`.
pub fn convert_schema<T: DeserializeOwned>(params: &Value) -> serde_json::Result<T> {
    let mut m = schema_to_map(params)?;
    ordered_schema_properties(&mut m);
    serde_json::from_value(Value::Object(m))
}

/// Go `SchemaPropertyNames`: declared order first (side key from Go peers),
/// then remaining properties in map (insertion) order.
pub fn schema_property_names(schema: &Map<String, Value>) -> Vec<String> {
    let Some(Value::Object(props)) = schema.get("properties") else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::with_capacity(props.len());
    if let Some(Value::Array(order)) = schema.get(SCHEMA_PROPERTY_ORDER) {
        for n in order.iter().filter_map(Value::as_str) {
            if props.contains_key(n) && !out.iter().any(|o| o == n) {
                out.push(n.to_string());
            }
        }
    }
    for k in props.keys() {
        if !out.contains(k) {
            out.push(k.clone());
        }
    }
    out
}

/// Go `OrderedSchemaProperties`: applies the side-key order and strips it, recursively.
pub fn ordered_schema_properties(schema: &mut Map<String, Value>) {
    let ordered = ordered_value(&Value::Object(std::mem::take(schema)));
    if let Value::Object(o) = ordered {
        *schema = o;
    }
}

fn ordered_value(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, child) in m {
                if k != SCHEMA_PROPERTY_ORDER {
                    out.insert(k.clone(), ordered_value(child));
                }
            }
            if let Some(Value::Object(props)) = out.get("properties") {
                let names = schema_property_names(m);
                let mut reordered = Map::new();
                for n in names {
                    if let Some(p) = props.get(&n) {
                        reordered.insert(n, p.clone());
                    }
                }
                out.insert("properties".into(), Value::Object(reordered));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(ordered_value).collect()),
        other => other.clone(),
    }
}

/// Go `SchemaToOrderedMap`: decode without normalizing.
pub fn schema_to_ordered_map(schema: &Value) -> serde_json::Result<Option<Map<String, Value>>> {
    match schema {
        Value::Null => Ok(None),
        Value::Object(o) => Ok(Some(o.clone())),
        _ => Err(serde::de::Error::custom(
            "tool schema must be a JSON object",
        )),
    }
}

/// Go `tools.ToolType` (the `type` of a tool call, normally "function").
pub type ToolType = String;

/// Go `WithoutSearchOnly`: drops search-only tools for providers without
/// native tool search; listed catalog tools stay.
pub fn without_search_only(tools: Vec<crate::tools::Tool>) -> Vec<crate::tools::Tool> {
    if !tools.iter().any(|t| t.search_only) {
        return tools;
    }
    tools.into_iter().filter(|t| !t.search_only).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Value {
        Value::Object(schema_to_map(&v).unwrap())
    }

    #[test]
    fn nil() {
        assert_eq!(map(Value::Null), json!({"type":"object","properties":{}}));
    }

    #[test]
    fn missing_type() {
        assert_eq!(
            map(json!({"properties":{}})),
            json!({"type":"object","properties":{}})
        );
    }

    #[test]
    fn missing_empty_properties() {
        assert_eq!(
            map(json!({"type":"object"})),
            json!({"type":"object","properties":{}})
        );
    }

    #[test]
    fn property_without_type() {
        assert_eq!(
            map(
                json!({"type":"object","properties":{"name":{"type":"string"},"metadata":{"description":"some metadata"}}})
            ),
            json!({"type":"object","properties":{"name":{"type":"string"},"metadata":{"type":"object","description":"some metadata"}}})
        );
    }

    #[test]
    fn enum_property_without_type() {
        let m = map(
            json!({"type":"object","properties":{"mode":{"enum":["auto",0,1]},"only":{"const":"x"}}}),
        );
        assert_eq!(
            m["properties"]["mode"]["type"],
            json!(["string", "integer"])
        );
        assert_eq!(m["properties"]["only"]["type"], json!("string"));
    }

    #[test]
    fn required_enum_keeps_null() {
        let m = map(
            json!({"type":"object","properties":{"mode":{"enum":["auto",0,null]},"none":{"const":null}},"required":["mode","none"]}),
        );
        assert_eq!(
            m["properties"]["mode"]["type"],
            json!(["string", "integer", "null"])
        );
        assert_eq!(m["properties"]["none"]["type"], json!("null"));
    }

    #[test]
    fn nested_property_without_type() {
        assert_eq!(
            map(
                json!({"type":"object","properties":{"config":{"type":"object","properties":{"host":{"type":"string"},"metadata":{"description":"nested metadata without type"}}}}})
            ),
            json!({"type":"object","properties":{"config":{"type":"object","properties":{"host":{"type":"string"},"metadata":{"type":"object","description":"nested metadata without type"}}}}})
        );
    }

    #[test]
    fn array_items_property_without_type() {
        assert_eq!(
            map(
                json!({"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"value":{"description":"value without type"}}}}}})
            ),
            json!({"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"value":{"type":"object","description":"value without type"}}}}}})
        );
    }

    #[test]
    fn deeply_nested_property_without_type() {
        let m = map(
            json!({"type":"object","properties":{"level1":{"type":"object","properties":{"level2":{"type":"object","properties":{"level3":{"description":"deeply nested without type"}}}}}}}),
        );
        assert_eq!(
            m["properties"]["level1"]["properties"]["level2"]["properties"]["level3"],
            json!({"type":"object","description":"deeply nested without type"})
        );
    }

    #[test]
    fn strips_null_from_required_array_types() {
        assert_eq!(
            map(json!({"type":"object","properties":{
                "paths":{"type":["null","array"],"items":{"type":"string"}},
                "excludePatterns":{"type":["null","array"],"items":{"type":"string"}}},"required":["paths"]})),
            json!({"type":"object","properties":{
                "paths":{"type":"array","items":{"type":"string"}},
                "excludePatterns":{"type":["null","array"],"items":{"type":"string"}}},"required":["paths"]})
        );
    }

    #[test]
    fn ref_property_left_as_leaf() {
        let m = map(
            json!({"type":"object","properties":{"p":{"$ref":"#/$defs/thing"}},"$defs":{"thing":{"type":"string"}}}),
        );
        assert_eq!(m["properties"]["p"], json!({"$ref":"#/$defs/thing"}));
    }

    #[test]
    fn ref_property_in_nested_object_left_as_leaf() {
        let m = map(
            json!({"type":"object","properties":{"config":{"type":"object","properties":{"p":{"$ref":"#/$defs/thing"}}}},"$defs":{"thing":{"type":"string"}}}),
        );
        assert_eq!(
            m["properties"]["config"]["properties"]["p"],
            json!({"$ref":"#/$defs/thing"})
        );
    }

    // Composition nodes are not typed, but their variants are walked.
    #[test]
    fn composition_property_not_typed_variants_walked() {
        let m = map(json!({"type":"object","properties":{"expand":{"anyOf":[
            {"type":"string"},{"type":"object","properties":{"x":{"description":"d"}}}]}}}));
        assert!(m["properties"]["expand"].get("type").is_none());
        assert_eq!(
            m["properties"]["expand"]["anyOf"][1]["properties"]["x"]["type"],
            "object"
        );
    }

    #[test]
    fn null_required_dropped() {
        assert_eq!(
            map(json!({"type":"object","required":null})),
            json!({"type":"object","properties":{}})
        );
    }

    #[test]
    fn non_object_schema_errors() {
        assert!(schema_to_map(&json!([1])).is_err());
        assert!(schema_to_map(&json!("x")).is_err());
    }

    #[test]
    fn default_type_number_absorbs_integer() {
        let n = json!({"enum":[1, 1.5]});
        assert_eq!(default_type(n.as_object().unwrap()), json!("number"));
        let i = json!({"enum":[2.0]});
        assert_eq!(default_type(i.as_object().unwrap()), json!("integer"));
    }

    // Port of TestOrderedSchemaProperties.
    // Port of TestSchemaDeclarationOrderSurvivesToolRoundTrip (adapted: order is native).
    #[test]
    fn convert_schema_decodes() {
        #[derive(serde::Deserialize)]
        struct S {
            #[serde(rename = "type")]
            ty: String,
        }
        let s: S = convert_schema(&Value::Null).unwrap();
        assert_eq!(s.ty, "object");
    }

    #[test]
    fn ordered_schema_properties_applies_side_key() {
        let mut s = json!({"properties":{"content":{"type":"string"},"description":{"type":"string"},"path":{"type":"string"}},
            SCHEMA_PROPERTY_ORDER:["path","content"],"required":["content","description","path"]})
        .as_object()
        .unwrap()
        .clone();
        ordered_schema_properties(&mut s);
        let out = serde_json::to_string(&s).unwrap();
        assert!(out.find("\"path\":").unwrap() < out.find("\"content\":").unwrap());
        assert!(!out.contains(SCHEMA_PROPERTY_ORDER));
        assert_eq!(
            schema_property_names(&s),
            ["path", "content", "description"]
        );
    }

    #[test]
    fn declaration_order_survives_tool_round_trip() {
        use crate::tools::Tool;
        let params = json!({"type":"object","properties":{
            "second":{"type":"string"},"zulu":{"type":"string"},
            "alpha":{"type":["null","array"],"items":{"type":"object","properties":{"zulu":{"type":"string"},"alpha":{"type":"string"}}}}},
            "required":["zulu","alpha"]});
        // Go appends "description" via AddDescriptionParameter (a tools-crate helper).
        let mut params = Value::Object(schema_to_map(&params).unwrap());
        params["properties"]["description"] = json!({"type": "string"});
        let mut tool = Tool {
            name: "ordered".into(),
            parameters: params,
            ..Default::default()
        };
        for _ in 0..2 {
            let data = serde_json::to_string(&tool).unwrap();
            assert!(!data.contains(SCHEMA_PROPERTY_ORDER));
            assert!(data.find("\"second\":").unwrap() < data.find("\"zulu\":").unwrap());
            assert!(data.find("\"second\":").unwrap() < data.find("\"alpha\":").unwrap());
            let decoded: Tool = serde_json::from_str(&data).unwrap();
            let m = schema_to_map(&decoded.parameters).unwrap();
            assert_eq!(
                schema_property_names(&m),
                ["second", "zulu", "alpha", "description"]
            );
            let child = m["properties"]["alpha"]["items"].as_object().unwrap();
            assert_eq!(schema_property_names(child), ["zulu", "alpha"]);
            tool = decoded;
        }
    }
}
