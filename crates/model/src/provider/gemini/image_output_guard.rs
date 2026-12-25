//! Port of `gemini/image_output_guard.go`: a fixed, safe request-feature
//! class rejected by the image-output request guard.

use ruagent_platform::modelinfo::ToolCallSupport;

/// Go `imageOutputIncompatibility`: names a fixed, safe request-feature class
/// rejected by the image-output request guard. Values are display-safe:
/// never provider text, tool names, schema contents, or prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOutputIncompatibility {
    Tools,
    StructuredOutput,
}

impl ImageOutputIncompatibility {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::StructuredOutput => "structured output",
        }
    }
}

/// Go `ImageOutputRequestIncompatibleError`: returned before any provider
/// dispatch when a request to an image-output-capable model
/// (output_capabilities.image: true) combines custom function tools (with
/// streamed arguments) or structured output. Gemini server-side built-in
/// tools remain allowed. Title generation and compaction are always text-only
/// and bypass this guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageOutputRequestIncompatibleError {
    /// Always non-empty. Its values are the fixed enum above — never
    /// provider text, tool names/schemas, or prompt content.
    pub incompatibilities: Vec<ImageOutputIncompatibility>,
    pub tool_call_support: ToolCallSupport,
}

impl std::fmt::Display for ImageOutputRequestIncompatibleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.incompatibilities.len() == 1
            && self.incompatibilities[0] == ImageOutputIncompatibility::Tools
        {
            match self.tool_call_support {
                ToolCallSupport::Unsupported => {
                    return write!(
                        f,
                        "this model does not support tool calls; use a tool-capable model or remove tools from the request"
                    );
                }
                ToolCallSupport::Supported => {
                    return write!(
                        f,
                        "this model supports tool calls, but not while image output is enabled; use a separate model or request for that combination"
                    );
                }
                _ => {}
            }
        }

        let names: Vec<&str> = self
            .incompatibilities
            .iter()
            .map(|c| c.as_str())
            .collect();
        write!(
            f,
            "image output is enabled for this model (by output_capabilities.image or models.dev) and is incompatible with {} in the same request; use a separate model or request for that combination",
            names.join(", ")
        )
    }
}

impl std::error::Error for ImageOutputRequestIncompatibleError {}

/// Go `wantsImageOutput`: reports whether this chat request should ask Gemini
/// for text and image output. Title generation, compaction and text-only side
/// requests never do.
pub fn wants_image_output(
    image_output_enabled: bool,
    generating_title: bool,
    compacting: bool,
    text_only: bool,
) -> bool {
    image_output_enabled && !generating_title && !compacting && !text_only
}

