//! Port of docker-agent `pkg/runtime/artifacts`: materializes generated
//! media into the owning session's workspace and resolves the persisted
//! references back through the generated-media manifest.

mod display;
mod escape;
mod generated_media_prompt_filename;
mod materialize;
pub mod media_markers;
mod media_save_failure;
mod resolve;

pub use display::{sanitize_mime_type, FALLBACK_DISPLAY_NAME, FALLBACK_MIME_TYPE, MAX_WARNING_BYTES};
pub use generated_media_prompt_filename::{
    apply_user_prompt_requested_path, extract_explicit_output_filename,
};
pub use materialize::{NowFn, Service, WriteFn};
pub use media_save_failure::{save_failure_reason, RETRY_WITH_DEBUG_ADVICE};
pub use resolve::{
    GeneratedFileRef, GeneratedFileUnavailable, ResolvedGeneratedFile,
    ERR_GENERATED_FILE_UNAVAILABLE,
};

#[cfg(test)]
mod failure_test;
#[cfg(test)]
mod filename_test;
#[cfg(test)]
mod resolve_test;
