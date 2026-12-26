//! Port of `gemini/diagnostics.go`: transport-category labels and the
//! request-shape summary used for diagnostics (never prompt, schema, payload,
//! or credential fields).

use serde_json::Value;

/// Go `apiSurfaceGeminiAPI`: direct Gemini Developer API.
pub const API_SURFACE_GEMINI_API: &str = "gemini_api";
/// Go `apiSurfaceVertexAI`: Vertex AI backend.
pub const API_SURFACE_VERTEX_AI: &str = "vertex_ai";
/// Go `apiSurfaceGateway`: models gateway (not yet supported in this port).
// The gateway backend rejects at construction, so no code path sets this
// surface yet; the constant records the Go vocabulary for the deferred port.
#[allow(dead_code)]
pub const API_SURFACE_GATEWAY: &str = "gateway";

/// Go `RequestShape`: summarizes a chat request without prompt, schema,
/// payload, or credential fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestShape {
    /// Requested output format kinds, e.g. `["text", "image"]`. Never their
    /// schemas.
    pub response_formats: Vec<String>,
    /// Enabled server-side tools (google_search, google_maps,
    /// code_execution, url_context).
    pub built_in_tool_kinds: Vec<String>,
    /// Number of caller-supplied function tools. Never their names,
    /// descriptions, or parameter schemas.
    pub function_tool_count: usize,
    pub stream_function_call_arguments: bool,
    /// Whether a JSON response schema was requested, never the schema itself.
    pub structured_output_present: bool,
    pub thinking_level: String,
    pub thinking_summaries: String,
    pub no_thinking_requested: bool,
    /// `"gemini_api"`, `"vertex_ai"`, or `"gateway"`.
    pub api_surface: String,
    /// Whether image output was resolved from an explicit configuration
    /// override instead of the catalogue.
    pub output_capability_known: bool,
    pub output_capability_enabled: bool,
}

/// Go `newRequestShape`: `body` is the chat request body under construction
/// (already the final snake_case wire object).
pub fn new_request_shape(
    no_thinking_requested: bool,
    api_surface: &str,
    output_capabilities_image_override: bool,
    function_tool_count: usize,
    image_output_enabled: bool,
    body: &Value,
) -> RequestShape {
    let mut shape = RequestShape {
        function_tool_count,
        no_thinking_requested,
        api_surface: api_surface.to_owned(),
        output_capability_known: output_capabilities_image_override,
        output_capability_enabled: image_output_enabled,
        ..Default::default()
    };

    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for tool in tools {
            if let Some(ty) = tool.get("type").and_then(Value::as_str) {
                if ty != "function" {
                    shape.built_in_tool_kinds.push(ty.to_owned());
                }
            }
        }
    }
    // `response_format` is the CreateModelInteractionResponseFormat union,
    // which marshals inline as an array of format objects, each tagged with
    // `"type": "text" | "image" | ...`.
    if let Some(formats) = body.get("response_format").and_then(Value::as_array) {
        for format in formats {
            match format.get("type").and_then(Value::as_str) {
                Some("text") => {
                    shape.response_formats.push("text".to_owned());
                    shape.structured_output_present |=
                        format.get("schema").is_some_and(|s| !s.is_null());
                }
                Some("image") => shape.response_formats.push("image".to_owned()),
                _ => {}
            }
        }
    }
    if let Some(config) = body.get("generation_config") {
        shape.stream_function_call_arguments = config
            .get("stream_function_call_arguments")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        shape.thinking_level = config
            .get("thinking_level")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        shape.thinking_summaries = config
            .get("thinking_summaries")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
    }
    shape
}

