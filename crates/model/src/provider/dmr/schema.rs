//! Port of `dmr/schema.go`: tool parameter schema conversion for DMR.

use ruagent_core::schema::{ordered_schema_properties, schema_to_map};
use ruagent_core::Result;
use serde_json::Value;

/// Go `ConvertParametersToSchema`: converts a tool parameter schema to the
/// DMR Schema format.
pub fn convert_parameters_to_schema(params: &Value) -> Result<Value> {
    let mut m = schema_to_map(params)?;
    // DMR models tend to dislike `additionalProperties` in the schema
    // e.g. ai/qwen3 and ai/gpt-oss
    m.remove("additionalProperties");
    ordered_schema_properties(&mut m);
    Ok(Value::Object(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::schema::SCHEMA_PROPERTY_ORDER;
    use serde_json::json;

    /// Port of `TestWriteFileWireSchemaPathFirst` (schema_order_test.go).
    ///
    /// Go derives the schema from the `filesystem.WriteFileArgs` struct
    /// (declaration order: `path`, then `content`) via reflection, which
    /// records the order in the side key. RU tools carry no reflection, so
    /// the test sets that side key the way the Go peer does and asserts the
    /// same wire guarantee: `"path":` serializes before `"content":` even
    /// though the map insert order here is the reverse (Go's reflected map
    /// is unordered, so the side key must be what decides).
    #[test]
    fn write_file_wire_schema_path_first() {
        let mut params = json!({
            "type": "object",
            "properties": {
                "content": {"type": "string", "description": "File content"},
                "path": {"type": "string", "description": "File to write"},
            },
            "required": ["path", "content"],
            "additionalProperties": false,
        });
        params[SCHEMA_PROPERTY_ORDER] = json!(["path", "content"]);

        let schema = convert_parameters_to_schema(&params).unwrap();
        let wire = serde_json::to_string(&schema).unwrap();
        let path = wire.find("\"path\":").expect("path on the wire");
        let content = wire.find("\"content\":").expect("content on the wire");
        assert!(
            path < content,
            "path must precede content on the wire: {wire}"
        );
    }
}
