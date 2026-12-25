//! Port of `gemini/classify.go`: bounded keyword classification of Gemini's
//! HTTP 400 request rejections.

use std::fmt;

/// Go `RequestRejectionCategory`: classifies fixed field-name keywords and
/// general unsupported-feature phrases in the provider message. It does not
/// inspect local request content or the raw response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestRejectionCategory {
    /// The request didn't declare a response modality (e.g. IMAGE) that the
    /// model needed for this reply.
    MissingResponseModalities,
    /// The combination of custom function tools and/or built-in tools
    /// (Search, Maps, Code Execution) enabled for the request isn't
    /// supported together.
    IncompatibleFunctionOrBuiltinTools,
    /// The tool choice or function-calling configuration isn't supported for
    /// this request or model.
    IncompatibleToolConfig,
    /// A structured-output option (response format/schema) conflicts with
    /// another request option.
    StructuredOutputConflict,
    /// The request used a feature (e.g. thinking configuration) the target
    /// model or API surface doesn't support at all.
    ModelOrAPICapabilityMismatch,
    /// Any other provider rejection, including ones with no message to
    /// classify against (Gemini sometimes returns a 400 with an empty body).
    Other,
}

impl RequestRejectionCategory {
    /// Go `RejectionOther`, the zero value returned when nothing matches.
    pub const OTHER: Self = Self::Other;

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::MissingResponseModalities => "missing_response_modalities",
            Self::IncompatibleFunctionOrBuiltinTools => "incompatible_function_or_builtin_tools",
            Self::IncompatibleToolConfig => "incompatible_tool_config",
            Self::StructuredOutputConflict => "structured_output_conflict",
            Self::ModelOrAPICapabilityMismatch => "model_or_api_capability_mismatch",
            Self::Other => "other_provider_rejection",
        }
    }
}

impl fmt::Display for RequestRejectionCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Go `rejectionKeywords`: maps each category to lowercase substrings of
/// Gemini's own documented request field/parameter names that indicate it.
/// Checked top-to-bottom; the first match wins.
const REJECTION_KEYWORDS: &[(RequestRejectionCategory, &[&str])] = &[
    (
        RequestRejectionCategory::MissingResponseModalities,
        &["response_modalities", "responsemodalities"],
    ),
    (
        RequestRejectionCategory::StructuredOutputConflict,
        &[
            "response_format",
            "response_schema",
            "response_json_schema",
            "response_mime_type",
            "responseschema",
            "responsejsonschema",
            "responsemimetype",
        ],
    ),
    (
        RequestRejectionCategory::IncompatibleToolConfig,
        &[
            "tool_choice",
            "stream_function_call_arguments",
            "tool_config",
            "toolconfig",
            "function_calling_config",
            "functioncallingconfig",
        ],
    ),
    (
        RequestRejectionCategory::IncompatibleFunctionOrBuiltinTools,
        &[
            "function_declarations",
            "functiondeclarations",
            "google_search",
            "google_maps",
            "code_execution",
            "url_context",
            "urlcontext",
            "built-in tool",
            "builtin tool",
        ],
    ),
    (
        RequestRejectionCategory::ModelOrAPICapabilityMismatch,
        &[
            "thinking_level",
            "thinking_summaries",
            "thinking_config",
            "thinkingconfig",
            "not supported for",
            "not supported by",
            "does not support",
            "is not enabled for",
        ],
    ),
];

/// Go `classifyByMessage`: returns the category matching a bounded set of
/// known Gemini field/parameter keywords found in `message`, and `true` when
/// a match was found. Returns `(Other, false)` when `message` is empty or
/// matches nothing — a common shape for Gemini 400s with no JSON body.
pub fn classify_by_message(message: &str) -> (RequestRejectionCategory, bool) {
    if message.is_empty() {
        return (RequestRejectionCategory::OTHER, false);
    }
    let lower = message.to_lowercase();
    for (category, keywords) in REJECTION_KEYWORDS {
        for kw in *keywords {
            if lower.contains(kw) {
                return (*category, true);
            }
        }
    }
    (RequestRejectionCategory::OTHER, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestURLContextRejection` (url_context_test.go): both url_context
    /// rejection phrasings classify as IncompatibleFunctionOrBuiltinTools.
    #[test]
    fn url_context_rejection() {
        for message in ["url_context is not supported", "Unsupported urlContext tool"] {
            let (category, matched) = classify_by_message(message);
            assert!(matched, "{message}");
            assert_eq!(
                category,
                RequestRejectionCategory::IncompatibleFunctionOrBuiltinTools,
                "{message}"
            );
        }
    }
}
