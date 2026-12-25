//! Port of `gemini/schema.go`: tool parameters → the JSON Schema subset
//! Gemini accepts.

use ruagent_core::schema::{ordered_schema_properties, schema_to_map};
use serde_json::{Map, Value};

/// Go `ConvertParametersToSchema`: converts tool parameters to the JSON
/// Schema subset Gemini accepts, with properties serialized in declaration
/// order.
pub fn convert_parameters_to_schema(params: &Value) -> Result<Map<String, Value>, serde_json::Error> {
    let mut m = schema_to_map(params)?;

    normalize_boolean_schemas(&mut m);
    normalize_type_fields(&mut m);
    normalize_enum_values(&mut m);
    ordered_schema_properties(&mut m);

    Ok(m)
}

/// Go `normalizeBooleanSchemas`: recursively replaces JSON Schema boolean
/// sub-schemas with their object-form equivalent. JSON Schema allows any
/// sub-schema position to be a bare boolean (true: anything validates, false:
/// nothing does), which Gemini rejects. Schema generators such as
/// google/jsonschema-go render a Go any/interface{} field as `true`, so MCP
/// tools exposing one would otherwise be unusable. A boolean
/// additionalProperties is meaningful and left untouched.
fn normalize_boolean_schemas(m: &mut Map<String, Value>) {
    for key in ["properties", "patternProperties", "$defs", "definitions"] {
        if let Some(sub) = m.get_mut(key).and_then(Value::as_object_mut) {
            for v in sub.values_mut() {
                coerce_boolean_schema(v);
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(arr) = m.get_mut(key).and_then(Value::as_array_mut) {
            for v in arr.iter_mut() {
                coerce_boolean_schema(v);
            }
        }
    }
    for key in ["items", "not", "if", "then", "else", "contains", "propertyNames"] {
        if let Some(v) = m.get_mut(key) {
            coerce_boolean_schema(v);
        }
    }
    if let Some(sub) = m.get_mut("additionalProperties").and_then(Value::as_object_mut) {
        normalize_boolean_schemas(sub);
    }
}

/// Go `coerceBooleanSchema`: maps a boolean schema to `{}` and recurses into
/// objects. A `false` schema has no meaningful equivalent for a tool
/// parameter.
fn coerce_boolean_schema(v: &mut Value) {
    if v.is_boolean() {
        *v = Value::Object(Map::new());
    } else if let Some(obj) = v.as_object_mut() {
        normalize_boolean_schemas(obj);
    }
}

/// Go `normalizeTypeFields`: recursively collapses type arrays such as
/// `["string", "null"]` to their first non-null type.
fn normalize_type_fields(m: &mut Map<String, Value>) {
    let picked = m
        .get("type")
        .and_then(Value::as_array)
        .map(|type_arr| pick_non_null_type(type_arr));
    if let Some(picked) = picked {
        m.insert("type".into(), Value::String(picked));
    }

    if let Some(props) = m.get_mut("properties").and_then(Value::as_object_mut) {
        for prop in props.values_mut() {
            if let Some(prop_map) = prop.as_object_mut() {
                normalize_type_fields(prop_map);
            }
        }
    }

    if let Some(items) = m.get_mut("items").and_then(Value::as_object_mut) {
        normalize_type_fields(items);
    }
}

/// Go `pickNonNullType`.
fn pick_non_null_type(type_arr: &[Value]) -> String {
    for t in type_arr {
        if let Some(s) = t.as_str() {
            if s != "null" {
                return s.to_owned();
            }
        }
    }
    if let Some(first) = type_arr.first().and_then(Value::as_str) {
        return first.to_owned();
    }
    "string".to_owned()
}

/// Go `normalizeEnumValues`: recursively converts non-string enum values to
/// strings: Gemini only accepts string enums, so schemas like
/// `{"enum": [true]}` (e.g. GitHub MCP issue_write) would be rejected.
fn normalize_enum_values(m: &mut Map<String, Value>) {
    let stringified = m
        .get("enum")
        .and_then(Value::as_array)
        .map(|values| stringify_enum_values(values));
    if let Some(stringified) = stringified {
        m.insert("enum".into(), Value::Array(stringified));
    }

    if let Some(props) = m.get_mut("properties").and_then(Value::as_object_mut) {
        for prop in props.values_mut() {
            if let Some(prop_map) = prop.as_object_mut() {
                normalize_enum_values(prop_map);
            }
        }
    }

    if let Some(items) = m.get_mut("items").and_then(Value::as_object_mut) {
        normalize_enum_values(items);
    }

    if let Some(any_of) = m.get_mut("anyOf").and_then(Value::as_array_mut) {
        for sub in any_of {
            if let Some(sub_map) = sub.as_object_mut() {
                normalize_enum_values(sub_map);
            }
        }
    }
}

/// Go `stringifyEnumValues`.
fn stringify_enum_values(values: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        match v {
            Value::String(s) => out.push(Value::String(s.clone())),
            // Nullability is expressed via the type, not an enum value.
            Value::Null => {}
            other => {
                if let Ok(b) = serde_json::to_string(other) {
                    out.push(Value::String(b));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::schema::SCHEMA_PROPERTY_ORDER;
    use serde_json::json;

    /// Go `assert.JSONEq`: deep equality that ignores object key order
    /// (serde_json's `preserve_order` makes `Value` eq order-sensitive).
    fn json_eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len()
                    && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
            }
            (Value::Array(x), Value::Array(y)) => {
                x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
            }
            _ => a == b,
        }
    }

    /// Go `wirePropertyOrder` (schema_order_test.go): the top-level property
    /// names in serialized order. `preserve_order` keeps document order through
    /// the parse, so iterating the properties map yields the wire order.
    fn wire_property_order(schema: &Map<String, Value>) -> Vec<String> {
        schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties object")
            .keys()
            .cloned()
            .collect()
    }

    /// Go `TestConvertParametersToSchema_BooleanSubSchema`
    /// (schema_boolean_test.go): a boolean sub-schema — what a JSON Schema
    /// generator emits for a Go any/interface{} field — becomes an object
    /// schema Gemini accepts.
    #[test]
    fn convert_parameters_to_schema_boolean_sub_schema() {
        let params = json!({
            "type": "object",
            "properties": {
                "address": {"type": "string"},
                // interface{} fields -> boolean "true" schema (any value).
                "count": true,
                "for_each": true,
                "nested": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {"value": true}
                    }
                }
            },
            "required": ["address"]
        });

        let schema = convert_parameters_to_schema(&params).expect("convert");
        let data = serde_json::to_string(&Value::Object(schema)).expect("serialize");
        let want = json!({
            "type": "object",
            "properties": {
                "address": {"type": "string"},
                "count": {},
                "for_each": {},
                "nested": {"type": "array", "items": {"type": "object", "properties": {"value": {}}}}
            },
            "required": ["address"]
        });
        let got: Value = serde_json::from_str(&data).expect("parse");
        assert!(json_eq(&got, &want), "got {data}");
    }

    /// Go `TestNormalizeBooleanSchemas` (schema_boolean_test.go): bare-boolean
    /// sub-schemas are coerced to objects, a boolean `additionalProperties` is
    /// meaningful and preserved.
    #[test]
    fn normalize_boolean_schemas_coerces_and_preserves_additional_properties() {
        let mut m = json!({
            "properties": {
                "any": true,
                "none": false,
                "obj": {"type": "array", "items": true}
            },
            // additionalProperties booleans are meaningful and must be preserved.
            "additionalProperties": false
        })
        .as_object()
        .expect("object")
        .clone();

        normalize_boolean_schemas(&mut m);

        let props = m.get("properties").and_then(Value::as_object).expect("props");
        assert!(
            props.get("any").is_some_and(Value::is_object),
            "true schema not coerced to object: {:?}",
            props.get("any")
        );
        assert!(
            props.get("none").is_some_and(Value::is_object),
            "false schema not coerced to object: {:?}",
            props.get("none")
        );
        let obj = props.get("obj").and_then(Value::as_object).expect("obj");
        assert!(
            obj.get("items").is_some_and(Value::is_object),
            "items true schema not coerced: {:?}",
            obj.get("items")
        );
        assert_eq!(
            m.get("additionalProperties"),
            Some(&Value::Bool(false)),
            "additionalProperties changed"
        );
    }

    /// Go `TestWriteFileSchemaPropertyOrdering` (schema_order_test.go).
    ///
    /// DEVIATION: Go builds the input by reflection via
    /// `tools.MustSchemaFor[WriteFileArgs]` and `AddDescriptionParameter`. The
    /// model crate cannot reach the tools crate (dependency direction:
    /// tools→core, model→core), so the equivalent shape is hand-built:
    /// declaration order `[path, content, description]` recorded in the
    /// `x-docker-agent-property-order` side key, with properties inserted
    /// scrambled to prove the converter reorders by the side key and strips
    /// it. The behavior under test is identical.
    #[test]
    fn write_file_schema_property_ordering() {
        let params = json!({
            "type": "object",
            "properties": {
                "content": {"type": "string", "description": "File content"},
                "description": {"type": "string"},
                "path": {"type": "string", "description": "File to write"}
            },
            "required": ["path", "content"],
            SCHEMA_PROPERTY_ORDER: ["path", "content", "description"]
        });

        let schema = convert_parameters_to_schema(&params).expect("convert");
        let data = serde_json::to_string(&Value::Object(schema.clone())).expect("serialize");
        assert_eq!(
            wire_property_order(&schema),
            ["path", "content", "description"],
            "order wrong: {data}"
        );
        assert!(
            !data.contains(SCHEMA_PROPERTY_ORDER),
            "side key leaked: {data}"
        );
    }

    /// Go `TestNestedOptionalArgumentsKeepDeclarationOrder` (schema_order_test.go).
    /// Same reflection deviation as `write_file_schema_property_ordering`: the
    /// `args`/`child` structs are hand-built as the JSON reflection would emit.
    #[test]
    fn nested_optional_arguments_keep_declaration_order() {
        let params = json!({
            "type": "object",
            "properties": {
                "alpha": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "zulu": {"type": "string"},
                            "alpha": {"type": "string"}
                        },
                        "required": ["alpha"],
                        SCHEMA_PROPERTY_ORDER: ["zulu", "alpha"]
                    }
                },
                "zulu": {"type": "string"}
            },
            "required": ["alpha"],
            SCHEMA_PROPERTY_ORDER: ["zulu", "alpha"]
        });

        let schema = convert_parameters_to_schema(&params).expect("convert");
        let data = serde_json::to_string(&Value::Object(schema)).expect("serialize");
        // zulu is the first property at both the top level and the nested item.
        assert_eq!(
            data.matches("\"properties\":{\"zulu\":").count(),
            2,
            "zulu not first at both levels: {data}"
        );
        assert!(
            !data.contains(SCHEMA_PROPERTY_ORDER),
            "side key leaked: {data}"
        );
    }
}
