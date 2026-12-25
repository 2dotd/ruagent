//! Port of `gemini/image_output_instruction.go`.

/// Go `imageOutputMediaFileInstruction`: appended to the system instruction of
/// image-output chat requests (see [`super::image_output_guard::wants_image_output`])
/// so generated images arrive with a machine-readable filename: the runtime
/// strips these exact marker lines from the reply and uses the paths to name
/// the materialized workspace files. The single-image steering keeps one
/// request yielding one predictably named file; every blob the model actually
/// returns is still persisted.
pub const IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION: &str = r#"When you generate images, name each one with a marker line, placed alone on its own line, in this exact format:
[media-file: relative/path.ext]
Rules:
- Emit exactly one marker line per generated image, in the same order as the images.
- If the user asked for a specific file name or path, echo it in the marker exactly as requested.
- Otherwise choose a short, meaningful, kebab-case file name.
- Generate a single image unless the user explicitly asks for multiple images or variations.
- Never emit a marker line for an image you did not generate."#;

/// Go `appendImageOutputMediaFileInstruction`: appends the marker-protocol
/// instruction to a system instruction, preserving what is already there.
pub fn append_image_output_media_file_instruction(
    system_instruction: Option<&str>,
) -> String {
    match system_instruction {
        None | Some("") => IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION.to_owned(),
        Some(existing) => format!("{existing}\n\n{IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_gets_instruction_only() {
        assert_eq!(
            append_image_output_media_file_instruction(None),
            IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION
        );
        assert_eq!(
            append_image_output_media_file_instruction(Some("")),
            IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION
        );
    }

    #[test]
    fn preserves_existing() {
        // Go asserts the exact concatenation for a non-empty instruction.
        assert_eq!(
            append_image_output_media_file_instruction(Some("Be terse.")),
            format!("Be terse.\n\n{IMAGE_OUTPUT_MEDIA_FILE_INSTRUCTION}")
        );
    }
}
