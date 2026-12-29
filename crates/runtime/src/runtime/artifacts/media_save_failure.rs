//! Port of docker-agent `pkg/runtime/artifacts/media_save_failure.go`.
//!
//! Deviation: Go classifies with `errors.Is` over the wrapped chain; Rust
//! walks `anyhow::Error::chain` and downcasts each cause (`io::Error`,
//! `workspacemedia::Error`), matching the working-dir sentinel by message
//! like `session::is_working_dir_unavailable`.

use std::io;

use ruagent_platform::workspacemedia;

use crate::session::ERR_WORKING_DIR_UNAVAILABLE;

/// Go `RetryWithDebugAdvice`: the user-facing fallback for a save failure
/// with no safe classified reason.
pub const RETRY_WITH_DEBUG_ADVICE: &str = "Enable --debug and retry to capture technical details.";

/// Go `syscall.EROFS` (30 on Linux and macOS).
#[cfg(unix)]
const EROFS: i32 = 30;

/// Go `SaveFailureReason`: maps a save failure to a fixed, user-safe
/// sentence. Every return value is a constant: nothing from `err` (which may
/// embed the absolute workspace root, a requested path, a session ID, or raw
/// OS error text) ever reaches the warning.
pub fn save_failure_reason(err: &anyhow::Error) -> &'static str {
    let media = || {
        err.chain()
            .filter_map(|c| c.downcast_ref::<workspacemedia::Error>())
    };
    let io_errs = || err.chain().filter_map(|c| c.downcast_ref::<io::Error>());

    if err
        .chain()
        .any(|c| c.to_string().contains(ERR_WORKING_DIR_UNAVAILABLE))
    {
        return "No session workspace is available to save into.";
    }
    if media().any(|e| e.is_name_exhausted()) {
        return "Every candidate filename is already taken.";
    }
    if media().any(|e| e.is_path_escape()) {
        return "The requested save path was refused.";
    }
    if io_errs().any(|e| e.kind() == io::ErrorKind::PermissionDenied || is_erofs(e)) {
        return "The save location is not writable.";
    }
    if io_errs().any(|e| e.kind() == io::ErrorKind::NotFound) {
        return "The save location no longer exists.";
    }
    RETRY_WITH_DEBUG_ADVICE
}

#[cfg(unix)]
fn is_erofs(e: &io::Error) -> bool {
    e.raw_os_error() == Some(EROFS)
}

#[cfg(not(unix))]
fn is_erofs(_: &io::Error) -> bool {
    false
}
