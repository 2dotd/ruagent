//! Port of `validateResumeWorkingDir` from docker-agent `pkg/acp/resume.go`
//! (lines 14-39): the workspace guard a resume request is checked against
//! the session's saved working directory.
//!
//! The rest of `resume.go` (`reconnectRegisteredSession`, `reserveReconnect`,
//! `discardClientMCP`) needs the unported Agent/session layer and stays
//! pending.
//!
//! Deviations:
//! - Go wraps `*fs.PathError` into the "unavailable" messages, so its error
//!   text reads `session working directory is unavailable: stat <path>: no
//!   such file or directory`; Rust appends the `io::Error` Display instead
//!   (`...: No such file or directory (os error 2)`). The message prefixes
//!   are identical, the OS-error suffixes differ.
//! - `os.SameFile` compares device + inode of the two stat results on unix;
//!   on other platforms (where Go compares volume serial + file index) the
//!   port falls back to `canonicalize` equality.

use std::fs::{self, Metadata};

/// Go `validateResumeWorkingDir` (resume.go:14-39).
pub fn validate_resume_working_dir(saved: &str, requested: &str) -> Result<(), String> {
    if saved.is_empty() {
        if !requested.is_empty() {
            return Err(
                "session has no saved working directory; create a new session to select a workspace"
                    .to_string(),
            );
        }
        return Ok(());
    }
    let saved_info = fs::metadata(saved)
        .map_err(|err| format!("session working directory is unavailable: {err}"))?;
    if !saved_info.is_dir() {
        return Err("session working directory must be a directory".to_string());
    }
    if requested.is_empty() {
        return Ok(());
    }
    let requested_info = fs::metadata(requested)
        .map_err(|err| format!("requested working directory is unavailable: {err}"))?;
    #[cfg(unix)]
    let matched = same_file(&saved_info, &requested_info);
    #[cfg(not(unix))]
    let matched = same_file(saved, requested);
    if !requested_info.is_dir() || !matched {
        return Err(
            "resume working directory must match the session's working directory".to_string(),
        );
    }
    Ok(())
}

/// Go `os.SameFile(savedInfo, requestedInfo)` — unix compares the (device,
/// inode) pair of the two stat results.
#[cfg(unix)]
fn same_file(saved: &Metadata, requested: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    saved.dev() == requested.dev() && saved.ino() == requested.ino()
}

/// Go `os.SameFile` fallback — canonicalized path equality (module docs:
/// Go's volume-serial + file-index comparison is the only native check on
/// those platforms; canonicalize is the portable identity stand-in).
#[cfg(not(unix))]
fn same_file(saved: &str, requested: &str) -> bool {
    match (fs::canonicalize(saved), fs::canonicalize(requested)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
#[path = "resume_tests.rs"]
mod resume_tests;
