//! Errors for `toolinstall`. Go wraps with `fmt.Errorf("...: %w")` and tests
//! check sentinels with `errors.Is`; [`Error::is`] walks the same chain.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    /// Go `errExtractTooLarge`.
    ExtractTooLarge,
    /// Go `errPathTraversal`; payload is the detail after the sentinel text.
    PathTraversal(String),
    Msg(String),
    Io(std::io::Error),
    Context(String, Box<Error>),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Sentinel kinds usable with [`Error::is`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentinel {
    ExtractTooLarge,
    PathTraversal,
}

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }

    pub fn context(self, msg: impl Into<String>) -> Self {
        Error::Context(msg.into(), Box::new(self))
    }

    pub fn is(&self, s: Sentinel) -> bool {
        match (self, s) {
            (Error::ExtractTooLarge, Sentinel::ExtractTooLarge) => true,
            (Error::PathTraversal(_), Sentinel::PathTraversal) => true,
            (Error::Context(_, inner), _) => inner.is(s),
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ExtractTooLarge => f.write_str("archive exceeds extraction size limit"),
            Error::PathTraversal(d) => write!(f, "archive entry attempts path traversal: {d}"),
            Error::Msg(m) => f.write_str(m),
            Error::Io(e) => write!(f, "{e}"),
            Error::Context(m, inner) => write!(f, "{m}: {inner}"),
        }
    }
}

/// Go shares one error value across every singleflight waiter
/// (resolver.rs), so `Error` must be cloneable. Deviation: `io::Error` is
/// not `Clone`; cloning an `Io` error degrades to its message text.
impl Clone for Error {
    fn clone(&self) -> Self {
        match self {
            Error::ExtractTooLarge => Error::ExtractTooLarge,
            Error::PathTraversal(d) => Error::PathTraversal(d.clone()),
            Error::Msg(m) => Error::Msg(m.clone()),
            Error::Io(e) => Error::Msg(e.to_string()),
            Error::Context(m, inner) => Error::Context(m.clone(), inner.clone()),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        Error::msg(e.to_string())
    }
}

pub(crate) trait ResultExt<T> {
    fn ctx(self, msg: impl FnOnce() -> String) -> Result<T>;
}

impl<T, E: Into<Error>> ResultExt<T> for std::result::Result<T, E> {
    fn ctx(self, msg: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|e| e.into().context(msg()))
    }
}
