//! Port of `pkg/tools/builtin/structuredoutput`: the internal tool behind
//! tool-mode structured output (`structured_output.mode: tool`). Instead of
//! asking the provider for native structured output, the runtime exposes a
//! single tool whose Parameters are exactly the configured JSON schema; the
//! model delivers its final answer by calling it, and the arguments are
//! validated against the same schema before the result is accepted.
//!
//! Source: `structuredoutput.go` (174 LOC). No `creator.go` in Go — the set
//! is wired by the runtime (agent opts / evaluation), not the teamloader
//! toolset registry, so there is no teamloader creator to register.
//! Deviations from Go:
//!
//! - Go's `New` marshals `cfg.Schema` (`map[string]any`), decodes it back
//!   into `any` for the ref screen, then unmarshals it a third time into a
//!   typed `jsonschema.Schema` (catching shape errors) and calls
//!   `Resolve(nil)`. The port goes straight from the config's
//!   `BTreeMap<String, Value>` to a `serde_json::Value` (infallible for
//!   that type — the "marshaling schema" and "decoding schema" rows
//!   collapse) and compiles once with `jsonschema::options().build`, which
//!   folds Go's typed-unmarshal ("invalid schema") and `Resolve`
//!   ("compiling schema") failures into one error, reported as
//!   "compiling schema: …".
//! - Draft selection: Go's validator picks the dialect from the `$schema`
//!   keyword at `Resolve` time. The port pre-screens `$schema` with
//!   [`supported_draft`] (same URI set, same error text) and otherwise lets
//!   the crate autodetect; `Draft::default()` is 2020-12, matching Go's
//!   "empty means draft 2020-12".
//! - Go's `json.Compact` is textual: it strips whitespace but preserves
//!   number literals (`1.50` stays `1.50`). The port parses with
//!   `serde_json` (preserve_order keeps key order) and re-serialises, so
//!   numbers normalise (`1.50` → `1.5`). Integer inputs — every case the
//!   Go tests cover — are byte-identical.
//! - Go's `handle` returns `(result, nil)`; the port's handler returns the
//!   [`ToolCallResult`] directly.
//! - Go's validator error text names the failing property inline; the
//!   crate's `ValidationError` Display omits the path, so the port prefixes
//!   `instance_path` (`age: "old" is not of type "integer"`).
//! - `rejectNonLocalRefs` walks a Go map whose iteration order is random —
//!   with several bad `$ref`s Go reports an arbitrary one; the port reports
//!   the first in document order.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_config::latest::StructuredOutput;
use ruagent_core::context::Context;
use ruagent_core::tools::{
    Tool, ToolAnnotations, ToolCall, ToolCallResult, ToolHandler, ToolRuntime,
};
use serde_json::Value;

/// Go `ToolName`: the reserved name of the internal structured-output tool.
pub const TOOL_NAME: &str = "__structured_output__";

/// Go `category`.
const CATEGORY: &str = "structured_output";

