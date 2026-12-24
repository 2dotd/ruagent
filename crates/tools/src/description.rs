//! Port of `pkg/tools/description.go`.

use ruagent_core::tools::Tool;
use serde_json::{json, Map, Value};

use crate::schema::schema_to_map;

pub const DESCRIPTION_PARAM: &str = "description";

/// Go `AddDescriptionParameter`.
pub fn add_description_parameter(tools: Vec<Tool>) -> Vec<Tool> {
    tools.into_iter().map(add_description_param).collect()
}

fn add_description_param(mut tool: Tool) -> Tool {
    if !tool.add_description_parameter {
        return tool;
    }
    let Ok(mut schema) = schema_to_map(&tool.parameters) else {
        return tool;
    };
    if !schema.get("properties").is_some_and(Value::is_object) {
        schema.insert("properties".into(), Value::Object(Map::new()));
    }
    if let Some(Value::Object(props)) = schema.get_mut("properties") {
        props.insert(
            DESCRIPTION_PARAM.into(),
            json!({"type": "string", "description": "Brief description of this call"}),
        );
    }
    tool.parameters = Value::Object(schema);
    tool
}

/// Go `FilterReadOnly`: keeps tools with a read-only hint.
pub fn filter_read_only(tools: Vec<Tool>) -> Vec<Tool> {
    tools
        .into_iter()
        .filter(|t| t.annotations.read_only_hint == Some(true))
        .collect()
}

/// Go `ExtractDescription`.
pub fn extract_description(arguments: &str) -> String {
    serde_json::from_str::<Map<String, Value>>(arguments)
        .ok()
        .and_then(|m| {
            m.get(DESCRIPTION_PARAM)
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_core::tools::ToolAnnotations;

    fn tool(params: Value, flag: bool) -> Tool {
        Tool {
            name: "test_tool".into(),
            parameters: params,
            add_description_parameter: flag,
            ..Default::default()
        }
    }

    #[test]
    fn adds_description_parameter() {
        let r = add_description_parameter(vec![tool(
            json!({"type":"object","properties":{"path":{"type":"string","description":"The file path"}},"required":["path"]}),
            true,
        )]);
        assert_eq!(r.len(), 1);
        let d = &r[0].parameters["properties"][DESCRIPTION_PARAM];
        assert_eq!(d["type"], "string");
        assert!(d["description"].as_str().unwrap().contains("description"));
        assert_eq!(r[0].parameters["required"], json!(["path"]));
    }

    #[test]
    fn preserves_original_parameters() {
        let r = add_description_parameter(vec![tool(
            json!({"type":"object","properties":{"path":{"type":"string","description":"The file path"}}}),
            true,
        )]);
        let p = &r[0].parameters["properties"]["path"];
        assert_eq!(p["type"], "string");
        assert_eq!(p["description"], "The file path");
    }

    #[test]
    fn skips_tools_without_flag() {
        let r =
            add_description_parameter(vec![tool(json!({"type":"object","properties":{}}), false)]);
        assert!(r[0].parameters["properties"]
            .get(DESCRIPTION_PARAM)
            .is_none());
    }

    #[test]
    fn null_parameters_get_object_schema() {
        let r = add_description_parameter(vec![tool(Value::Null, true)]);
        assert_eq!(r[0].parameters["type"], "object");
        assert!(r[0].parameters["properties"]
            .get(DESCRIPTION_PARAM)
            .is_some());
    }

    #[test]
    fn extract_description_rows() {
        let rows = [
            (
                "extracts description",
                r#"{"path": "/tmp/file.txt", "description": "Reading config file"}"#,
                "Reading config file",
            ),
            (
                "returns empty for missing description",
                r#"{"path": "/tmp/file.txt"}"#,
                "",
            ),
            ("returns empty for invalid JSON", "invalid json", ""),
            (
                "returns empty for non-string description",
                r#"{"description": 123}"#,
                "",
            ),
            ("handles empty args", "", ""),
        ];
        for (name, args, want) in rows {
            assert_eq!(extract_description(args), want, "{name}");
        }
    }

    #[test]
    fn filter_read_only_keeps_hinted() {
        let ro = Tool {
            name: "r".into(),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                ..Default::default()
            },
            ..Default::default()
        };
        let w = Tool {
            name: "w".into(),
            ..Default::default()
        };
        let out = filter_read_only(vec![ro, w]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "r");
    }
}
