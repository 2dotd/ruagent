//! Port of docker-agent `pkg/runtime/artifacts/failure_test.go`.

use std::io;

use ruagent_core::Error as CoreError;
use ruagent_platform::workspacemedia;

use super::*;
use crate::session::ERR_WORKING_DIR_UNAVAILABLE;

/// Every classified failure maps to its fixed sentence, anything
/// unclassified falls back to the retry-with-debug advice, and no fragment
/// of the underlying error ever survives into the returned reason.
#[test]
fn test_media_save_failure_reason() {
    const SECRET_ROOT: &str = "/Users/someone/secret-workspace";
    const SESSION_ID: &str = "sess-1234-secret";

    let cases: Vec<(&str, anyhow::Error, &str)> = vec![
        (
            "no workspace provenance",
            anyhow::Error::new(CoreError::Other(anyhow::anyhow!(
                "{ERR_WORKING_DIR_UNAVAILABLE}: session {SESSION_ID} has no workspace root and no parent"
            ))),
            "No session workspace is available to save into.",
        ),
        (
            "filename collision exhaustion",
            anyhow::Error::new(workspacemedia::Error::NameExhausted {
                path: format!("{SECRET_ROOT}/cat.png"),
                attempts: 10000,
            }),
            "Every candidate filename is already taken.",
        ),
        (
            "requested path refused",
            anyhow::Error::new(workspacemedia::Error::PathEscape {
                requested: SECRET_ROOT.into(),
                cause: "absolute path".into(),
            }),
            "The requested save path was refused.",
        ),
        (
            "permission denied",
            anyhow::Error::new(io::Error::from(io::ErrorKind::PermissionDenied))
                .context(format!("open {SECRET_ROOT}")),
            "The save location is not writable.",
        ),
        (
            "read-only filesystem",
            anyhow::Error::new(io::Error::from_raw_os_error(30)).context(format!("open {SECRET_ROOT}")),
            "The save location is not writable.",
        ),
        (
            "workspace root gone",
            anyhow::Error::new(io::Error::from(io::ErrorKind::NotFound))
                .context(format!("open {SECRET_ROOT}"))
                .context("open workspace root"),
            "The save location no longer exists.",
        ),
        (
            "unclassified error",
            anyhow::anyhow!("write {SECRET_ROOT}/tmp-1: device timeout for {SESSION_ID}"),
            RETRY_WITH_DEBUG_ADVICE,
        ),
    ];

    for (name, err, want) in cases {
        let got = save_failure_reason(&err);
        assert_eq!(want, got, "{name}");
        assert!(
            !got.contains(SECRET_ROOT),
            "{name}: the reason must never echo a path from the error"
        );
        assert!(
            !got.contains(SESSION_ID),
            "{name}: the reason must never echo a session ID from the error"
        );
        assert!(
            !got.contains(&format!("{err:#}")),
            "{name}: the reason must never echo the raw error text"
        );
    }
}
