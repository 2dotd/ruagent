//! Port of docker-agent `pkg/plans/errors.go`: the typed failures of the
//! plans service. Messages match Go.

use ruagent_core::Error as CoreError;

use super::Scope;

/// The typed errors of Go `errors.go`. Go's separate error types
/// (`NotFoundError`, `ValidationError`, `CorruptError`, `StorageError`,
/// `ConflictError`) are one enum here; `errors.As` becomes a match.
#[derive(Debug, thiserror::Error)]
pub enum PlansError {
    /// Go `NotFoundError`.
    #[error("{scope} plan {name:?} not found")]
    NotFound { scope: Scope, name: String },
    /// Go `ValidationError`: invalid caller input.
    #[error("{0}")]
    Validation(String),
    /// Go `CorruptError`: the plan exists but cannot be read or decoded.
    #[error("{scope} plan {name:?}: {err}")]
    Corrupt {
        scope: Scope,
        name: String,
        /// Go `Unwrap`.
        #[source]
        err: CoreError,
    },
    /// Go `StorageError`: a backend failure that is neither missing nor
    /// corrupt.
    #[error("{scope} plan storage failure during {op}: {err}")]
    Storage {
        scope: Scope,
        op: String,
        /// Go `Unwrap`.
        #[source]
        err: CoreError,
    },
    /// Go `ConflictError`: expected 0 identifies a failed create.
    #[error("{}", conflict_message(.name, *.expected, *.current))]
    Conflict {
        name: String,
        expected: i64,
        current: i64,
    },
}

fn conflict_message(name: &str, expected: i64, current: i64) -> String {
    // A create (expected version 0) cannot be forced or retried against a
    // newer version; the way out is a different name or an update.
    if expected == 0 {
        return format!(
            "plan {name:?} already exists (current version {current}); pick a different name, or update the existing plan"
        );
    }
    format!(
        "version conflict on plan {name:?}: expected version {expected} does not match current version {current}; re-read the plan and retry, or force to overwrite"
    )
}

pub type Result<T> = std::result::Result<T, PlansError>;
