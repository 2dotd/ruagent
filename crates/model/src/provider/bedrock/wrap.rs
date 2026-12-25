//! Port of `bedrock/wrap.go`: errors that carry an HTTP status become a
//! `modelerrors::StatusError` so the retry loop can see the status code.
//!
//! The Go version digs `*smithyhttp.ResponseError` out of the AWS SDK error;
//! ruagent's transport surfaces the status directly, so the client passes
//! `(status, retry-after)` in. Stream framing errors have no HTTP status and
//! pass through unchanged (Go's non-`ResponseError` path).

use ruagent_core::Error;
use ruagent_support::modelerrors::{self, StatusError};

/// Go `wrapBedrockError`.
pub fn wrap_bedrock_error(status: u16, retry_after: Option<&str>, err: Error) -> Error {
    if status < 400 {
        return err;
    }
    match modelerrors::wrap_http_error(status, retry_after, err).downcast::<StatusError>() {
        Ok(se) => (*se).into(),
        Err(other) => Error::Provider(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn status(e: &Error) -> (u16, Option<Duration>) {
        match e {
            Error::Status {
                status,
                retry_after,
                ..
            } => (*status, *retry_after),
            other => panic!("not a status error: {other:?}"),
        }
    }

    fn classify(e: Error) -> (bool, bool, Duration) {
        let (s, ra) = status(&e);
        let se = StatusError::new(s, e.to_string()).with_retry_after(ra.unwrap_or_default());
        modelerrors::classify_model_error(&se)
    }

    fn aws_err(code: &str, message: &str) -> Error {
        Error::Provider(format!(
            "operation error Bedrock Runtime: ConverseStream, {code}: {message}"
        ))
    }

    // Go `wrap_test.go` TestWrapBedrockError. The "nil returns nil" subtest
    // has no Rust counterpart (errors are values; the client only calls wrap
    // on failure), and the `ErrorIs(result, awsErr)` chain assertions adapt
    // to the status/retry-after fields — `Error::Status` does not retain the
    // source error.
    #[test]
    fn test_wrap_bedrock_error() {
        // Non-AWS error passes through unchanged: no HTTP status to carry.
        let result = wrap_bedrock_error(200, None, Error::Provider("some network error".into()));
        assert!(
            !matches!(result, Error::Status { .. }),
            "plain errors must not become status errors"
        );
        assert!(
            result.to_string().contains("some network error"),
            "{result}"
        );

        // 429 without Retry-After wraps with zero RetryAfter.
        let e = wrap_bedrock_error(429, None, aws_err("ThrottlingException", "Rate exceeded"));
        assert_eq!(status(&e), (429, None));

        // 429 with Retry-After header sets RetryAfter.
        let e = wrap_bedrock_error(
            429,
            Some("20"),
            aws_err("ThrottlingException", "Rate exceeded"),
        );
        assert_eq!(status(&e), (429, Some(Duration::from_secs(20))));

        // 500 wraps with correct status code.
        let e = wrap_bedrock_error(500, None, aws_err("InternalServerException", "boom"));
        assert_eq!(status(&e), (500, None));

        // Wrapped error is classified correctly by ClassifyModelError.
        let e = wrap_bedrock_error(
            429,
            Some("15"),
            aws_err("ThrottlingException", "Rate exceeded"),
        );
        let (retryable, rate_limited, retry_after) = classify(e);
        assert!(!retryable);
        assert!(rate_limited);
        assert_eq!(retry_after, Duration::from_secs(15));

        // Wrapped in "bedrock converse stream failed: %w" still classifies.
        let e = wrap_bedrock_error(
            500,
            None,
            Error::Provider("bedrock converse stream failed: InternalServerException: boom".into()),
        );
        let (retryable, rate_limited, _) = classify(e);
        assert!(retryable);
        assert!(!rate_limited);
    }
}
