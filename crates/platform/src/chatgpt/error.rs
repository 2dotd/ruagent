//! Error types for the ChatGPT auth port.
//!
//! Mirrors the Go sentinels (`ErrNotLoggedIn`, `ErrCredentialsChanged`,
//! `errCredentialsStorageUnavailable`, `errUnsupportedFileLock`,
//! `context.Canceled`) plus the `fmt.Errorf("...: %w", err)` wraps that keep
//! the cause chain walkable (Go `errors.Is`).

/// Port of the Go package error values; `Wrapped` reproduces
/// `fmt.Errorf("context: %w", sentinel)` chains.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// Go `ErrNotLoggedIn`: no ChatGPT account login is stored (or the
    /// stored access token expired with no refresh token available).
    #[error("not signed in with a ChatGPT account")]
    NotLoggedIn,

    /// Go `ErrCredentialsChanged`: the stored login changed during an
    /// authentication operation.
    #[error("stored ChatGPT credentials changed")]
    CredentialsChanged,

    /// Go `errCredentialsStorageUnavailable`: credential persistence is
    /// disabled for the current runtime (no path override under `cargo
    /// test`, or js/wasm where host storage is isolated).
    #[error("ChatGPT credential storage is unavailable in this environment")]
    CredentialsStorageUnavailable,

    /// Go `errUnsupportedFileLock`: the target has no cross-process OS file
    /// locking primitive, so shared credential store mutations fail closed.
    #[error("cross-process credential file locking is unsupported on this platform")]
    UnsupportedFileLock,

    /// Go `context.Canceled` (and timeouts modelled as cancellation): an
    /// operation observed cancellation of its `Context`.
    #[error("cancelled")]
    Cancelled,

    /// A message without a wrapped sentinel (`fmt.Errorf` with `%s` only).
    #[error("{0}")]
    Message(String),

    /// A `fmt.Errorf("...: %w", err)` wrap preserving the cause chain.
    #[error("{message}: {source}")]
    Wrapped {
        message: String,
        #[source]
        source: Box<Error>,
    },

    /// Go `errors.Join(errs...)`: reports every cause together; `errors.Is`
    /// walks each branch (used for the logout rollback path).
    #[error("{}", joined_display(.0))]
    Joined(Vec<Error>),
}

fn joined_display(errors: &[Error]) -> String {
    errors
        .iter()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

impl Error {
    /// `fmt.Errorf("%s: %w", message, source)` for a non-Error cause text.
    pub fn wrapped(message: impl Into<String>, source: Error) -> Self {
        Error::Wrapped {
            message: message.into(),
            source: Box::new(source),
        }
    }

    /// Go `errors.Join(errs...)`: nil (absent) errors are skipped by Go's
    /// Join, so callers pass only present causes.
    pub fn join(errors: Vec<Error>) -> Self {
        Error::Joined(errors)
    }

    /// Go `errors.Is` against a sentinel-style variant.
    pub fn is(&self, target: &Error) -> bool {
        contains(self, |e| {
            std::mem::discriminant(e) == std::mem::discriminant(target)
        })
    }
}

/// Walks the `Wrapped` source chain and `Joined` branches like Go's
/// `errors.Is` / `errors.As`.
pub fn contains(err: &Error, mut pred: impl FnMut(&Error) -> bool) -> bool {
    contains_dyn(err, &mut pred)
}

/// Iterative chain walk (no recursion, no `dyn Error` downcast): every
/// `Wrapped` source and `Joined` branch is visited depth-first, mirroring
/// how Go's `errors.Is` unwinds `%w` wraps and `errors.Join`.
fn contains_dyn(err: &Error, pred: &mut dyn FnMut(&Error) -> bool) -> bool {
    if pred(err) {
        return true;
    }
    let mut stack: Vec<&Error> = Vec::new();
    push_children(err, &mut stack);
    while let Some(next) = stack.pop() {
        if pred(next) {
            return true;
        }
        push_children(next, &mut stack);
    }
    false
}

fn push_children<'a>(err: &'a Error, stack: &mut Vec<&'a Error>) {
    match err {
        Error::Wrapped { source, .. } => stack.push(source),
        Error::Joined(errors) => stack.extend(errors.iter()),
        _ => {}
    }
}

/// Convenience: Go `errors.Is(err, ErrNotLoggedIn)`.
pub fn is_not_logged_in(err: &Error) -> bool {
    contains(err, |e| matches!(e, Error::NotLoggedIn))
}

/// Convenience: Go `errors.Is(err, ErrCredentialsChanged)`.
pub fn is_credentials_changed(err: &Error) -> bool {
    contains(err, |e| matches!(e, Error::CredentialsChanged))
}

/// Convenience: Go `errors.Is(err, context.Canceled)`.
pub fn is_cancelled(err: &Error) -> bool {
    contains(err, |e| matches!(e, Error::Cancelled))
}

/// Go `fmt.Errorf("...: %w", ioErr)` where the cause is a plain `io::Error`.
pub(crate) fn wrap_io(message: impl Into<String>, err: std::io::Error) -> Error {
    Error::wrapped(message, Error::Message(err.to_string()))
}

/// Keeps `StdError` object safety for `Box<dyn Error>` conversions used by
/// test helpers.
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Message(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_chain_is_walkable() {
        let err = Error::wrapped(
            "the stored ChatGPT access token expired and no refresh token is available",
            Error::NotLoggedIn,
        );
        assert!(is_not_logged_in(&err));
        assert!(err.to_string().contains("no refresh token"));
        assert!(!is_cancelled(&err));
    }

    #[test]
    fn message_variant_formats() {
        let err = Error::Message("HTTP 400: invalid_grant".into());
        assert_eq!(err.to_string(), "HTTP 400: invalid_grant");
    }

    #[test]
    fn joined_chain_is_walkable() {
        // Go errors.Join(ErrCredentialsChanged-ish chain, ctx.Err()):
        // errors.Is walks every branch.
        let err = Error::join(vec![
            Error::wrapped("failed to remove ChatGPT credentials", Error::NotLoggedIn),
            Error::Cancelled,
        ]);
        assert!(is_not_logged_in(&err));
        assert!(is_cancelled(&err));
        assert!(!is_credentials_changed(&err));
    }
}
