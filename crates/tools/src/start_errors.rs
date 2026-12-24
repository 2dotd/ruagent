//! Port of the aggregate start errors in `pkg/tools/startable.go`.

use ruagent_core::Error;

use crate::errors::{find, Joined};
use crate::interactive::is_authorization_required;

/// Go `PartialStartError`: only part of a composite's inner toolsets came up.
#[derive(Debug, Default)]
pub struct PartialStartError {
    pub err: Option<Joined>,
    /// Every cause is an authorization-required deferral.
    pub auth_only: bool,
    /// A failed inner toolset had started successfully before.
    pub lost_after_start: bool,
}

impl PartialStartError {
    /// Go `NewPartialStartError`; `lost_after_start` is set by the composite.
    pub fn new(causes: impl IntoIterator<Item = Error>) -> Self {
        let causes: Vec<Error> = causes.into_iter().collect();
        let auth_only = all_causes_authorization_required(&causes);
        Self {
            err: crate::errors::join(causes),
            auth_only,
            lost_after_start: false,
        }
    }
}

impl std::fmt::Display for PartialStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.err {
            Some(j) => write!(f, "{j}"),
            None => f.write_str("partial toolset start failure"),
        }
    }
}

impl std::error::Error for PartialStartError {}

/// Go `TotalStartError`: every inner toolset failed; the wrapper must not latch.
#[derive(Debug, Default)]
pub struct TotalStartError {
    pub err: Option<Joined>,
    pub auth_only: bool,
}

impl TotalStartError {
    pub fn new(causes: impl IntoIterator<Item = Error>) -> Self {
        let causes: Vec<Error> = causes.into_iter().collect();
        let auth_only = all_causes_authorization_required(&causes);
        Self {
            err: crate::errors::join(causes),
            auth_only,
        }
    }
}

impl std::fmt::Display for TotalStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.err {
            Some(j) => write!(f, "{j}"),
            None => f.write_str("total toolset start failure"),
        }
    }
}

impl std::error::Error for TotalStartError {}

impl From<PartialStartError> for Error {
    fn from(e: PartialStartError) -> Self {
        Error::Other(anyhow::Error::new(e))
    }
}

impl From<TotalStartError> for Error {
    fn from(e: TotalStartError) -> Self {
        Error::Other(anyhow::Error::new(e))
    }
}

// ALL-causes semantics: one OAuth deferral must not hide real failures.
fn all_causes_authorization_required(causes: &[Error]) -> bool {
    !causes.is_empty() && causes.iter().all(is_authorization_required)
}

/// Go `IsPartialStart`.
pub fn is_partial_start(err: &Error) -> bool {
    find::<PartialStartError>(err).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interactive::AuthorizationRequiredError;

    fn auth() -> Error {
        AuthorizationRequiredError {
            url: "https://x".into(),
        }
        .into()
    }

    #[test]
    fn default_messages_match_go() {
        assert_eq!(
            PartialStartError::default().to_string(),
            "partial toolset start failure"
        );
        assert_eq!(
            TotalStartError::default().to_string(),
            "total toolset start failure"
        );
    }

    #[test]
    fn auth_only_classification() {
        assert!(PartialStartError::new([auth(), auth()]).auth_only);
        assert!(!PartialStartError::new([auth(), Error::Cancelled]).auth_only);
        assert!(!PartialStartError::new(Vec::new()).auth_only);
        assert!(TotalStartError::new([auth()]).auth_only);
    }

    #[test]
    fn message_joins_causes() {
        let e = PartialStartError::new([Error::Cancelled, Error::Config("bad".into())]);
        assert_eq!(e.to_string(), "cancelled\nconfig: bad");
    }

    #[test]
    fn is_partial_start_through_context() {
        let e: Error = anyhow::Error::new(PartialStartError::new([Error::Cancelled]))
            .context("x")
            .into();
        assert!(is_partial_start(&e));
        assert!(!is_partial_start(
            &TotalStartError::new([Error::Cancelled]).into()
        ));
    }
}