/// Go `rejectNonLocalRefs`: walks a decoded JSON schema and rejects any
/// `$ref` that is not a string starting with `"#"`. The validator has no
/// remote loader, so non-local refs fail anyway; rejecting them here keeps
/// that guarantee explicit against SSRF and local-file disclosure,
/// independent of the library. The walk is deliberately conservative: even
/// a property that merely happens to be named `$ref` is rejected rather
/// than risk missing a real one.
fn reject_non_local_refs(node: &Value) -> Result<(), String> {
    match node {
        Value::Object(map) => {
            for (key, val) in map {
                if key == "$ref" {
                    let Some(ref_str) = val.as_str() else {
                        return Err(format!("$ref must be a string, got {val}"));
                    };
                    if !ref_str.starts_with('#') {
                        return Err(format!(
                            "non-local $ref \"{ref_str}\": only same-document references starting with \"#\" are allowed"
                        ));
                    }
                    continue;
                }
                reject_non_local_refs(val)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_non_local_refs(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Go `supportedDraft`: mirrors the `$schema` values the validator accepts
/// (an empty one means draft 2020-12), so other drafts fail at load time
/// rather than on every validate call.
fn supported_draft(uri: &str) -> bool {
    matches!(
        uri,
        "" | "http://json-schema.org/draft-07/schema#"
            | "https://json-schema.org/draft-07/schema#"
            | "https://json-schema.org/draft/2020-12/schema"
    )
}

/// Go `OutputTool`: bundles the structured-output configuration with its
/// compiled schema so validation and the tool definition stay in sync.
#[derive(Debug)]
pub struct OutputTool {
    cfg: StructuredOutput,
    schema: jsonschema::Validator,
}

impl OutputTool {
    /// Go `New`: compiles `cfg.schema` and returns the ready-to-expose tool.
    /// It fails when the configured schema is not a valid JSON Schema or
    /// references anything outside the document, so callers can surface the
    /// problem at load time instead of on the first model turn. Go takes a
    /// `*latest.StructuredOutput` and rejects nil; the port takes an
    /// [`Option`] to keep that test row.
    pub fn new(cfg: Option<&StructuredOutput>) -> Result<Self, String> {
        let Some(cfg) = cfg else {
            return Err("structured output configuration is required".into());
        };
        // Go marshals then decodes `cfg.Schema`; the port converts directly
        // (infallible for `BTreeMap<String, Value>`).
        let decoded =
            serde_json::to_value(&cfg.schema).map_err(|e| format!("marshaling schema: {e}"))?;
        // Screen references on the decoded form — exactly what the
        // validator will see.
        reject_non_local_refs(&decoded).map_err(|e| format!("invalid schema: {e}"))?;
        // Go's typed unmarshal rejects a non-string `$schema`; screen it
        // before the draft check reads it as a string.
        if decoded.get("$schema").is_some_and(|v| !v.is_string()) {
            return Err(format!(
                "invalid schema: $schema must be a string, got {}",
                decoded["$schema"]
            ));
        }
        let draft_uri = decoded.get("$schema").and_then(Value::as_str).unwrap_or("");
        if !supported_draft(draft_uri) {
            return Err(format!(
                "invalid schema: unsupported $schema \"{draft_uri}\": only draft-07 and draft 2020-12 are supported"
            ));
        }
        // Go's typed unmarshal + `Resolve(nil)` collapse into one compile
        // step here; the crate autodetects the draft from `$schema`
        // (default 2020-12, same as Go's empty-means-2020-12).
        let schema = jsonschema::options()
            .build(&decoded)
            .map_err(|e| format!("compiling schema: {e}"))?;
        Ok(Self {
            cfg: cfg.clone(),
            schema,
        })
    }

    /// Go `(*OutputTool).Definition`: the tool definition offered to the
    /// model. Parameters are exactly the configured JSON schema. The
    /// handler owns an [`Arc`] of the tool because Go's `Handler` field
    /// closes over the receiver.
    pub fn definition(self: &Arc<Self>) -> Tool {
        let mut description = format!(
            "Deliver the final answer of this conversation as structured output ({}). \
The arguments must be a JSON object matching the tool's parameter schema. \
Call this tool alone, with no other tool calls in the same response; a valid call ends the turn.",
            self.cfg.name
        );
        if !self.cfg.description.is_empty() {
            description.push_str(" Expected content: ");
            description.push_str(&self.cfg.description);
        }
        Tool {
            name: TOOL_NAME.into(),
            category: CATEGORY.into(),
            description,
            parameters: serde_json::to_value(&self.cfg.schema).unwrap_or(Value::Null),
            handler: Some(Arc::new(OutputToolHandler {
                tool: Arc::clone(self),
            })),
            annotations: ToolAnnotations {
                read_only_hint: Some(true),
                title: "Structured Output".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Go `(*OutputTool).Validate`: checks `raw_json` against the configured
    /// schema and returns its compacted, canonical form. The returned error
    /// is model-facing: it details what failed so the model can correct
    /// itself on the next attempt.
    pub fn validate(&self, raw_json: &str) -> Result<String, String> {
        let raw_json = if raw_json.trim().is_empty() {
            "{}"
        } else {
            raw_json
        };
        // Go `json.Compact` + `json.Unmarshal`: the port compacts by
        // parsing (preserve_order keeps key order) and re-serialising.
        let instance: Value = serde_json::from_str(raw_json)
            .map_err(|e| format!("arguments are not valid JSON: {e}"))?;
        let compacted = serde_json::to_string(&instance)
            .map_err(|e| format!("arguments are not valid JSON: {e}"))?;
        // Go's validator error names the failing property; the crate's
        // Display omits the path, so prefix the instance location.
        if let Err(e) = self.schema.validate(&instance) {
            let path = e.instance_path.to_string();
            let detail = if path.is_empty() {
                e.to_string()
            } else {
                format!("{path}: {e}")
            };
            return Err(format!(
                "arguments do not match the \"{}\" schema: {detail}",
                self.cfg.name
            ));
        }
        Ok(compacted)
    }
}

/// Go `(*OutputTool).handle`: the pure tool handler — validates the call
/// arguments and returns either the canonical JSON as a success result or a
/// detailed error result the model can act on. Terminality is the runtime's
/// call.
struct OutputToolHandler {
    tool: Arc<OutputTool>,
}

#[async_trait]
impl ToolHandler for OutputToolHandler {
    async fn call(
        &self,
        _ctx: &Context,
        call: &ToolCall,
        _rt: &dyn ToolRuntime,
    ) -> ruagent_core::Result<ToolCallResult> {
        match self.tool.validate(&call.function.arguments) {
            Ok(out) => Ok(ToolCallResult::success(out)),
            Err(e) => Ok(ToolCallResult::error(format!(
                "Structured output rejected: {e}. Fix the arguments and call {TOOL_NAME} again."
            ))),
        }
    }
}

#[cfg(test)]
#[path = "structuredoutput_tests.rs"]
mod structuredoutput_tests;