/// Go `(RequestShape).LogAttrs`: a flat key/value list.
// Production seam for the structured-logger diagnostics path. The workspace
// has no log-capture infra yet, so only the tests below consume it for now
// (docs/port/model.md tracks the deferred e2e).
#[allow(dead_code)]
impl RequestShape {
    pub fn log_attrs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("response_formats", self.response_formats.join(",")),
            ("built_in_tool_kinds", self.built_in_tool_kinds.join(",")),
            ("function_tool_count", self.function_tool_count.to_string()),
            (
                "stream_function_call_arguments",
                self.stream_function_call_arguments.to_string(),
            ),
            (
                "structured_output_present",
                self.structured_output_present.to_string(),
            ),
            ("thinking_level", self.thinking_level.clone()),
            ("thinking_summaries", self.thinking_summaries.clone()),
            (
                "no_thinking_requested",
                self.no_thinking_requested.to_string(),
            ),
            ("api_surface", self.api_surface.clone()),
            (
                "output_capability_known",
                self.output_capability_known.to_string(),
            ),
            (
                "output_capability_enabled",
                self.output_capability_enabled.to_string(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shape_reads_body_fields() {
        let body = json!({
            "tools": [{"type": "function"}, {"type": "google_search"}],
            "response_format": [
                {"type": "text", "schema": {"type": "object"}},
                {"type": "image"}
            ],
            "generation_config": {
                "stream_function_call_arguments": true,
                "thinking_level": "high",
                "thinking_summaries": "auto"
            }
        });
        let shape = new_request_shape(
            true,
            API_SURFACE_GEMINI_API,
            true,
            1,
            true,
            &body,
        );
        assert_eq!(shape.response_formats, vec!["text", "image"]);
        assert!(shape.structured_output_present);
        assert_eq!(shape.built_in_tool_kinds, vec!["google_search"]);
        assert!(shape.stream_function_call_arguments);
        assert_eq!(shape.thinking_level, "high");
        assert_eq!(shape.thinking_summaries, "auto");
        assert!(shape.no_thinking_requested);
        assert!(shape.output_capability_known);
        assert!(shape.output_capability_enabled);
        assert_eq!(shape.function_tool_count, 1);
    }

    #[test]
    fn empty_body_defaults() {
        let shape = new_request_shape(
            false,
            API_SURFACE_VERTEX_AI,
            false,
            0,
            false,
            &json!({}),
        );
        assert!(shape.response_formats.is_empty());
        assert!(shape.built_in_tool_kinds.is_empty());
        assert!(!shape.structured_output_present);
        assert!(!shape.output_capability_known);
        assert!(!shape.output_capability_enabled);
    }

    // ---- diagnostics_test.go leaf parity ---------------------------------
    //
    // Go's `shapeOf` helper drives newRequestShape through
    // `client.buildChatRequest`; the Rust `new_request_shape` takes the
    // resolved inputs + final wire body directly (client.rs is not ported
    // yet), so each row supplies the same values the Go client would have
    // produced. The client-driven chain is re-verified when client.rs
    // lands. Deferred Go rows: TestCreateChatCompletionStream_DebugLogNever
    // LeaksToolSchemas (client/integration) and
    // TestSplitDiffView_NeverReferencedInToolOrRequestBuildingSource
    // (Go-source-scan meta-test with no Rust counterpart).

    /// Go `TestNewRequestShape_Minimal`.
    #[test]
    fn new_request_shape_minimal() {
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            0,
            false,
            &json!({}),
        );
        assert_eq!(
            shape,
            RequestShape {
                api_surface: API_SURFACE_GEMINI_API.to_owned(),
                ..Default::default()
            }
        );
    }

    /// Go `TestNewRequestShape_ToolsAndBuiltIns`.
    #[test]
    fn new_request_shape_tools_and_built_ins() {
        let body = json!({
            "tools": [
                {"type": "function"},
                {"type": "function"},
                {"type": "google_search"},
                {"type": "google_maps"}
            ]
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_VERTEX_AI,
            false,
            2,
            false,
            &body,
        );
        assert_eq!(shape.built_in_tool_kinds, vec!["google_search", "google_maps"]);
        assert_eq!(shape.function_tool_count, 2);
        assert!(!shape.stream_function_call_arguments);
        assert_eq!(shape.api_surface, API_SURFACE_VERTEX_AI);
    }

    /// Go `TestNewRequestShape_FunctionToolsOnly`.
    #[test]
    fn new_request_shape_function_tools_only() {
        let body = json!({
            "tools": [{"type": "function"}],
            "generation_config": {"stream_function_call_arguments": true}
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            1,
            false,
            &body,
        );
        assert!(shape.built_in_tool_kinds.is_empty());
        assert_eq!(shape.function_tool_count, 1);
        assert!(shape.stream_function_call_arguments);
        assert_eq!(shape.api_surface, API_SURFACE_GEMINI_API);
    }

    /// Go `TestNewRequestShape_BuiltInToolsOnly`.
    #[test]
    fn new_request_shape_built_in_tools_only() {
        let body = json!({"tools": [{"type": "google_search"}]});
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            0,
            false,
            &body,
        );
        assert_eq!(shape.built_in_tool_kinds, vec!["google_search"]);
        assert_eq!(shape.function_tool_count, 0);
        assert!(!shape.stream_function_call_arguments);
    }

    /// Go `TestNewRequestShape_ImageOutput`.
    #[test]
    fn new_request_shape_image_output() {
        let body = json!({
            "response_format": [{"type": "text"}, {"type": "image"}]
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            true,
            0,
            true,
            &body,
        );
        assert_eq!(shape.response_formats, vec!["text", "image"]);
        assert!(shape.output_capability_known);
        assert!(shape.output_capability_enabled);
        assert!(!shape.structured_output_present);
    }

    /// Go `TestNewRequestShape_NoThinkingRequested`: diagnostics preserve
    /// the no-thinking intent even when no thinking configuration is sent.
    #[test]
    fn new_request_shape_no_thinking_requested() {
        let shape = new_request_shape(
            true,
            API_SURFACE_GEMINI_API,
            false,
            0,
            false,
            &json!({}),
        );
        assert!(shape.thinking_level.is_empty());
        assert!(shape.no_thinking_requested);
    }

    /// Go `TestNewRequestShape_Thinking`.
    #[test]
    fn new_request_shape_thinking() {
        let body = json!({
            "generation_config": {"thinking_level": "high", "thinking_summaries": "auto"}
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            0,
            false,
            &body,
        );
        assert_eq!(shape.thinking_level, "high");
        assert_eq!(shape.thinking_summaries, "auto");
    }

    /// Go `TestNewRequestShape_StructuredOutputPresent`: presence is a
    /// boolean only — never the schema contents.
    #[test]
    fn new_request_shape_structured_output_present() {
        let body = json!({
            "response_format": [
                {"type": "text", "schema": {"type": "object", "properties": {"secret_field_name": {"type": "string"}}}}
            ]
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            0,
            false,
            &body,
        );
        assert!(shape.structured_output_present);
        for (_, value) in shape.log_attrs() {
            assert!(!value.contains("secret_field_name"));
        }
    }

    /// Go `TestNewRequestShape_OutputCapabilityUsesResolvedValue` (3 rows):
    /// diagnostics distinguish an explicit override while reporting the
    /// resolved capability. Go resolves the catalogue via a modelsdev
    /// store; the Rust inputs are the already-resolved booleans.
    #[test]
    fn new_request_shape_output_capability_uses_resolved_value() {
        for (name, override_known, enabled, want_known, want_enabled) in [
            ("catalogue enabled", false, true, false, true),
            ("declared false", true, false, true, false),
            ("declared true", true, true, true, true),
        ] {
            let shape = new_request_shape(
                false,
                API_SURFACE_GEMINI_API,
                override_known,
                0,
                enabled,
                &json!({}),
            );
            assert_eq!(shape.output_capability_known, want_known, "{name}");
            assert_eq!(shape.output_capability_enabled, want_enabled, "{name}");
        }
    }

    /// Go `TestRequestShape_LogAttrsNeverLeaksToolSchemas`: nothing
    /// serialized by log_attrs carries a tool's name, description, or
    /// parameter schema.
    #[test]
    fn request_shape_log_attrs_never_leaks_tool_schemas() {
        const MARKER: &str = "SECRET_TOOL_DESCRIPTION_MARKER";
        let body = json!({
            "tools": [{
                "type": "function",
                "function": {"name": MARKER, "description": MARKER, "parameters": {"type": "object", "properties": {MARKER: {"type": "string"}}}}
            }]
        });
        let shape = new_request_shape(
            false,
            API_SURFACE_GEMINI_API,
            false,
            1,
            false,
            &body,
        );
        for (key, value) in shape.log_attrs() {
            assert!(
                !value.contains(MARKER) && !key.contains(MARKER),
                "RequestShape must never carry tool descriptions or schemas"
            );
        }
    }
}