/// Go `checkImageOutputRequestCompatibility`: rejects, before any provider
/// dispatch, an incompatible request when image output is enabled by
/// configuration or the models.dev catalogue. `tool_call_support` is only
/// needed for the single-incompatibility tools case; pass
/// [`ToolCallSupport::Unknown`] otherwise.
pub fn check_image_output_request_compatibility(
    image_output_enabled: bool,
    generating_title: bool,
    compacting: bool,
    text_only: bool,
    has_function_tools: bool,
    structured_output: bool,
    tool_call_support: ToolCallSupport,
) -> Result<(), ImageOutputRequestIncompatibleError> {
    if !wants_image_output(image_output_enabled, generating_title, compacting, text_only) {
        return Ok(());
    }

    let mut incompatibilities = Vec::new();
    if has_function_tools {
        incompatibilities.push(ImageOutputIncompatibility::Tools);
    }
    if structured_output {
        incompatibilities.push(ImageOutputIncompatibility::StructuredOutput);
    }
    if incompatibilities.is_empty() {
        return Ok(());
    }
    Err(ImageOutputRequestIncompatibleError {
        incompatibilities,
        tool_call_support,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_only_unsupported_message() {
        let e = ImageOutputRequestIncompatibleError {
            incompatibilities: vec![ImageOutputIncompatibility::Tools],
            tool_call_support: ToolCallSupport::Unsupported,
        };
        assert_eq!(
            e.to_string(),
            "this model does not support tool calls; use a tool-capable model or remove tools from the request"
        );
    }

    #[test]
    fn tools_only_supported_message() {
        let e = ImageOutputRequestIncompatibleError {
            incompatibilities: vec![ImageOutputIncompatibility::Tools],
            tool_call_support: ToolCallSupport::Supported,
        };
        assert_eq!(
            e.to_string(),
            "this model supports tool calls, but not while image output is enabled; use a separate model or request for that combination"
        );
    }

    #[test]
    fn combined_message() {
        let e = ImageOutputRequestIncompatibleError {
            incompatibilities: vec![
                ImageOutputIncompatibility::Tools,
                ImageOutputIncompatibility::StructuredOutput,
            ],
            tool_call_support: ToolCallSupport::Unknown,
        };
        assert!(e.to_string().contains("tools, structured output"));
    }

    #[test]
    fn bypass_for_side_requests() {
        // Title generation bypasses the guard.
        assert!(check_image_output_request_compatibility(
            true,  // image_output_enabled
            true,  // generating_title
            false, // compacting
            false, // text_only
            true,  // has_function_tools
            false, // structured_output
            ToolCallSupport::Unknown,
        )
        .is_ok());
    }

    #[test]
    fn rejects_tools_with_image_output() {
        let err = check_image_output_request_compatibility(
            true,  // image_output_enabled
            false, // generating_title
            false, // compacting
            false, // text_only
            true,  // has_function_tools
            false, // structured_output
            ToolCallSupport::Supported,
        )
        .unwrap_err();
        assert_eq!(err.incompatibilities, vec![ImageOutputIncompatibility::Tools]);
    }

    #[test]
    fn allows_without_image_output() {
        assert!(check_image_output_request_compatibility(
            false, // image_output_enabled
            false, // generating_title
            false, // compacting
            false, // text_only
            true,  // has_function_tools
            true,  // structured_output
            ToolCallSupport::Unknown,
        )
        .is_ok());
    }

    /// Go `TestWantsImageOutput` (image_output_formats_test.go, 5 rows):
    /// only an enabled, non-side request wants image output. Go drives it
    /// through `client.wantsImageOutput(enabled)` with options; the Rust
    /// bare fn takes the resolved flags.
    #[test]
    fn wants_image_output_rows() {
        for (name, enabled, generating_title, compacting, text_only, want) in [
            ("enabled", true, false, false, false, true),
            ("disabled", false, false, false, false, false),
            ("generating title", true, true, false, false, false),
            ("compacting", true, false, true, false, false),
            ("text only", true, false, false, true, false),
        ] {
            assert_eq!(
                wants_image_output(enabled, generating_title, compacting, text_only),
                want,
                "{name}"
            );
        }
    }

    // ---- image_output_guard_test.go leaf parity --------------------------
    //
    // Go drives the guard through `client.checkImageOutputRequestCompatibility`
    // (options + catalogue resolution on the client); the Rust guard takes
    // the resolved booleans directly. Deferred Go rows:
    // TestCheckImageOutputRequestCompatibility_ToolCallSupport (catalogue
    // resolution is client-side) and the two
    // TestCreateChatCompletionStream_ImageOutputGuard_* integration tests.

    /// Go `TestCheckImageOutputRequestCompatibility_GateConditions`
    /// (10 rows): the guard rejects only when image output is enabled and
    /// an ordinary outgoing request carries custom function tools or
    /// structured output; side requests and server-side built-ins pass.
    /// Go's `apiSurface` column is decorative — every supported surface
    /// rejects identically, and the Rust guard takes no surface.
    #[test]
    fn check_image_output_request_compatibility_gate_conditions() {
        for (
            name,
            image_output_enabled,
            generating_title,
            compacting,
            has_function_tools,
            structured_output,
            want_reject,
        ) in [
            (
                "gateway declared true, no extras: allowed",
                true, false, false, false, false,
                Vec::new(),
            ),
            (
                "title generation bypasses custom tools",
                true, true, false, true, false,
                Vec::new(),
            ),
            (
                "compaction bypasses structured output",
                true, false, true, false, true,
                Vec::new(),
            ),
            (
                "gateway declared false: never rejects even with tools",
                false, false, false, true, false,
                Vec::new(),
            ),
            (
                "gateway undeclared: never rejects even with tools",
                false, false, false, true, false,
                Vec::new(),
            ),
            (
                "direct Gemini API declared true + tools: rejected",
                true, false, false, true, false,
                vec![ImageOutputIncompatibility::Tools],
            ),
            (
                "Vertex AI declared true + tools: rejected",
                true, false, false, true, false,
                vec![ImageOutputIncompatibility::Tools],
            ),
            (
                "gateway declared true + custom function tools: rejected",
                true, false, false, true, false,
                vec![ImageOutputIncompatibility::Tools],
            ),
            (
                "gateway declared true + structured output: rejected",
                true, false, false, false, true,
                vec![ImageOutputIncompatibility::StructuredOutput],
            ),
            (
                "gateway declared true + tools and structured output: both reported",
                true, false, false, true, true,
                vec![
                    ImageOutputIncompatibility::Tools,
                    ImageOutputIncompatibility::StructuredOutput,
                ],
            ),
        ] {
            let result = check_image_output_request_compatibility(
                image_output_enabled,
                generating_title,
                compacting,
                false, // text_only
                has_function_tools,
                structured_output,
                ToolCallSupport::Unknown,
            );
            if want_reject.is_empty() {
                assert!(result.is_ok(), "{name}");
                continue;
            }
            let err = result.expect_err(name);
            assert_eq!(err.incompatibilities, want_reject, "{name}");
        }
    }

    /// Go `TestImageOutputRequestIncompatibleError_ToolMessages` (4 rows):
    /// the single-tools message varies with the model's tool-call support;
    /// structured output ignores it.
    #[test]
    fn image_output_request_incompatible_error_tool_messages() {
        for (name, incompatibilities, tool_call_support, want) in [
            (
                "model does not support tools",
                vec![ImageOutputIncompatibility::Tools],
                ToolCallSupport::Unsupported,
                "this model does not support tool calls; use a tool-capable model or remove tools from the request",
            ),
            (
                "tool-capable image model",
                vec![ImageOutputIncompatibility::Tools],
                ToolCallSupport::Supported,
                "this model supports tool calls, but not while image output is enabled; use a separate model or request for that combination",
            ),
            (
                "unknown support keeps conservative message",
                vec![ImageOutputIncompatibility::Tools],
                ToolCallSupport::Unknown,
                "image output is enabled for this model (by output_capabilities.image or models.dev) and is incompatible with tools in the same request; use a separate model or request for that combination",
            ),
            (
                "structured output ignores tool support",
                vec![ImageOutputIncompatibility::StructuredOutput],
                ToolCallSupport::Unsupported,
                "image output is enabled for this model (by output_capabilities.image or models.dev) and is incompatible with structured output in the same request; use a separate model or request for that combination",
            ),
        ] {
            let e = ImageOutputRequestIncompatibleError {
                incompatibilities,
                tool_call_support,
            };
            assert_eq!(e.to_string(), want, "{name}");
        }
    }

    /// Go `TestImageOutputRequestIncompatibleError_MessageNamesCategoriesOnly`:
    /// the message names the fixed categories and their configuration
    /// sources — never provider text or request contents.
    #[test]
    fn message_names_categories_only() {
        let e = ImageOutputRequestIncompatibleError {
            incompatibilities: vec![
                ImageOutputIncompatibility::Tools,
                ImageOutputIncompatibility::StructuredOutput,
            ],
            tool_call_support: ToolCallSupport::Unknown,
        };
        let msg = e.to_string();
        assert!(msg.contains("output_capabilities.image"));
        assert!(msg.contains("models.dev"));
        assert!(!msg.contains("is configured for image output"));
        assert!(msg.contains("tools"));
        assert!(msg.contains("structured output"));
    }

    /// Go `TestImageOutputRequestIncompatibleError_RoutesThroughExistingErrorSeam`:
    /// the guard's error is a plain error — FormatError passes it through
    /// unchanged and ClassifyModelError must not mark it retryable.
    #[test]
    fn routes_through_existing_error_seam() {
        use ruagent_support::modelerrors::{self as modelerrors, BoxError};

        let e = ImageOutputRequestIncompatibleError {
            incompatibilities: vec![ImageOutputIncompatibility::Tools],
            tool_call_support: ToolCallSupport::Unknown,
        };

        let visible = modelerrors::format_error(&e);
        assert_eq!(e.to_string(), visible, "a plain incompatibility error must pass through FormatError unchanged");
        assert!(visible.contains("output_capabilities.image"));
        assert!(visible.contains("tools"));

        let (retryable, rate_limited, _) = modelerrors::classify_model_error(&e);
        assert!(!retryable, "a deterministic local rejection must not be retried");
        assert!(!rate_limited);

        // The error also survives the BoxError seam the client returns.
        let boxed: BoxError = Box::new(e);
        assert!(ruagent_support::modelerrors::find_in_chain::<
            ImageOutputRequestIncompatibleError,
        >(boxed.as_ref())
        .is_some());
    }
}
