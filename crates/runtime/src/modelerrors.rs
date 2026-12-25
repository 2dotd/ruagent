//! Adapter from `ruagent_core::Error` onto `ruagent_support::{modelerrors,
//! backoff}` (ports of Go `pkg/modelerrors`, `pkg/backoff`).
//!
//! Providers surface typed failures as `Error::Other(anyhow!(StatusError))`;
//! the support helpers walk the std `source()` chain of the inner error.

use std::error::Error as StdError;
use std::time::Duration;

use ruagent_core::{Context, Error};
pub use ruagent_support::backoff::MAX_RETRY_AFTER_WAIT;
use ruagent_support::modelerrors as me;
pub use ruagent_support::modelerrors::{
    ContextOverflowError, StatusError, DEFAULT_COOLDOWN, DEFAULT_RETRIES,
};

/// Wraps a typed provider failure so classification can find it.
pub fn to_error(e: impl StdError + Send + Sync + 'static) -> Error {
    Error::Other(anyhow::Error::new(e))
}

fn dyn_err(err: &Error) -> &me::DynError {
    match err {
        Error::Other(a) => {
            let e: &(dyn StdError + Send + Sync + 'static) = a.as_ref();
            e
        }
        other => other,
    }
}

pub fn is_context_overflow_error(err: &Error) -> bool {
    me::is_context_overflow_error(dyn_err(err))
}

/// Go `ClassifyModelError` → (retryable, rate_limited, retry_after).
pub fn classify_model_error(err: &Error) -> (bool, bool, Duration) {
    if matches!(err, Error::Cancelled) {
        return (false, false, Duration::ZERO);
    }
    if me::find_in_chain::<StatusError>(dyn_err(err)).is_none() {
        if let Some(se) = core_status(err) {
            return me::classify_model_error(&se);
        }
    }
    me::classify_model_error(dyn_err(err))
}

/// Finds a core `Error::Status` directly or inside an anyhow chain, as a
/// support `StatusError` (providers may use either form).
fn core_status(err: &Error) -> Option<StatusError> {
    let to = |e: &Error| match e {
        Error::Status {
            status,
            retry_after,
            message,
        } => Some(
            StatusError::new(*status, message.clone())
                .with_retry_after(retry_after.unwrap_or_default()),
        ),
        _ => None,
    };
    match err {
        Error::Other(a) => a
            .chain()
            .find_map(|c| c.downcast_ref::<Error>().and_then(to)),
        e => to(e),
    }
}

pub fn retry_after_hint(err: &Error) -> Duration {
    me::find_in_chain::<StatusError>(dyn_err(err))
        .map(|s| s.retry_after)
        .or_else(|| core_status(err).map(|s| s.retry_after))
        .unwrap_or_default()
}

/// Go `fmt.Errorf("%s: %w", prefix, err)`: keeps the chain for classification.
pub fn wrap(prefix: &str, err: Error) -> Error {
    let msg = format!("{prefix}: {err}");
    match err {
        Error::Other(a) => Error::Other(a.context(msg)),
        Error::Cancelled => Error::Cancelled,
        other => Error::Other(anyhow::Error::new(other).context(msg)),
    }
}

/// Go `modelerrors.OverflowKindOf`.
pub fn overflow_kind_of(err: &Error) -> Option<me::OverflowKind> {
    me::overflow_kind_of(dyn_err(err))
}

pub fn format_error(err: &Error) -> String {
    me::format_error(dyn_err(err))
}

pub fn backoff(attempt: i32) -> Duration {
    ruagent_support::backoff::calculate(attempt.into())
}

pub async fn sleep_with_context(ctx: &Context, d: Duration) -> bool {
    ruagent_support::backoff::sleep_with_context(&ctx.cancel, d).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_through_core_error() {
        for (code, retry, rl) in [
            (500, true, false),
            (529, true, false),
            (408, true, false),
            (429, false, true),
            (400, false, false),
            (401, false, false),
        ] {
            let (r, l, _) = classify_model_error(&to_error(StatusError::new(code, "x")));
            assert_eq!((r, l), (retry, rl), "{code}");
        }
        let e =
            to_error(StatusError::new(429, "slow down").with_retry_after(Duration::from_secs(3)));
        assert_eq!(classify_model_error(&e).2, Duration::from_secs(3));
        assert_eq!(retry_after_hint(&e), Duration::from_secs(3));
    }

    #[test]
    fn classify_patterns_overflow_and_cancel() {
        assert!(classify_model_error(&Error::Provider("Connection Reset by peer".into())).0);
        assert!(!classify_model_error(&Error::Provider("invalid api key".into())).0);
        let ov = to_error(ContextOverflowError::wrap("prompt is too long: timeout"));
        assert!(is_context_overflow_error(&ov));
        assert!(!classify_model_error(&ov).0, "overflow never retryable");
        assert!(!classify_model_error(&Error::Cancelled).0);
    }

    #[test]
    fn core_status_error_classifies_like_status_error() {
        let rl = Error::Status {
            status: 429,
            retry_after: Some(Duration::from_secs(2)),
            message: "slow".into(),
        };
        assert_eq!(
            classify_model_error(&rl),
            (false, true, Duration::from_secs(2))
        );
        let wrapped = wrap(
            "model failed",
            Error::Status {
                status: 503,
                retry_after: None,
                message: "down".into(),
            },
        );
        assert!(classify_model_error(&wrapped).0);
        assert!(wrapped.to_string().starts_with("model failed: down"));
        assert_eq!(retry_after_hint(&rl), Duration::from_secs(2));
    }

    #[test]
    fn wrapped_context_keeps_chain() {
        let e = Error::Other(
            anyhow::Error::new(StatusError::new(503, "unavailable"))
                .context("error receiving from stream"),
        );
        assert!(classify_model_error(&e).0);
    }

    #[tokio::test]
    async fn sleep_with_context_cancel() {
        let ctx = Context::background();
        ctx.cancel.cancel();
        assert!(!sleep_with_context(&ctx, Duration::from_secs(5)).await);
        assert!(backoff(0) <= Duration::from_millis(220));
    }
}
