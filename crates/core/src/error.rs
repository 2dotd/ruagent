/// Go sentinel errors keep their exact message text (tests assert on it).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("config: {0}")]
    Config(String),
    #[error("provider: {0}")]
    Provider(String),
    #[error("tool {name}: {message}")]
    Tool { name: String, message: String },
    #[error("cancelled")]
    Cancelled,
    /// Go `modelerrors.StatusError`: HTTP status from a provider, with optional Retry-After.
    #[error("{message}")]
    Status {
        status: u16,
        retry_after: Option<std::time::Duration>,
        message: String,
    },
    /// Go `ErrRecallNotSupported`.
    #[error("recall is not supported by this host")]
    RecallNotSupported,
    /// Go `ErrConfirmationDenied`.
    #[error("action was not approved")]
    ConfirmationDenied,
    /// Go `ErrConfirmationUnsupported`.
    #[error("cannot ask for approval here, so the action was skipped")]
    ConfirmationUnsupported,
    /// Go `budgetAdmissionError` (fallback.go:72): an idle retry was denied
    /// because the run budget was exhausted; the run stops without generic
    /// error handling.
    #[error("delegated idle retry stopped by budget")]
    BudgetExhausted,
    /// Go `fmt.Errorf("%w after %s", ErrCallTimeout, elapsed)`; payload is the elapsed duration text.
    #[error("tool call timed out after {0}")]
    CallTimeout(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Lets providers use `?` on `modelerrors::StatusError` (Go: the error value itself).
/// A zero Retry-After means "absent", as in Go.
impl From<ruagent_support::modelerrors::StatusError> for Error {
    fn from(e: ruagent_support::modelerrors::StatusError) -> Self {
        Error::Status {
            status: e.status_code,
            retry_after: (!e.retry_after.is_zero()).then_some(e.retry_after),
            message: e.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentinel_messages_match_go() {
        assert_eq!(
            Error::RecallNotSupported.to_string(),
            "recall is not supported by this host"
        );
        assert_eq!(
            Error::ConfirmationDenied.to_string(),
            "action was not approved"
        );
        assert_eq!(
            Error::ConfirmationUnsupported.to_string(),
            "cannot ask for approval here, so the action was skipped"
        );
        assert_eq!(
            Error::CallTimeout("2s".into()).to_string(),
            "tool call timed out after 2s"
        );
    }

    #[test]
    fn from_support_status_error_maps_fields_and_zero_retry_after() {
        use ruagent_support::modelerrors::StatusError;
        let e: Error = StatusError::new(503, "upstream down").into();
        match e {
            Error::Status {
                status,
                retry_after,
                ref message,
            } => {
                assert_eq!(status, 503);
                assert_eq!(retry_after, None, "zero Retry-After must map to None");
                assert!(
                    message.contains("503"),
                    "message keeps Go Display text: {message}"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        let mut se = StatusError::new(429, "slow down");
        se.retry_after = std::time::Duration::from_secs(7);
        let e: Error = se.into();
        assert!(
            matches!(e, Error::Status { status: 429, retry_after: Some(d), .. } if d.as_secs() == 7)
        );
    }

    #[test]
    fn status_error_displays_message_and_keeps_fields() {
        let e = Error::Status {
            status: 429,
            retry_after: Some(std::time::Duration::from_secs(3)),
            message: "rate limited".into(),
        };
        assert_eq!(e.to_string(), "rate limited");
        assert!(
            matches!(e, Error::Status { status: 429, retry_after: Some(d), .. } if d.as_secs() == 3)
        );
    }
}
