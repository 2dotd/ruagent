//! Crate error. Go returns plain `error` values whose text tests assert on, so
//! most failures carry their message verbatim; sentinels Go checks with
//! `errors.Is` get their own variant.

use ruagent_support::configsize;

/// Go `ErrSourceFetchFailed` text.
pub const ERR_SOURCE_FETCH_FAILED: &str = "remote source fetch failed";

/// Go `ErrGatewayAuthentication` text.
pub const ERR_GATEWAY_AUTHENTICATION: &str =
    "sorry, you first need to sign in Docker Desktop to use the Docker AI Gateway";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Any Go `errors.New` / `fmt.Errorf` failure.
    #[error("{0}")]
    Message(String),
    /// Wraps Go `ErrSourceFetchFailed`; the payload is the detail after it.
    #[error("{ERR_SOURCE_FETCH_FAILED}: {0}")]
    SourceFetchFailed(String),
    /// Wraps `configsize::ErrTooLarge`; the payload is the full message.
    #[error("{0}")]
    TooLarge(String),
    /// Go `ErrGatewayAuthentication`.
    #[error("{ERR_GATEWAY_AUTHENTICATION}")]
    GatewayAuthentication,
    #[error(transparent)]
    RequiredEnv(#[from] ruagent_platform::environment::RequiredEnvError),
    /// Go `*firstAvailableMissingEnvError`: no `first_available` candidate has
    /// credentials configured. The payload is the full multi-line message.
    #[error("{0}")]
    FirstAvailableMissingEnv(String),
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Self {
        Error::Message(m.into())
    }

    /// Go `fmt.Errorf("<prefix>: %w", err)`, keeping sentinel identity.
    pub fn wrap(self, prefix: impl std::fmt::Display) -> Self {
        match self {
            Error::SourceFetchFailed(d) => {
                Error::Message(format!("{prefix}: {ERR_SOURCE_FETCH_FAILED}: {d}"))
            }
            Error::TooLarge(m) => Error::TooLarge(format!("{prefix}: {m}")),
            Error::FirstAvailableMissingEnv(m) => {
                Error::FirstAvailableMissingEnv(format!("{prefix}: {m}"))
            }
            e => Error::Message(format!("{prefix}: {e}")),
        }
    }

    /// `errors.Is(err, ErrSourceFetchFailed)`.
    pub fn is_source_fetch_failed(&self) -> bool {
        matches!(self, Error::SourceFetchFailed(_))
    }

    /// `errors.Is(err, configsize.ErrTooLarge)`.
    pub fn is_too_large(&self) -> bool {
        matches!(self, Error::TooLarge(_))
    }

    /// Go `MissingModelCredentials() bool` (cmd/root setup offer, ACP
    /// preflight): true when the failure means model credentials are
    /// missing. Go carries it as a method on the unexported
    /// `firstAvailableMissingEnvError` (the CLI keys on it through an
    /// interface); `RequiredEnvError` carries the same signal as a field
    /// instead, mirroring Go, so only this variant self-classifies here.
    pub fn missing_model_credentials(&self) -> bool {
        matches!(self, Error::FirstAvailableMissingEnv(_))
    }

    pub(crate) fn too_large(prefix: impl std::fmt::Display) -> Self {
        Error::TooLarge(format!("{prefix}: {}", configsize::TooLarge))
    }
}

impl From<ruagent_config::Error> for Error {
    fn from(e: ruagent_config::Error) -> Self {
        Error::Message(e.to_string())
    }
}

impl From<Error> for ruagent_core::Error {
    fn from(e: Error) -> Self {
        ruagent_core::Error::Config(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Renders an error with its `source()` chain, Go `%w` style.
pub(crate) fn chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(e) = cur {
        let s = e.to_string();
        if !out.contains(&s) {
            out.push_str(": ");
            out.push_str(&s);
        }
        cur = e.source();
    }
    out
}
