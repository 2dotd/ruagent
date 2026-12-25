//! Crate error: Go `fmt.Errorf("...: %w", err)` chains flattened into one
//! message, with the sentinel identity (`context.Canceled`,
//! `os.ErrNotExist`) kept as a kind so callers can still match on it.

use std::fmt;
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Other,
    /// Go `errors.Is(err, context.Canceled)`.
    Canceled,
    /// Go `errors.Is(err, os.ErrNotExist)`.
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    msg: String,
    kind: ErrorKind,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn msg(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            kind: ErrorKind::Other,
        }
    }

    pub fn canceled() -> Self {
        Self {
            msg: "context canceled".into(),
            kind: ErrorKind::Canceled,
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self {
            msg: msg.into(),
            kind: ErrorKind::NotFound,
        }
    }

    /// Go `fmt.Errorf("<prefix>: %w", err)`.
    pub fn wrap(self, prefix: impl fmt::Display) -> Self {
        Self {
            msg: format!("{prefix}: {}", self.msg),
            kind: self.kind,
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn is_canceled(&self) -> bool {
        self.kind == ErrorKind::Canceled
    }

    pub fn is_not_found(&self) -> bool {
        self.kind == ErrorKind::NotFound
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        let kind = if e.kind() == io::ErrorKind::NotFound {
            ErrorKind::NotFound
        } else {
            ErrorKind::Other
        };
        Self {
            msg: e.to_string(),
            kind,
        }
    }
}

impl From<ruagent_configload::Error> for Error {
    fn from(e: ruagent_configload::Error) -> Self {
        Self::msg(e.to_string())
    }
}

/// Wraps an io error with a Go-style prefix, keeping its kind.
pub(crate) fn io_wrap(prefix: impl fmt::Display) -> impl FnOnce(io::Error) -> Error {
    move |e| Error::from(e).wrap(prefix)
}
