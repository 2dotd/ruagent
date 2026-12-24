//! Crate error type. Go returns plain `error` values whose text tests assert on,
//! so most failures are carried as a message that `Display`s verbatim.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Any Go `errors.New` / `fmt.Errorf` failure; text is kept identical.
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Self {
        Error::Message(m.into())
    }

    /// Go `fmt.Errorf("<prefix>: %w", err)`.
    pub fn wrap(self, prefix: impl std::fmt::Display) -> Self {
        Error::Message(format!("{prefix}: {self}"))
    }
}

impl From<Error> for ruagent_core::Error {
    fn from(e: Error) -> Self {
        ruagent_core::Error::Config(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
